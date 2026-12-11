//! CPU particle system: deterministic emission, integration and billboard
//! vertex generation.
//!
//! The system is renderer-agnostic: it owns the particle pool and produces
//! [`ParticleVertex`] values a software rasterizer or a GPU uploader can expand
//! into billboards. Randomness is seeded and reproducible so gameplay effects
//! stay stable across runs and tests.

use ow_math::{Vec2, Vec3, Vec4};

/// Deterministic xorshift32 generator (never returns zero).
#[derive(Clone, Debug)]
struct Rng(u32);

impl Rng {
    fn new(seed: u32) -> Self {
        Self(if seed == 0 { 0x9E37_79B9 } else { seed })
    }

    fn next_u32(&mut self) -> u32 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        self.0 = x;
        x
    }

    /// Uniform in `0..1`.
    fn unit(&mut self) -> f32 {
        (self.next_u32() >> 8) as f32 / (1u32 << 24) as f32
    }

    fn range(&mut self, min: f32, max: f32) -> f32 {
        if max <= min {
            min
        } else {
            min + (max - min) * self.unit()
        }
    }
}

/// Emission and appearance parameters for one effect.
#[derive(Clone, Debug)]
pub struct ParticleEmitterConfig {
    pub max_particles: usize,
    /// Continuous emission while [`ParticleSystem::update`] is running.
    pub spawn_rate: f32,
    pub lifetime: (f32, f32),
    pub speed: (f32, f32),
    /// Half-angle of the emission cone, in degrees.
    pub spread_degrees: f32,
    pub gravity: Vec3,
    /// Velocity damping per second (`0` keeps momentum, `1` stops it in a second).
    pub drag: f32,
    /// Billboard size at birth and death.
    pub size: (f32, f32),
    pub color_start: Vec4,
    pub color_end: Vec4,
    /// Random offset added to the emitter position.
    pub position_jitter: Vec3,
}

impl Default for ParticleEmitterConfig {
    fn default() -> Self {
        Self {
            max_particles: 512,
            spawn_rate: 0.0,
            lifetime: (0.5, 1.5),
            speed: (1.0, 4.0),
            spread_degrees: 35.0,
            gravity: Vec3::new(0.0, -9.81, 0.0),
            drag: 0.0,
            size: (0.2, 0.0),
            color_start: Vec4::new(1.0, 1.0, 1.0, 1.0),
            color_end: Vec4::new(1.0, 1.0, 1.0, 0.0),
            position_jitter: Vec3::ZERO,
        }
    }
}

/// One live particle.
#[derive(Clone, Copy, Debug)]
pub struct Particle {
    pub position: Vec3,
    pub velocity: Vec3,
    pub age: f32,
    pub lifetime: f32,
    pub size: f32,
    pub color: Vec4,
}

impl Particle {
    /// Normalized age in `0..=1`.
    pub fn t(&self) -> f32 {
        if self.lifetime <= 0.0 {
            1.0
        } else {
            (self.age / self.lifetime).clamp(0.0, 1.0)
        }
    }

    pub fn is_alive(&self) -> bool {
        self.age < self.lifetime
    }
}

/// A billboard-ready particle vertex.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ParticleVertex {
    pub position: Vec3,
    pub color: Vec4,
    pub size: f32,
}

/// Per-instance billboard attributes: one instance expands into a textured
/// quad in the vertex shader (see [`ParticleInstance::expand`]).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ParticleInstance {
    /// Centre of the billboard in world space.
    pub position: Vec3,
    /// Base texture coordinate; each corner adds [`ParticleInstance::QUAD_UVS`].
    pub uv: Vec2,
    pub color: Vec4,
    /// Edge length of the quad in world units.
    pub size: f32,
}

/// One expanded quad corner, the non-instanced vertex layout.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ParticleQuadVertex {
    pub position: Vec3,
    pub uv: Vec2,
    pub color: Vec4,
    pub size: f32,
}

