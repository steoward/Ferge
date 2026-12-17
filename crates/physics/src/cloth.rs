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

/// Upper bound on substeps per update. The frame delta is clamped to
/// `MAX_SUBSTEP * MAX_SUBSTEPS` as well, so the cap never turns a huge delta
/// into a few oversized (unstable) substeps.
const MAX_SUBSTEPS: usize = 8;

/// Largest frame delta simulated by one update call, in seconds.
const MAX_FRAME_DT: f32 = MAX_SUBSTEP * MAX_SUBSTEPS as f32;

fn vec3_is_finite(v: Vec3) -> bool {
    v.x.is_finite() && v.y.is_finite() && v.z.is_finite()
}

/// Non-finite force components carry no physical meaning; drop them instead of
/// letting one NaN poison every particle permanently.
fn finite_component(v: f32) -> f32 {
    if v.is_finite() {
        v
    } else {
        0.0
    }
}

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
    expanded_colliders: Vec<(Vec3, Vec3)>,
    width: usize,
    height: usize,
}

impl Cloth {
    pub fn new(origin: Vec3, config: ClothConfig) -> Self {
        let width = config.width.max(2);
        let height = config.height.max(2);
        // Store the dimensions actually simulated so `width()`/`height()` and
        // `config()` never disagree (and `config_mut()` edits start from the
        // effective values).
        let config = ClothConfig {
            width,
            height,
            ..config
        };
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
            expanded_colliders: Vec::new(),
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
            let particle = &mut self.particles[i];
            // A pinned particle never moves again, so its stored velocity must
            // not keep reporting the motion it had before being pinned.
            particle.previous = particle.position;
            particle.pinned = true;
            particle.inv_mass = 0.0;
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
        // Clamp the delta itself, not just the substep count: with only the
        // count capped, a huge finite dt becomes 8 oversized substeps and the
        // simulation explodes. Time beyond the cap is dropped (spiral-of-death
        // guard) instead of being simulated unstably.
        let dt = dt.min(MAX_FRAME_DT);
        let steps = ((dt / MAX_SUBSTEP).ceil() as usize).clamp(1, MAX_SUBSTEPS);
        let h = dt / steps as f32;
        for _ in 0..steps {
            self.step(h);
        }
    }

