//! Position-based (Verlet) cloth and rope simulation.
//!
//! RAGE ships dedicated cloth and rope stores (`fwClothStore`, rope world-state
//! packets). This module implements the same class of simulation in a compact
//! form: particles with implicit velocity, distance constraints solved
//! iteratively, pinning, wind/gravity, AABB collision and a one-dimensional
//! rope built from the same solver. It is deterministic for a fixed timestep
//! and has no external dependencies.

use ow_math::Vec3;

use crate::collider::AABB;

/// Maximum simulation substep, in seconds.
const MAX_SUBSTEP: f32 = 1.0 / 120.0;

#[derive(Debug, Clone, Copy)]
pub struct ClothParticle {
    pub position: Vec3,
    pub previous: Vec3,
    pub inv_mass: f32,
    pub pinned: bool,
}

impl ClothParticle {
    pub fn velocity(&self) -> Vec3 {
        self.position - self.previous
    }
}

#[derive(Debug, Clone, Copy)]
pub struct DistanceConstraint {
    pub a: usize,
    pub b: usize,
    pub rest: f32,
    pub stiffness: f32,
}

#[derive(Debug, Clone)]
pub struct ClothConfig {
    pub width: usize,
    pub height: usize,
    pub spacing: f32,
    /// Structural spring strength, `0..=1`.
    pub stiffness: f32,
    /// Velocity retention per substep, `0..=1`.
    pub damping: f32,
    pub gravity: Vec3,
    pub wind: Vec3,
    pub iterations: usize,
    /// Radius used when pushing particles out of colliders.
    pub collision_radius: f32,
}

impl Default for ClothConfig {
    fn default() -> Self {
        Self {
            width: 12,
            height: 12,
            spacing: 0.25,
            stiffness: 0.9,
            damping: 0.995,
            gravity: Vec3::new(0.0, -9.81, 0.0),
            wind: Vec3::ZERO,
            iterations: 6,
            collision_radius: 0.02,
        }
    }
}

/// Rectangular particle cloth. Row 0 is the top edge, laid out along +X and
/// hanging down -Y from `origin`.
#[derive(Debug, Clone)]
pub struct Cloth {
    config: ClothConfig,
    particles: Vec<ClothParticle>,
    constraints: Vec<DistanceConstraint>,
    colliders: Vec<AABB>,
    width: usize,
    height: usize,
}

impl Cloth {
    pub fn new(origin: Vec3, config: ClothConfig) -> Self {
        let width = config.width.max(2);
        let height = config.height.max(2);
        let mut particles = Vec::with_capacity(width * height);
        for y in 0..height {
            for x in 0..width {
                let position = origin
                    + Vec3::new(x as f32 * config.spacing, -(y as f32) * config.spacing, 0.0);
                particles.push(ClothParticle {
                    position,
                    previous: position,
                    inv_mass: 1.0,
                    pinned: false,
                });
            }
        }

        let index = |x: usize, y: usize| y * width + x;
        let mut constraints = Vec::new();
        let link = |a: usize, b: usize, stiffness: f32, constraints: &mut Vec<DistanceConstraint>, particles: &[ClothParticle]| {
            constraints.push(DistanceConstraint {
                a,
                b,
                rest: (particles[a].position - particles[b].position).length(),
                stiffness,
            });
        };

        for y in 0..height {
            for x in 0..width {
                let i = index(x, y);
                if x + 1 < width {
                    link(i, index(x + 1, y), config.stiffness, &mut constraints, &particles);
                }
                if y + 1 < height {
                    link(i, index(x, y + 1), config.stiffness, &mut constraints, &particles);
                }
            }
        }
        // Shear and a weaker bend network keep the sheet from collapsing.
        for y in 0..height {
            for x in 0..width {
                let i = index(x, y);
                if x + 1 < width && y + 1 < height {
                    link(i, index(x + 1, y + 1), config.stiffness * 0.6, &mut constraints, &particles);
                }
                if x + 1 < width && y > 0 {
                    link(i, index(x + 1, y - 1), config.stiffness * 0.6, &mut constraints, &particles);
                }
                if x + 2 < width {
                    link(i, index(x + 2, y), config.stiffness * 0.3, &mut constraints, &particles);
                }
                if y + 2 < height {
                    link(i, index(x, y + 2), config.stiffness * 0.3, &mut constraints, &particles);
                }
            }
        }

        Self {
            config,
            particles,
            constraints,
            colliders: Vec::new(),
            width,
            height,
        }
    }