/// Orthonormal, camera-facing billboard basis.
///
/// `right` and `up` are the camera's world-space axes. They are normalized and
/// `up` is re-orthogonalized against `right` so the quad stays square even for
/// a slightly skewed input basis. A zero-length, parallel or non-finite basis
/// is degenerate, so the world XY basis is returned instead: the legacy quad
/// orientation, kept as the documented fallback.
fn billboard_basis(right: Vec3, up: Vec3) -> (Vec3, Vec3) {
    const MIN_LENGTH_SQUARED: f32 = 1.0e-8;
    let finite = |v: Vec3| v.x.is_finite() && v.y.is_finite() && v.z.is_finite();
    if !finite(right)
        || !finite(up)
        || right.length_squared() <= MIN_LENGTH_SQUARED
        || up.length_squared() <= MIN_LENGTH_SQUARED
    {
        return (Vec3::RIGHT, Vec3::UP);
    }
    let right = right.normalize();
    let up = (up - right * up.dot(&right)).normalize();
    if up.length_squared() <= MIN_LENGTH_SQUARED {
        return (Vec3::RIGHT, Vec3::UP);
    }
    (right, up)
}

impl ParticleInstance {
    /// Corner offsets in quad order: bottom-left, bottom-right, top-left, top-right.
    pub const QUAD_OFFSETS: [Vec2; 4] = [
        Vec2::new(-0.5, -0.5),
        Vec2::new(0.5, -0.5),
        Vec2::new(-0.5, 0.5),
        Vec2::new(0.5, 0.5),
    ];

    /// Corner UVs matching [`Self::QUAD_OFFSETS`].
    pub const QUAD_UVS: [Vec2; 4] = [
        Vec2::new(0.0, 0.0),
        Vec2::new(1.0, 0.0),
        Vec2::new(0.0, 1.0),
        Vec2::new(1.0, 1.0),
    ];

    /// Triangle-list index buffer for the four corners of [`Self::QUAD_OFFSETS`]
    /// (bottom-left, bottom-right, top-left, top-right).
    ///
    /// The winding is counter-clockwise seen from the side the billboard faces,
    /// so a camera-facing basis produced the front faces under OpenGL's default
    /// `GL_CCW` front-face rule: `[0, 1, 3]` and `[0, 3, 2]`.
    pub const QUAD_INDICES: [u32; 6] = [0, 1, 3, 0, 3, 2];

    /// Expands the instance into its four quad corners on the billboard plane
    /// spanned by the camera's `right` and `up` axes.
    ///
    /// The basis is normalized and orthogonalized first. If it is degenerate
    /// (zero length, parallel axes, or non-finite values), the quad falls back
    /// to the world XY plane (`right = +X`, `up = +Y`), the legacy orientation.
    pub fn expand(&self, right: Vec3, up: Vec3) -> [ParticleQuadVertex; 4] {
        let (right, up) = billboard_basis(right, up);
        std::array::from_fn(|corner| {
            let offset = Self::QUAD_OFFSETS[corner];
            let uv = Self::QUAD_UVS[corner];
            ParticleQuadVertex {
                position: self.position
                    + right * (offset.x * self.size)
                    + up * (offset.y * self.size),
                uv: Vec2::new(self.uv.x + uv.x, self.uv.y + uv.y),
                color: self.color,
                size: self.size,
            }
        })
    }
}

/// One material batch, with instances sorted back to front for alpha blending.
#[derive(Clone, Debug, PartialEq)]
pub struct ParticleBatch {
    pub material: u32,
    pub instances: Vec<ParticleInstance>,
}

fn instance_from_particle(particle: &Particle) -> ParticleInstance {
    ParticleInstance {
        position: particle.position,
        uv: Vec2::ZERO,
        color: particle.color,
        size: particle.size,
    }
}

/// Stable material-major, back-to-front depth order.
fn sort_keyed(entries: &mut [(u32, f32, ParticleInstance)]) {
    entries.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| b.1.total_cmp(&a.1)));
}

/// Pool + emitter.
#[derive(Clone, Debug)]
pub struct ParticleSystem {
    config: ParticleEmitterConfig,
    particles: Vec<Particle>,
    rng: Rng,
    spawn_accumulator: f32,
    emitted_total: u64,
    direction: Vec3,
}

impl ParticleSystem {
    pub fn new(config: ParticleEmitterConfig) -> Self {
        Self::with_seed(config, 0x1234_5678)
    }