    fn step(&mut self, dt: f32) {
        let gravity = self.config.gravity;
        let wind = self.config.wind;
        let accel = Vec3::new(
            finite_component(gravity.x) + finite_component(wind.x),
            finite_component(gravity.y) + finite_component(wind.y),
            finite_component(gravity.z) + finite_component(wind.z),
        );
        // `f32::clamp` passes NaN through; treat it as no damping.
        let damping = if self.config.damping.is_finite() {
            self.config.damping.clamp(0.0, 1.0)
        } else {
            1.0
        };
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
        // An infinite radius would push every particle to infinity.
        let radius = if self.config.collision_radius.is_finite() {
            self.config.collision_radius.max(0.0)
        } else {
            0.0
        };
        // Expand every finite collider once instead of once per particle, and
        // keep the union of the expanded bounds as a broadphase bound. A
        // particle outside that union cannot be inside any collider, so its
        // whole collider scan is skipped. Non-finite colliders are dropped
        // here; they were skipped per particle before and never moved
        // anything. Surviving colliders keep their original order, so the
        // correction sequence is exactly the same as the unoptimized loop.
        let expanded = &mut self.expanded_colliders;
        expanded.clear();
        expanded.reserve(self.colliders.len());
        let mut union_min = Vec3::splat(f32::INFINITY);
        let mut union_max = Vec3::splat(f32::NEG_INFINITY);
        for collider in &self.colliders {
            // Non-finite bounds cannot be resolved: skip the collider rather
            // than ejecting particles to infinity.
            if !vec3_is_finite(collider.min) || !vec3_is_finite(collider.max) {
                continue;
            }
            let min = collider.min - Vec3::splat(radius);
            let max = collider.max + Vec3::splat(radius);
            union_min = Vec3::new(
                union_min.x.min(min.x),
                union_min.y.min(min.y),
                union_min.z.min(min.z),
            );
            union_max = Vec3::new(
                union_max.x.max(max.x),
                union_max.y.max(max.y),
                union_max.z.max(max.z),
            );
            expanded.push((min, max));
        }
        if expanded.is_empty() {
            return;
        }
        for p in &mut self.particles {
            if p.pinned {
                continue;
            }
            // Broadphase: one union-AABB test rejects every collider at once.
            // NaN positions fail every comparison, so they still fall through
            // to the exact per-collider test (which never moves them), exactly
            // like the unoptimized loop.
            let position = p.position;
            if position.x < union_min.x
                || position.x > union_max.x
                || position.y < union_min.y
                || position.y > union_max.y
                || position.z < union_min.z
                || position.z > union_max.z
            {
                continue;
            }
            for &(min, max) in expanded.iter() {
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
                if !vec3_is_finite(correction) {
                    continue;
                }
                p.position += correction;
                // Cancel the velocity into the surface. Shifting `previous` by
                // the correction alone leaves the velocity unchanged, so a
                // particle resting on a collider would keep accumulating speed
                // and pop off the moment it leaves the surface.
                let normal = correction.normalize();
                if normal.length_squared() > 0.0 {
                    let velocity = p.position - p.previous;
                    let into_surface = velocity.dot(&normal);
                    if into_surface < 0.0 {
                        p.previous += normal * into_surface;
                    }
                }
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
            // `f32::max` discards a NaN operand, which would hide a poisoned
            // particle and report zero error; propagate it instead.
            .fold(0.0, |acc, error| {
                if acc.is_nan() || error.is_nan() {
                    f32::NAN
                } else {
                    acc.max(error)
                }
            })
    }
}

fn solve_distance(particles: &mut [ClothParticle], c: &DistanceConstraint) {
    let delta = particles[c.b].position - particles[c.a].position;
    let distance = delta.length();
    // Only a degenerate (zero or NaN) distance has no direction to solve
    // along. An absolute epsilon here silently disabled the solver for cloth
    // whose spacing is below that epsilon.
    if distance.is_nan() || distance <= 0.0 {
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
    ///
    /// Non-finite positions are ignored: accepting one would poison the whole
    /// rope permanently.
    pub fn set_anchor(&mut self, anchor: Vec3) {
        if !vec3_is_finite(anchor) {
            return;
        }
        self.particles[0].position = anchor;
        self.particles[0].previous = anchor;
    }

    /// Pulls the free end toward `target` by `strength` before the solver runs.
    ///
    /// Non-finite targets are ignored and a NaN strength is treated as zero,
    /// so the rope is never poisoned by them.
    pub fn pull_end(&mut self, target: Vec3, strength: f32) {
        if !vec3_is_finite(target) {
            return;
        }
        if let Some(end) = self.particles.last_mut() {
            let k = strength.clamp(0.0, 1.0);
            if !k.is_finite() {
                return;
            }
            end.position = end.position.lerp(&target, k);
        }
    }

    pub fn update(&mut self, dt: f32) {
        if dt <= 0.0 || !dt.is_finite() {
            return;
        }
        // Same spiral-of-death guard as `Cloth::update`: keep every substep at
        // or below MAX_SUBSTEP instead of splitting a huge delta into 8
        // oversized ones.
        let dt = dt.min(MAX_FRAME_DT);
        let steps = ((dt / MAX_SUBSTEP).ceil() as usize).clamp(1, MAX_SUBSTEPS);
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
    use std::alloc::{GlobalAlloc, Layout, System};
    use std::cell::Cell;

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

    fn finite(p: Vec3) -> bool {
        p.x.is_finite() && p.y.is_finite() && p.z.is_finite()
    }

    #[test]
    fn non_finite_dt_is_ignored() {
        let mut c = cloth();
        let before: Vec<Vec3> = c.positions().collect();
        for dt in [f32::NAN, f32::INFINITY, -1.0, 0.0] {
            c.update(dt);
        }
        let after: Vec<Vec3> = c.positions().collect();
        assert_eq!(before, after);
    }

    #[test]
    fn distance_solver_solves_tiny_constraints() {
        // Regression: an absolute 1e-6 epsilon used to skip every constraint
        // whose particles were closer than that, freezing tiny cloth/rope.
        let mut particles = [
            ClothParticle {
                position: Vec3::new(-5.0e-9, 0.0, 0.0),
                previous: Vec3::new(-5.0e-9, 0.0, 0.0),
                inv_mass: 1.0,
                pinned: false,
            },
            ClothParticle {
                position: Vec3::new(5.0e-9, 0.0, 0.0),
                previous: Vec3::new(5.0e-9, 0.0, 0.0),
                inv_mass: 1.0,
                pinned: false,
            },
        ];
        let constraint = DistanceConstraint {
            a: 0,
            b: 1,
            rest: 2.0e-8,
            stiffness: 1.0,
        };
        solve_distance(&mut particles, &constraint);
        let distance = (particles[1].position - particles[0].position).length();
        assert!((distance - 2.0e-8).abs() < 1.0e-10, "distance {distance}");
    }

    #[test]
    fn huge_frame_delta_is_clamped_for_cloth() {
        // Regression: a huge finite dt was split into 8 oversized substeps.
        // It must behave exactly like the largest supported frame delta.
        let mut huge = cloth();
        let mut capped = cloth();
        for _ in 0..40 {
            huge.update(3_600.0);
            capped.update(MAX_FRAME_DT);
        }
        for (a, b) in huge.positions().zip(capped.positions()) {
            assert!((a - b).length() < 1.0e-5, "{a:?} vs {b:?}");
        }
        for p in huge.positions() {
            assert!(finite(p), "{p:?}");
        }
    }

    #[test]
    fn huge_frame_delta_is_clamped_for_rope() {
        let anchor = Vec3::new(0.0, 8.0, 0.0);
        let mut huge = Rope::new(anchor, 6.0, 16);
        let mut capped = Rope::new(anchor, 6.0, 16);
        for _ in 0..40 {
            huge.update(3_600.0);
            capped.update(MAX_FRAME_DT);
        }
        for (a, b) in huge.positions().zip(capped.positions()) {
            assert!((a - b).length() < 1.0e-5, "{a:?} vs {b:?}");
        }
        for p in huge.positions() {
            assert!(finite(p), "{p:?}");
        }
    }

    #[test]
    fn collider_removes_velocity_into_the_surface() {
        // Regression: the collision used to shift `previous` by the correction,
        // which leaves the velocity untouched, so a resting particle kept
        // accumulating speed into the collider.
        let mut c = Cloth::new(
            Vec3::ZERO,
            ClothConfig {
                width: 3,
                height: 3,
                spacing: 1.0,
                ..ClothConfig::default()
            },
        );
        c.add_collider(AABB::new(Vec3::splat(-1.0), Vec3::splat(1.0)));
        let particle = &mut c.particles[4];
        particle.position = Vec3::new(0.0, 0.9, 0.0);
        particle.previous = Vec3::new(0.3, 1.1, 0.0);

        c.collide();

        let particle = &c.particles[4];
        let radius = c.config().collision_radius;
        assert!(
            (particle.position.y - (1.0 + radius)).abs() < 1.0e-5,
            "not pushed out: {:?}",
            particle.position
        );
        assert!(
            particle.velocity().y.abs() < 1.0e-6,
            "normal velocity kept: {:?}",
            particle.velocity()
        );
        assert!(
            (particle.velocity().x + 0.3).abs() < 1.0e-6,
            "tangential velocity lost: {:?}",
            particle.velocity()
        );
    }

    #[test]
    fn non_finite_collider_bounds_are_skipped() {
        let mut c = cloth();
        c.add_collider(AABB::new(
            Vec3::splat(f32::NEG_INFINITY),
            Vec3::splat(f32::INFINITY),
        ));
        for _ in 0..30 {
            c.update(1.0 / 60.0);
        }
        for p in c.positions() {
            assert!(finite(p), "poisoned by an infinite collider: {p:?}");
        }
    }

    #[test]
    fn non_finite_collision_radius_is_treated_as_zero() {
        let mut c = cloth();
        c.config_mut().collision_radius = f32::INFINITY;
        c.add_collider(AABB::new(Vec3::splat(-1.0), Vec3::splat(1.0)));
        for _ in 0..30 {
            c.update(1.0 / 60.0);
        }
        for p in c.positions() {
            assert!(finite(p), "poisoned by an infinite radius: {p:?}");
        }
    }

    /// The pre-broadphase collision loop, kept verbatim in the test so the
    /// optimized path can be compared bit for bit against it.
    fn brute_force_collide(c: &mut Cloth) {
        let radius = if c.config.collision_radius.is_finite() {
            c.config.collision_radius.max(0.0)
        } else {
            0.0
        };
        for p in &mut c.particles {
            if p.pinned {
                continue;
            }
            for collider in &c.colliders {
                if !vec3_is_finite(collider.min) || !vec3_is_finite(collider.max) {
                    continue;
                }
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
                if !vec3_is_finite(correction) {
                    continue;
                }
                p.position += correction;
                let normal = correction.normalize();
                if normal.length_squared() > 0.0 {
                    let velocity = p.position - p.previous;
                    let into_surface = velocity.dot(&normal);
                    if into_surface < 0.0 {
                        p.previous += normal * into_surface;
                    }
                }
            }
        }
    }

    #[test]
    fn broadphase_reuses_storage_without_retaining_stale_bounds() {
        let mut c = cloth();
        for i in 0..8 {
            c.add_collider(AABB::new(Vec3::splat(50.0 + i as f32), Vec3::splat(60.0)));
        }
        c.collide();
        let storage = c.expanded_colliders.as_ptr();
        assert_eq!(c.expanded_colliders.len(), 8);
        c.clear_colliders();
        c.add_collider(AABB::new(Vec3::splat(f32::NAN), Vec3::ONE));
        c.collide();
        assert!(c.expanded_colliders.is_empty());
        c.add_collider(AABB::new(Vec3::splat(80.0), Vec3::splat(81.0)));
        c.collide();
        assert_eq!(c.expanded_colliders.len(), 1);
        assert_eq!(c.expanded_colliders.as_ptr(), storage);
    }

    // -----------------------------------------------------------------------
    // Allocation probe
    // -----------------------------------------------------------------------

    /// Allocator that counts allocations per thread. Counting is off until a
    /// test enables it, so the other tests running in parallel in the same
    /// process are unaffected.
    struct CountingAllocator;

    thread_local! {
        static ALLOCATION_COUNT: Cell<usize> = const { Cell::new(0) };
        static COUNT_ALLOCATIONS: Cell<bool> = const { Cell::new(false) };
    }

    fn note_allocation() {
        let _ = COUNT_ALLOCATIONS.try_with(|counting| {
            if counting.get() {
                let _ = ALLOCATION_COUNT.try_with(|count| count.set(count.get() + 1));
            }
        });
    }

    unsafe impl GlobalAlloc for CountingAllocator {
        unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
            note_allocation();
            System.alloc(layout)
        }

        unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
            note_allocation();
            System.alloc_zeroed(layout)
        }

        unsafe fn realloc(&self, pointer: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
            note_allocation();
            System.realloc(pointer, layout, new_size)
        }

        unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
            System.dealloc(pointer, layout);
        }
    }

    #[global_allocator]
    static ALLOCATOR: CountingAllocator = CountingAllocator;

    /// Runs `work` and returns its value with the number of heap allocations
    /// it made on this thread.
    fn measure_allocations<T>(work: impl FnOnce() -> T) -> (T, usize) {
        ALLOCATION_COUNT.with(|count| count.set(0));
        COUNT_ALLOCATIONS.with(|counting| counting.set(true));
        let value = work();
        COUNT_ALLOCATIONS.with(|counting| counting.set(false));
        let count = ALLOCATION_COUNT.with(Cell::get);
        (value, count)
    }

    /// Steady state: once the scratch has grown to the collider count, repeated
    /// `collide()` calls must not allocate. The pin counts real heap
    /// allocations instead of inferring them from a stable pointer: a fresh
    /// `Vec` of the same size class can be served the same address by the
    /// allocator, so pointer and capacity stability alone prove nothing.
    /// The test above covers shrink/regrow; this one covers the hot path a
    /// running simulation actually executes.
    #[test]
    fn broadphase_steady_state_does_not_reallocate() {
        let mut c = cloth();
        // One collider overlapping the sheet and seven far away: both the
        // correction loop and the broadphase rejection run every call.
        c.add_collider(AABB::new(Vec3::new(-2.0, -1.0, -0.2), Vec3::new(2.0, 0.5, 0.2)));
        for i in 0..7 {
            c.add_collider(AABB::new(Vec3::splat(50.0 + i as f32), Vec3::splat(60.0)));
        }
        let before: Vec<Vec3> = c.positions().collect();

        // The first call is allowed to grow the scratch to the collider count.
        let ((), warmup) = measure_allocations(|| c.collide());
        assert!(warmup > 0, "the first collide() must grow the scratch");
        assert_eq!(c.expanded_colliders.len(), 8);
        // The overlapping collider is live: it corrected particles on the way.
        assert!(
            c.positions().zip(&before).any(|(after, before)| after != *before),
            "the near collider must actually correct particles"
        );

        // Non-vacuity: the probe observes the expansion path itself. Emptying
        // the scratch forces the next call to grow it again, exactly like the
        // first one did; a probe that missed that would also miss a
        // re-introduced per-call allocation.
        c.expanded_colliders = Vec::new();
        let ((), regrown) = measure_allocations(|| c.collide());
        assert!(regrown > 0, "the probe failed to observe the expansion path allocating");

        // Steady state: 240 calls with nothing left to grow.
        let ((), steady) = measure_allocations(|| {
            for _ in 0..240 {
                c.collide();
            }
        });
        assert_eq!(steady, 0, "steady-state collide() allocated {steady} times");
        assert_eq!(c.expanded_colliders.len(), 8);
    }

    #[test]
    fn broadphase_preserves_the_exact_collision_result() {
        // Overlapping colliders around and through the sheet, a collider
        // behind it, a far one and a non-finite one: every branch of the
        // collider loop is exercised while the broadphase can prune some.
        let mut c = cloth();
        c.add_collider(AABB::new(Vec3::new(-2.0, -1.0, -0.2), Vec3::new(2.0, 0.5, 0.2)));
        c.add_collider(AABB::new(Vec3::new(-0.5, 0.5, -0.5), Vec3::new(0.5, 1.5, 0.5)));
        c.add_collider(AABB::new(Vec3::new(-3.0, -4.0, 0.1), Vec3::new(3.0, -2.0, 0.4)));
        c.add_collider(AABB::new(Vec3::splat(500.0), Vec3::splat(501.0)));
        c.add_collider(AABB::new(
            Vec3::splat(f32::NEG_INFINITY),
            Vec3::splat(f32::INFINITY),
        ));

        for _ in 0..30 {
            c.update(1.0 / 60.0);
            let mut reference = c.clone();
            c.collide();
            brute_force_collide(&mut reference);
            for (optimized, expected) in c.particles.iter().zip(&reference.particles) {
                assert_eq!(optimized.position, expected.position);
                assert_eq!(optimized.previous, expected.previous);
            }
        }
    }

    #[test]
    fn far_away_collider_is_rejected_by_the_broadphase() {
        // A collider far outside the sheet must not change a single bit of the
        // simulation: its particles never enter the expanded union AABB.
        let mut reference = cloth();
        let mut with_far = cloth();
        with_far.add_collider(AABB::new(Vec3::splat(1000.0), Vec3::splat(1001.0)));
        for _ in 0..120 {
            reference.update(1.0 / 60.0);
            with_far.update(1.0 / 60.0);
            for (a, b) in reference.positions().zip(with_far.positions()) {
                assert_eq!(a, b);
            }
        }
    }

    #[test]
    fn non_finite_forces_and_damping_do_not_poison() {
        let mut c = cloth();
        c.set_wind(Vec3::new(f32::NAN, f32::INFINITY, 0.0));
        c.config_mut().gravity = Vec3::new(0.0, f32::NAN, 0.0);
        c.config_mut().damping = f32::NAN;
        for _ in 0..30 {
            c.update(1.0 / 60.0);
        }
        for p in c.positions() {
            assert!(finite(p), "poisoned by non-finite forces: {p:?}");
        }
    }

    #[test]
    fn pinning_clears_stored_velocity() {
        let mut c = Cloth::new(
            Vec3::new(-1.0, 2.0, 0.0),
            ClothConfig {
                width: 5,
                height: 5,
                spacing: 0.25,
                ..ClothConfig::default()
            },
        );
        for _ in 0..30 {
            c.update(1.0 / 60.0);
        }
        let (x, y) = (2, 4);
        let i = y * c.width() + x;
        assert!(
            c.particles[i].velocity().length() > 1.0e-4,
            "particle should be moving before it is pinned"
        );
        let position = c.particles[i].position;
        c.pin(x, y);
        assert_eq!(c.particles[i].position, position);
        assert_eq!(c.particles[i].velocity(), Vec3::ZERO);
    }

    #[test]
    fn rope_pull_end_ignores_non_finite_input() {
        let mut rope = Rope::new(Vec3::ZERO, 4.0, 10);
        rope.update(1.0 / 60.0);
        let before = rope.end();
        rope.pull_end(Vec3::new(1.0, 0.0, 0.0), f32::NAN);
        assert_eq!(rope.end(), before);
        rope.pull_end(Vec3::new(f32::NAN, 0.0, 0.0), 0.5);
        assert_eq!(rope.end(), before);
        rope.update(1.0 / 60.0);
        assert!(finite(rope.end()), "{:?}", rope.end());
    }

    #[test]
    fn rope_anchor_rejects_non_finite_positions() {
        let mut rope = Rope::new(Vec3::new(1.0, 2.0, 3.0), 4.0, 8);
        rope.set_anchor(Vec3::new(f32::NAN, 0.0, 0.0));
        assert_eq!(rope.anchor(), Vec3::new(1.0, 2.0, 3.0));
        rope.update(1.0 / 60.0);
        assert!(finite(rope.end()), "{:?}", rope.end());
    }

    #[test]
    fn construction_reports_the_simulated_dimensions() {
        let c = Cloth::new(
            Vec3::ZERO,
            ClothConfig {
                width: 0,
                height: 1,
                ..ClothConfig::default()
            },
        );
        assert_eq!((c.width(), c.height()), (2, 2));
        assert_eq!((c.config().width, c.config().height), (2, 2));
        assert_eq!(c.particle_count(), 4);
    }

    #[test]
    fn max_constraint_error_propagates_nan() {
        let mut c = cloth();
        c.particles[20].position = Vec3::new(f32::NAN, 0.0, 0.0);
        assert!(c.max_constraint_error().is_nan());
    }
}