    pub fn width(&self) -> usize {
        self.width
    }

    pub fn height(&self) -> usize {
        self.height
    }

    pub fn particle_count(&self) -> usize {
        self.particles.len()
    }

    pub fn constraint_count(&self) -> usize {
        self.constraints.len()
    }

    pub fn particle(&self, x: usize, y: usize) -> Option<&ClothParticle> {
        if x < self.width && y < self.height {
            Some(&self.particles[y * self.width + x])
        } else {
            None
        }
    }

    pub fn positions(&self) -> impl Iterator<Item = Vec3> + '_ {
        self.particles.iter().map(|p| p.position)
    }

    pub fn centroid(&self) -> Vec3 {
        if self.particles.is_empty() {
            return Vec3::ZERO;
        }
        let sum = self
            .particles
            .iter()
            .fold(Vec3::ZERO, |acc, p| acc + p.position);
        sum / self.particles.len() as f32
    }

    pub fn config(&self) -> &ClothConfig {
        &self.config
    }

    pub fn config_mut(&mut self) -> &mut ClothConfig {
        &mut self.config
    }

    pub fn set_wind(&mut self, wind: Vec3) {
        self.config.wind = wind;
    }

    pub fn pin(&mut self, x: usize, y: usize) {
        if x < self.width && y < self.height {
            let i = y * self.width + x;
            self.particles[i].pinned = true;
            self.particles[i].inv_mass = 0.0;
        }
    }

    pub fn pin_row(&mut self, row: usize) {
        for x in 0..self.width {
            self.pin(x, row);
        }
    }

    pub fn pin_corners(&mut self) {
        self.pin(0, 0);
        self.pin(self.width - 1, 0);
    }

    pub fn add_collider(&mut self, aabb: AABB) {
        self.colliders.push(aabb);
    }

    pub fn clear_colliders(&mut self) {
        self.colliders.clear();
    }

    /// Advances the simulation, splitting large frame deltas into stable
    /// substeps.
    pub fn update(&mut self, dt: f32) {
        if dt <= 0.0 || !dt.is_finite() {
            return;
        }
        let steps = ((dt / MAX_SUBSTEP).ceil() as usize).clamp(1, 8);
        let h = dt / steps as f32;
        for _ in 0..steps {
            self.step(h);
        }
    }

    fn step(&mut self, dt: f32) {
        let accel = self.config.gravity + self.config.wind;
        let damping = self.config.damping.clamp(0.0, 1.0);
        let dt2 = dt * dt;

        for p in &mut self.particles {
            if p.pinned {
                continue;
            }
            let velocity = (p.position - p.previous) * damping;
            p.previous = p.position;
            p.position += velocity + accel * dt2;
        }

        for _ in 0..self.config.iterations.max(1) {
            for c in &self.constraints {
                solve_distance(&mut self.particles, c);
            }
            self.collide();
        }
    }

    fn collide(&mut self) {
        let radius = self.config.collision_radius.max(0.0);
        for p in &mut self.particles {
            if p.pinned {
                continue;
            }
            for collider in &self.colliders {
                let min = collider.min - Vec3::splat(radius);
                let max = collider.max + Vec3::splat(radius);
                let inside = p.position.x >= min.x
                    && p.position.x <= max.x
                    && p.position.y >= min.y
                    && p.position.y <= max.y
                    && p.position.z >= min.z
                    && p.position.z <= max.z;
                if !inside {
                    continue;
                }
                // Push out along the axis of least penetration.
                let candidates = [
                    (p.position.x - min.x, Vec3::new(-(p.position.x - min.x), 0.0, 0.0)),
                    (max.x - p.position.x, Vec3::new(max.x - p.position.x, 0.0, 0.0)),
                    (p.position.y - min.y, Vec3::new(0.0, -(p.position.y - min.y), 0.0)),
                    (max.y - p.position.y, Vec3::new(0.0, max.y - p.position.y, 0.0)),
                    (p.position.z - min.z, Vec3::new(0.0, 0.0, -(p.position.z - min.z))),
                    (max.z - p.position.z, Vec3::new(0.0, 0.0, max.z - p.position.z)),
                ];
                let (_, correction) = candidates
                    .into_iter()
                    .min_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal))
                    .unwrap();
                p.position += correction;
                // Cancel the velocity into the surface.
                p.previous += correction;
            }
        }
    }

    /// Longest structural spring error, useful for tests and diagnostics.
    pub fn max_constraint_error(&self) -> f32 {
        self.constraints
            .iter()
            .map(|c| {
                let d = (self.particles[c.a].position - self.particles[c.b].position).length();
                (d - c.rest).abs()
            })
            .fold(0.0, f32::max)
    }
}