    pub fn with_seed(config: ParticleEmitterConfig, seed: u32) -> Self {
        Self {
            particles: Vec::with_capacity(config.max_particles.min(4096)),
            config,
            rng: Rng::new(seed),
            spawn_accumulator: 0.0,
            emitted_total: 0,
            direction: Vec3::UP,
        }
    }

    pub fn config(&self) -> &ParticleEmitterConfig {
        &self.config
    }

    pub fn config_mut(&mut self) -> &mut ParticleEmitterConfig {
        &mut self.config
    }

    /// Main emission axis (normalized on use).
    pub fn set_direction(&mut self, direction: Vec3) {
        if direction.length_squared() > 1.0e-8 {
            self.direction = direction.normalize();
        }
    }

    pub fn particles(&self) -> &[Particle] {
        &self.particles
    }

    /// Number of live particles in the pool.
    ///
    /// Expired entries that have not been retained away yet are not counted,
    /// matching [`Self::live_particles`] and the vertex/instance builders.
    pub fn alive_count(&self) -> usize {
        self.live_particles().count()
    }

    pub fn capacity(&self) -> usize {
        self.config.max_particles
    }

    pub fn emitted_total(&self) -> u64 {
        self.emitted_total
    }

    /// Emits up to `count` particles at `position`, respecting the pool cap.
    pub fn emit(&mut self, position: Vec3, count: u32) {
        let spread = self.config.spread_degrees.clamp(0.0, 180.0).to_radians();
        let cos_spread = spread.cos();
        let direction = self.direction;

        let right = if direction.cross(Vec3::UP).length_squared() < 1.0e-6 {
            Vec3::RIGHT
        } else {
            direction.cross(Vec3::UP).normalize()
        };
        let up = right.cross(direction).normalize();

        for _ in 0..count {
            if self.particles.len() >= self.config.max_particles {
                break;
            }
            // Uniform direction inside a cone around `direction`.
            let cos_theta = 1.0 - self.rng.unit() * (1.0 - cos_spread);
            let sin_theta = (1.0 - cos_theta * cos_theta).max(0.0).sqrt();
            let phi = self.rng.unit() * std::f32::consts::TAU;
            let dir = direction * cos_theta
                + right * (sin_theta * phi.cos())
                + up * (sin_theta * phi.sin());

            let speed = self.rng.range(self.config.speed.0, self.config.speed.1);
            let lifetime = self.rng.range(self.config.lifetime.0, self.config.lifetime.1);
            let jitter = self.config.position_jitter;
            let position = position
                + Vec3::new(
                    self.rng.range(-jitter.x, jitter.x),
                    self.rng.range(-jitter.y, jitter.y),
                    self.rng.range(-jitter.z, jitter.z),
                );

            self.particles.push(Particle {
                position,
                velocity: dir * speed,
                age: 0.0,
                lifetime: lifetime.max(0.0),
                size: self.config.size.0,
                color: self.config.color_start,
            });
            self.emitted_total += 1;
        }
    }

    /// Continuous emission at `emitter_position`, then integrates every
    /// particle by `dt`.
    ///
    /// Only a finite, positive `dt` advances the system: a `NaN` or infinite
    /// step would poison the spawn accumulator and the particle state instead
    /// of producing a meaningful frame.
    pub fn update(&mut self, dt: f32, emitter_position: Vec3) {
        if !dt.is_finite() || dt <= 0.0 {
            return;
        }
        if self.config.spawn_rate > 0.0 {
            // An extreme rate can overflow the accumulator even for a finite
            // dt, and an infinite accumulator would saturate emission forever.
            // Emission is capped by the pool anyway, so keep at most one pool
            // worth of backlog.
            let cap = self.config.max_particles as f32;
            self.spawn_accumulator =
                (self.spawn_accumulator + self.config.spawn_rate * dt).min(cap);
            let count = self.spawn_accumulator.floor() as u32;
            // The cast to f32 rounds up near `u32::MAX`; never go negative.
            self.spawn_accumulator = (self.spawn_accumulator - count as f32).max(0.0);
            if count > 0 {
                self.emit(emitter_position, count);
            }
        }
        self.advance(dt);
    }

    /// Integrates existing particles without emitting new ones.
    ///
    /// Only a finite, positive `dt` advances the system (see
    /// [`Self::update`]).
    pub fn advance(&mut self, dt: f32) {
        if !dt.is_finite() || dt <= 0.0 {
            return;
        }
        let gravity = self.config.gravity;
        let drag = (1.0 - self.config.drag * dt).clamp(0.0, 1.0);
        let (size_start, size_end) = self.config.size;
        let (color_start, color_end) = (self.config.color_start, self.config.color_end);

        for p in &mut self.particles {
            p.age += dt;
            p.velocity += gravity * dt;
            p.velocity *= drag;
            p.position += p.velocity * dt;
            let t = p.t();
            p.size = size_start + (size_end - size_start) * t;
            p.color = Vec4::new(
                color_start.x + (color_end.x - color_start.x) * t,
                color_start.y + (color_end.y - color_start.y) * t,
                color_start.z + (color_end.z - color_start.z) * t,
                color_start.w + (color_end.w - color_start.w) * t,
            );
        }
        self.particles.retain(|p| p.is_alive());
    }

    /// Writes one vertex per live particle into `out`, reusing its allocation.
    ///
    /// `out` is cleared first. Expired particles are skipped exactly like
    /// [`Self::live_particles`], so the result matches [`Self::alive_count`].
    pub fn build_vertices_into(&self, out: &mut Vec<ParticleVertex>) {
        out.clear();
        out.extend(self.live_particles().map(|p| ParticleVertex {
            position: p.position,
            color: p.color,
            size: p.size,
        }));
    }

    /// Snapshot for a renderer, one vertex per live particle.
    ///
    /// Allocating convenience wrapper around [`Self::build_vertices_into`];
    /// hot paths should pass their own buffer instead.
    pub fn build_vertices(&self) -> Vec<ParticleVertex> {
        let mut vertices = Vec::with_capacity(self.alive_count());
        self.build_vertices_into(&mut vertices);
        vertices
    }

    /// Live particles in pool order; expired entries are skipped.
    pub fn live_particles(&self) -> impl Iterator<Item = &Particle> {
        self.particles.iter().filter(|p| p.is_alive())
    }

    /// Deterministic per-instance data for the live particles.
    ///
    /// Expired particles are culled, then the list is stable-sorted by
    /// `material` and back-to-front camera depth (squared distance), so equal
    /// keys keep their pool order. Pair each instance with
    /// [`ParticleInstance::QUAD_INDICES`] (or expand it with
    /// [`ParticleInstance::expand`]) to draw the billboard.
    pub fn build_instances(&self, material: u32, camera_position: Vec3) -> Vec<ParticleInstance> {
        let mut entries: Vec<(u32, f32, ParticleInstance)> = self
            .live_particles()
            .map(|p| {
                let depth = (p.position - camera_position).length_squared();
                (material, depth, instance_from_particle(p))
            })
            .collect();
        sort_keyed(&mut entries);
        entries
            .into_iter()
            .map(|(_, _, instance)| instance)
            .collect()
    }

    /// Non-instanced reference output: four quad vertices per live particle,
    /// in pool order, expanded on the billboard plane spanned by `right`/`up`.
    pub fn build_quad_vertices(&self, right: Vec3, up: Vec3) -> Vec<ParticleQuadVertex> {
        self.live_particles()
            .flat_map(|p| instance_from_particle(p).expand(right, up))
            .collect()
    }

    pub fn clear(&mut self) {
        self.particles.clear();
        self.spawn_accumulator = 0.0;
    }
}