fn solve_distance(particles: &mut [ClothParticle], c: &DistanceConstraint) {
    let delta = particles[c.b].position - particles[c.a].position;
    let distance = delta.length();
    if distance < 1.0e-6 {
        return;
    }
    let error = (distance - c.rest) / distance * c.stiffness.clamp(0.0, 1.0);
    let w_sum = particles[c.a].inv_mass + particles[c.b].inv_mass;
    if w_sum <= 0.0 {
        return;
    }
    let correction = delta * error;
    particles[c.a].position += correction * (particles[c.a].inv_mass / w_sum);
    particles[c.b].position -= correction * (particles[c.b].inv_mass / w_sum);
}

/// One-dimensional rope: a pinned anchor followed by a chain of segments.
#[derive(Debug, Clone)]
pub struct Rope {
    particles: Vec<ClothParticle>,
    constraints: Vec<DistanceConstraint>,
    segment_length: f32,
    damping: f32,
    gravity: Vec3,
    iterations: usize,
}

impl Rope {
    pub fn new(anchor: Vec3, length: f32, segments: usize) -> Self {
        let segments = segments.max(1);
        let segment_length = (length.max(1.0e-3)) / segments as f32;
        let mut particles = Vec::with_capacity(segments + 1);
        for i in 0..=segments {
            let position = anchor - Vec3::new(0.0, i as f32 * segment_length, 0.0);
            particles.push(ClothParticle {
                position,
                previous: position,
                inv_mass: if i == 0 { 0.0 } else { 1.0 },
                pinned: i == 0,
            });
        }
        let constraints = (0..segments)
            .map(|i| DistanceConstraint {
                a: i,
                b: i + 1,
                rest: segment_length,
                stiffness: 1.0,
            })
            .collect();
        Self {
            particles,
            constraints,
            segment_length,
            damping: 0.995,
            gravity: Vec3::new(0.0, -9.81, 0.0),
            iterations: 8,
        }
    }

    pub fn segment_count(&self) -> usize {
        self.constraints.len()
    }

    pub fn segment_length(&self) -> f32 {
        self.segment_length
    }

    pub fn anchor(&self) -> Vec3 {
        self.particles[0].position
    }

    pub fn end(&self) -> Vec3 {
        self.particles.last().unwrap().position
    }

    pub fn positions(&self) -> impl Iterator<Item = Vec3> + '_ {
        self.particles.iter().map(|p| p.position)
    }

    pub fn total_length(&self) -> f32 {
        self.particles
            .windows(2)
            .map(|w| (w[1].position - w[0].position).length())
            .sum()
    }

    /// Moves the pinned anchor (for example the hand holding the rope).
    pub fn set_anchor(&mut self, anchor: Vec3) {
        self.particles[0].position = anchor;
        self.particles[0].previous = anchor;
    }

    /// Pulls the free end toward `target` by `strength` before the solver runs.
    pub fn pull_end(&mut self, target: Vec3, strength: f32) {
        if let Some(end) = self.particles.last_mut() {
            let k = strength.clamp(0.0, 1.0);
            end.position = end.position.lerp(&target, k);
        }
    }

    pub fn update(&mut self, dt: f32) {
        if dt <= 0.0 || !dt.is_finite() {
            return;
        }
        let steps = ((dt / MAX_SUBSTEP).ceil() as usize).clamp(1, 8);
        let h = dt / steps as f32;
        for _ in 0..steps {
            let dt2 = h * h;
            for p in &mut self.particles {
                if p.pinned {
                    continue;
                }
                let velocity = (p.position - p.previous) * self.damping;
                p.previous = p.position;
                p.position += velocity + self.gravity * dt2;
            }
            for _ in 0..self.iterations {
                for c in &self.constraints {
                    solve_distance(&mut self.particles, c);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cloth() -> Cloth {
        let mut c = Cloth::new(Vec3::new(-1.0, 2.0, 0.0), ClothConfig {
            width: 9,
            height: 9,
            spacing: 0.25,
            ..ClothConfig::default()
        });
        c.pin_row(0);
        c
    }

    #[test]
    fn pinned_row_never_moves() {
        let mut c = cloth();
        let pinned: Vec<Vec3> = (0..c.width()).map(|x| c.particle(x, 0).unwrap().position).collect();
        for _ in 0..240 {
            c.update(1.0 / 60.0);
        }
        for (x, before) in pinned.into_iter().enumerate() {
            let after = c.particle(x, 0).unwrap().position;
            assert!((after - before).length() < 1.0e-5);
        }
    }

    #[test]
    fn gravity_pulls_the_sheet_down() {
        // Unpinned, so gravity is free to accelerate the whole sheet.
        let mut c = Cloth::new(Vec3::new(-1.0, 2.0, 0.0), ClothConfig {
            width: 9,
            height: 9,
            spacing: 0.25,
            ..ClothConfig::default()
        });
        let y0 = c.particle(4, 8).unwrap().position.y;
        for _ in 0..120 {
            c.update(1.0 / 60.0);
        }
        assert!(c.particle(4, 8).unwrap().position.y < y0 - 1.0);
    }

    #[test]
    fn wind_pushes_the_sheet() {
        let mut still = cloth();
        still.config_mut().gravity = Vec3::ZERO;
        let mut windy = cloth();
        windy.config_mut().gravity = Vec3::ZERO;
        windy.set_wind(Vec3::new(50.0, 0.0, 0.0));
        for _ in 0..120 {
            still.update(1.0 / 60.0);
            windy.update(1.0 / 60.0);
        }
        assert!(windy.centroid().x > still.centroid().x + 0.02);
    }

    #[test]
    fn constraints_stay_near_their_rest_lengths() {
        let mut c = cloth();
        for _ in 0..600 {
            c.update(1.0 / 60.0);
        }
        assert!(c.max_constraint_error() < 0.05, "error {}", c.max_constraint_error());
    }

    #[test]
    fn collider_keeps_particles_outside() {
        let mut c = cloth();
        let box_aabb = AABB::new(Vec3::new(-2.0, -1.0, -0.2), Vec3::new(2.0, 0.5, 0.2));
        c.add_collider(box_aabb);
        for _ in 0..240 {
            c.update(1.0 / 60.0);
        }
        for p in c.positions() {
            let inside = p.x > box_aabb.min.x + 0.01
                && p.x < box_aabb.max.x - 0.01
                && p.y > box_aabb.min.y + 0.01
                && p.y < box_aabb.max.y - 0.01
                && p.z > box_aabb.min.z + 0.01
                && p.z < box_aabb.max.z - 0.01;
            assert!(!inside, "particle {p:?} is inside the collider");
        }
    }

    #[test]
    fn simulation_stays_finite() {
        let mut c = cloth();
        for _ in 0..2_000 {
            c.update(1.0 / 30.0);
        }
        for p in c.positions() {
            assert!(p.x.is_finite() && p.y.is_finite() && p.z.is_finite());
        }
    }

    #[test]
    fn rope_preserves_its_length() {
        let mut rope = Rope::new(Vec3::new(0.0, 8.0, 0.0), 6.0, 16);
        for _ in 0..240 {
            rope.update(1.0 / 60.0);
        }
        assert!((rope.total_length() - 6.0).abs() < 0.15, "{}", rope.total_length());
    }

    #[test]
    fn rope_hangs_below_its_anchor() {
        let mut rope = Rope::new(Vec3::new(0.0, 10.0, 0.0), 4.0, 10);
        for _ in 0..180 {
            rope.update(1.0 / 60.0);
        }
        assert!(rope.end().y < rope.anchor().y - 3.0);
    }

    #[test]
    fn moving_anchor_drags_the_rope() {
        let mut rope = Rope::new(Vec3::ZERO, 4.0, 10);
        for _ in 0..120 {
            rope.update(1.0 / 60.0);
        }
        let before = rope.end().x;
        rope.set_anchor(Vec3::new(5.0, 0.0, 0.0));
        for _ in 0..240 {
            rope.update(1.0 / 60.0);
        }
        assert!(rope.end().x > before + 1.0);
    }
}