/// Batches several systems together.
///
/// Every system contributes its live particles under `material`; expired
/// particles are culled, then the combined list is stable-sorted by material
/// (ascending) and camera depth (back to front) and grouped per material.
pub fn batch_instances<'a>(
    systems: impl IntoIterator<Item = (u32, &'a ParticleSystem)>,
    camera_position: Vec3,
) -> Vec<ParticleBatch> {
    let mut entries: Vec<(u32, f32, ParticleInstance)> = Vec::new();
    for (material, system) in systems {
        for particle in system.live_particles() {
            let depth = (particle.position - camera_position).length_squared();
            entries.push((material, depth, instance_from_particle(particle)));
        }
    }
    sort_keyed(&mut entries);
    let mut batches: Vec<ParticleBatch> = Vec::new();
    for (material, _, instance) in entries {
        match batches.last_mut() {
            Some(batch) if batch.material == material => batch.instances.push(instance),
            _ => batches.push(ParticleBatch {
                material,
                instances: vec![instance],
            }),
        }
    }
    batches
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config() -> ParticleEmitterConfig {
        ParticleEmitterConfig {
            max_particles: 64,
            spawn_rate: 10.0,
            lifetime: (1.0, 1.0),
            speed: (2.0, 2.0),
            spread_degrees: 15.0,
            gravity: Vec3::new(0.0, -10.0, 0.0),
            drag: 0.0,
            size: (1.0, 0.0),
            color_start: Vec4::new(1.0, 0.5, 0.0, 1.0),
            color_end: Vec4::new(0.0, 0.0, 1.0, 0.0),
            position_jitter: Vec3::ZERO,
        }
    }

    #[test]
    fn same_seed_same_particles() {
        let mut a = ParticleSystem::with_seed(config(), 7);
        let mut b = ParticleSystem::with_seed(config(), 7);
        a.set_direction(Vec3::new(1.0, 1.0, 0.0));
        b.set_direction(Vec3::new(1.0, 1.0, 0.0));
        a.emit(Vec3::ZERO, 16);
        b.emit(Vec3::ZERO, 16);
        for (pa, pb) in a.particles().iter().zip(b.particles()) {
            assert_eq!(pa.position, pb.position);
            assert_eq!(pa.velocity, pb.velocity);
        }
    }

    #[test]
    fn gravity_curves_the_trajectory() {
        let mut system = ParticleSystem::new(ParticleEmitterConfig {
            gravity: Vec3::new(0.0, -9.81, 0.0),
            spread_degrees: 0.0,
            ..config()
        });
        system.set_direction(Vec3::UP);
        system.emit(Vec3::ZERO, 1);
        let vy0 = system.particles()[0].velocity.y;
        system.advance(0.5);
        let vy1 = system.particles()[0].velocity.y;
        assert!(vy1 < vy0, "gravity must reduce vertical velocity");
    }

    #[test]
    fn particles_expire_after_their_lifetime() {
        let mut system = ParticleSystem::new(config());
        system.emit(Vec3::ZERO, 20);
        assert_eq!(system.alive_count(), 20);
        system.advance(0.5);
        assert_eq!(system.alive_count(), 20);
        system.advance(0.6);
        assert_eq!(system.alive_count(), 0);
    }

    #[test]
    fn non_finite_dt_is_rejected_without_poisoning_state() {
        let mut system = ParticleSystem::new(config());
        system.emit(Vec3::ZERO, 4);
        let snapshot = |system: &ParticleSystem| {
            system
                .particles()
                .iter()
                .map(|p| (p.position, p.velocity, p.age, p.size, p.color))
                .collect::<Vec<_>>()
        };
        let before = snapshot(&system);

        for dt in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            system.advance(dt);
            assert_eq!(snapshot(&system), before, "advance({dt}) must be a no-op");
            system.update(dt, Vec3::ZERO);
            assert_eq!(snapshot(&system), before, "update({dt}) must be a no-op");
        }
        assert_eq!(system.emitted_total(), 4, "a rejected dt must not emit");

        // The spawn accumulator survived the rejected steps: at 10/s, 0.1 s
        // still emits exactly one more particle.
        system.update(0.1, Vec3::ZERO);
        assert_eq!(system.emitted_total(), 5);
    }

    #[test]
    fn extreme_spawn_rate_keeps_the_accumulator_bounded() {
        let mut system = ParticleSystem::new(ParticleEmitterConfig {
            max_particles: 8,
            spawn_rate: f32::MAX,
            lifetime: (100.0, 100.0),
            ..config()
        });
        // Finite dt, but `rate * dt` overflows f32.
        system.update(1.0e30, Vec3::ZERO);
        assert!(system.spawn_accumulator.is_finite());
        assert_eq!(system.emitted_total(), 8, "emission stays pool-capped");

        system.update(1.0 / 60.0, Vec3::ZERO);
        assert!(system.spawn_accumulator.is_finite());
        assert!(system.spawn_accumulator >= 0.0);
    }

    #[test]
    fn continuous_emission_respects_rate_and_cap() {
        let mut system = ParticleSystem::new(ParticleEmitterConfig {
            max_particles: 8,
            spawn_rate: 10.0,
            lifetime: (100.0, 100.0),
            ..config()
        });
        system.update(1.0, Vec3::ZERO);
        assert_eq!(system.alive_count(), 8, "capped at max_particles");
        system.update(0.05, Vec3::ZERO);
        assert_eq!(system.alive_count(), 8);
    }

    #[test]
    fn spawn_rate_accumulates_fractional_frames() {
        let mut system = ParticleSystem::new(ParticleEmitterConfig {
            max_particles: 1000,
            spawn_rate: 10.0,
            lifetime: (100.0, 100.0),
            ..config()
        });
        for _ in 0..3 {
            system.update(1.0 / 30.0, Vec3::ZERO);
        }
        // 10/s for 0.1 s = exactly one particle.
        assert_eq!(system.emitted_total(), 1);
    }

    #[test]
    fn size_and_color_interpolate_over_lifetime() {
        let mut system = ParticleSystem::new(config());
        system.emit(Vec3::ZERO, 1);
        system.advance(0.5);
        let p = system.particles()[0];
        assert!((p.size - 0.5).abs() < 1.0e-4);
        assert!((p.color.x - 0.5).abs() < 1.0e-4);
        assert!((p.color.z - 0.5).abs() < 1.0e-4);
        assert!((p.color.w - 0.5).abs() < 1.0e-4);
    }

    #[test]
    fn drag_scrubs_speed() {
        let mut system = ParticleSystem::new(ParticleEmitterConfig {
            gravity: Vec3::ZERO,
            drag: 2.0,
            spread_degrees: 0.0,
            ..config()
        });
        system.emit(Vec3::ZERO, 1);
        let speed0 = system.particles()[0].velocity.length();
        system.advance(0.2);
        assert!(system.particles()[0].velocity.length() < speed0);
    }

    #[test]
    fn vertices_match_live_particles() {
        let mut system = ParticleSystem::new(config());
        system.emit(Vec3::ZERO, 5);
        assert_eq!(system.build_vertices().len(), 5);
    }

    fn push_particle(system: &mut ParticleSystem, position: Vec3, lifetime: f32, age: f32) {
        system.particles.push(Particle {
            position,
            velocity: Vec3::ZERO,
            age,
            lifetime,
            size: 1.0,
            color: Vec4::ONE,
        });
    }

    #[test]
    fn instances_expand_to_quad_corners() {
        let instance = ParticleInstance {
            position: Vec3::new(1.0, 2.0, 3.0),
            uv: Vec2::new(0.25, 0.5),
            color: Vec4::new(1.0, 0.5, 0.25, 1.0),
            size: 2.0,
        };
        let corners = instance.expand(Vec3::RIGHT, Vec3::UP);
        assert_eq!(corners[0].position, Vec3::new(0.0, 1.0, 3.0));
        assert_eq!(corners[3].position, Vec3::new(2.0, 3.0, 3.0));
        assert_eq!(corners[0].uv, Vec2::new(0.25, 0.5));
        assert_eq!(corners[3].uv, Vec2::new(1.25, 1.5));
        for corner in corners {
            assert_eq!(corner.color, instance.color);
            assert_eq!(corner.size, instance.size);
        }
    }

    #[test]
    fn quad_indices_wind_towards_a_camera_facing_basis() {
        let instance = ParticleInstance {
            position: Vec3::new(1.0, 2.0, 3.0),
            uv: Vec2::ZERO,
            color: Vec4::ONE,
            size: 2.0,
        };
        let (right, up) = (Vec3::RIGHT, Vec3::UP);
        let corners = instance.expand(right, up);
        let facing = right.cross(up);
        for triangle in ParticleInstance::QUAD_INDICES.chunks_exact(3) {
            let a = corners[triangle[0] as usize].position;
            let b = corners[triangle[1] as usize].position;
            let c = corners[triangle[2] as usize].position;
            let normal = (b - a).cross(c - a);
            assert!(
                normal.dot(&facing) > 0.0,
                "triangle {triangle:?} must be counter-clockwise seen from the camera side"
            );
        }

        // The six indices cover both halves of the quad: corners 1 and 2 are
        // shared, 0 and 3 are used by two triangles each.
        let mut used = ParticleInstance::QUAD_INDICES;
        used.sort_unstable();
        assert_eq!(used, [0, 0, 1, 2, 3, 3]);
    }

    #[test]
    fn instanced_output_equals_non_instanced_vertices_exactly() {
        let mut system = ParticleSystem::with_seed(config(), 11);
        system.set_direction(Vec3::new(0.3, 1.0, -0.2));
        system.emit(Vec3::ZERO, 16);
        system.advance(0.2);

        // Equal depth for every particle: the stable depth sort keeps pool
        // order, so the two outputs can be compared element by element.
        for particle in &mut system.particles {
            particle.position = Vec3::new(0.0, 0.0, 2.0);
        }

        let right = Vec3::new(0.0, 1.0, 0.0);
        let up = Vec3::new(0.0, 0.0, 1.0);
        let expected = system.build_quad_vertices(right, up);
        let actual: Vec<ParticleQuadVertex> = system
            .build_instances(7, Vec3::new(0.0, 0.0, 5.0))
            .into_iter()
            .flat_map(|instance| instance.expand(right, up))
            .collect();

        assert_eq!(actual.len(), system.alive_count() * 4);
        assert_eq!(actual, expected);
    }

    #[test]
    fn expand_billboards_on_the_camera_plane() {
        let instance = ParticleInstance {
            position: Vec3::new(1.0, 2.0, 3.0),
            uv: Vec2::ZERO,
            color: Vec4::ONE,
            size: 2.0,
        };
        // Camera looking down -X: right = +Z, up = +Y.
        let right = Vec3::new(0.0, 0.0, 1.0);
        let up = Vec3::new(0.0, 1.0, 0.0);
        let corners = instance.expand(right, up);
        assert_eq!(corners[0].position, Vec3::new(1.0, 1.0, 2.0));
        assert_eq!(corners[1].position, Vec3::new(1.0, 1.0, 4.0));
        assert_eq!(corners[2].position, Vec3::new(1.0, 3.0, 2.0));
        assert_eq!(corners[3].position, Vec3::new(1.0, 3.0, 4.0));
        // Every corner lies on the billboard plane through the centre.
        let normal = right.cross(up);
        for corner in corners {
            assert!((corner.position - instance.position).dot(&normal).abs() < 1.0e-6);
        }
    }

    #[test]
    fn expand_falls_back_to_xy_for_a_degenerate_basis() {
        let instance = ParticleInstance {
            position: Vec3::new(1.0, 2.0, 3.0),
            uv: Vec2::ZERO,
            color: Vec4::ONE,
            size: 2.0,
        };
        let xy = instance.expand(Vec3::RIGHT, Vec3::UP);
        for (right, up) in [
            (Vec3::ZERO, Vec3::ZERO),
            (Vec3::ZERO, Vec3::UP),
            (Vec3::RIGHT, Vec3::ZERO),
            (Vec3::RIGHT, Vec3::RIGHT),
            (Vec3::new(f32::NAN, 0.0, 0.0), Vec3::UP),
        ] {
            assert_eq!(
                instance.expand(right, up),
                xy,
                "degenerate basis ({right:?}, {up:?}) must fall back to XY"
            );
        }
    }

    #[test]
    fn build_vertices_skips_expired_particles_and_reuses_buffers() {
        let mut system = ParticleSystem::new(config());
        push_particle(&mut system, Vec3::new(1.0, 0.0, 0.0), 1.0, 0.5);
        push_particle(&mut system, Vec3::new(2.0, 0.0, 0.0), 1.0, 2.0);
        push_particle(&mut system, Vec3::new(3.0, 0.0, 0.0), 1.0, 0.0);

        assert_eq!(system.alive_count(), 2, "expired entries are not alive");

        let mut buffer = Vec::with_capacity(16);
        system.build_vertices_into(&mut buffer);
        assert_eq!(buffer.len(), 2);
        assert_eq!(buffer[0].position, Vec3::new(1.0, 0.0, 0.0));
        assert_eq!(buffer[1].position, Vec3::new(3.0, 0.0, 0.0));
        assert_eq!(buffer, system.build_vertices());

        // Reusing the buffer replaces its contents instead of appending, and
        // never needs to grow it.
        let capacity = buffer.capacity();
        system.build_vertices_into(&mut buffer);
        assert_eq!(buffer.len(), 2);
        assert_eq!(buffer.capacity(), capacity);
    }

    #[test]
    fn pool_and_vertex_buffers_stay_bounded_and_deterministic() {
        let mut system = ParticleSystem::with_seed(
            ParticleEmitterConfig {
                max_particles: 8,
                spawn_rate: 60.0,
                lifetime: (0.1, 0.3),
                speed: (0.0, 5.0),
                ..config()
            },
            3,
        );
        let mut vertices = Vec::new();
        for frame in 0..240 {
            system.update(1.0 / 60.0, Vec3::new(frame as f32 * 0.01, 0.0, 0.0));
            assert!(system.alive_count() <= system.capacity());
            assert!(system.particles().len() <= system.capacity());
            system.build_vertices_into(&mut vertices);
            assert_eq!(vertices.len(), system.alive_count());
            assert!(
                system.build_instances(0, Vec3::new(0.0, 0.0, 5.0)).len() <= system.capacity()
            );
        }
        assert!(system.emitted_total() > 0);

        // A warmed buffer keeps its allocation instead of growing per frame.
        let vertex_capacity = vertices.capacity();
        for _ in 0..10 {
            system.build_vertices_into(&mut vertices);
        }
        assert_eq!(vertices.capacity(), vertex_capacity);

        // Identical state produces identical output in a deterministic order.
        assert_eq!(system.build_vertices(), system.build_vertices());
        assert_eq!(
            system.build_instances(0, Vec3::new(0.0, 0.0, 5.0)),
            system.build_instances(0, Vec3::new(0.0, 0.0, 5.0))
        );
    }

    #[test]
    fn batches_sort_by_material_then_back_to_front() {
        let mut near_far = ParticleSystem::new(config());
        push_particle(&mut near_far, Vec3::new(0.0, 0.0, 1.0), 10.0, 0.0);
        push_particle(&mut near_far, Vec3::new(0.0, 0.0, 5.0), 10.0, 0.0);
        let mut middle = ParticleSystem::new(config());
        push_particle(&mut middle, Vec3::new(0.0, 0.0, 2.0), 10.0, 0.0);

        let batches = batch_instances([(3, &near_far), (1, &middle)], Vec3::ZERO);
        assert_eq!(batches.len(), 2);
        assert_eq!(batches[0].material, 1);
        assert_eq!(batches[1].material, 3);
        // Back to front: the farthest particle comes first.
        assert_eq!(batches[1].instances[0].position, Vec3::new(0.0, 0.0, 5.0));
        assert_eq!(batches[1].instances[1].position, Vec3::new(0.0, 0.0, 1.0));
    }

    #[test]
    fn expired_particles_are_culled() {
        let mut system = ParticleSystem::new(config());
        push_particle(&mut system, Vec3::ZERO, 1.0, 2.0);
        push_particle(&mut system, Vec3::ZERO, 1.0, 0.5);
        assert_eq!(system.alive_count(), 1);
        assert_eq!(system.live_particles().count(), 1);
        assert_eq!(system.build_instances(0, Vec3::ZERO).len(), 1);
        assert_eq!(system.build_quad_vertices(Vec3::RIGHT, Vec3::UP).len(), 4);
    }

    #[test]
    fn batching_is_stable_and_deterministic() {
        let mut system = ParticleSystem::new(config());
        push_particle(&mut system, Vec3::ZERO, 10.0, 0.0);
        push_particle(&mut system, Vec3::ZERO, 10.0, 0.0);
        system.particles[0].color = Vec4::new(1.0, 0.0, 0.0, 1.0);
        system.particles[1].color = Vec4::new(0.0, 1.0, 0.0, 1.0);

        let first = system.build_instances(5, Vec3::ZERO);
        let second = system.build_instances(5, Vec3::ZERO);
        assert_eq!(first, second, "same input must give the same output");
        // Equal material and depth: the stable sort keeps pool order.
        assert_eq!(first[0].color, Vec4::new(1.0, 0.0, 0.0, 1.0));
        assert_eq!(first[1].color, Vec4::new(0.0, 1.0, 0.0, 1.0));
    }
}
