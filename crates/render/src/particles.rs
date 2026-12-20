//! CPU particle system: deterministic emission, integration and billboard
//! vertex generation.
//!
//! The system is renderer-agnostic: it owns the particle pool and produces
//! [`ParticleVertex`] values a software rasterizer or a GPU uploader can expand
//! into billboards. Randomness is seeded and reproducible so gameplay effects
//! stay stable across runs and tests.

use ow_math::{Vec2, Vec3, Vec4};

/// A finite value, or `fallback` for NaN and the infinities.
///
/// The emitter config fields are public, so an authoring or asset path can put
/// a non-finite value straight into them; without this the poison would reach
/// [`ParticleVertex`] (and therefore a vertex buffer) unchanged.
fn finite_or(value: f32, fallback: f32) -> f32 {
    if value.is_finite() {
        value
    } else {
        fallback
    }
}

/// `value` when every component is finite, else `fallback`.
fn finite_vec3_or(value: Vec3, fallback: Vec3) -> Vec3 {
    if value.x.is_finite() && value.y.is_finite() && value.z.is_finite() {
        value
    } else {
        fallback
    }
}

/// `value` when every component is finite, else `fallback`.
fn finite_vec4_or(value: Vec4, fallback: Vec4) -> Vec4 {
    if value.x.is_finite() && value.y.is_finite() && value.z.is_finite() && value.w.is_finite() {
        value
    } else {
        fallback
    }
}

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
            let t = self.unit();
            // `min + (max - min) * t` overflows for a symmetric range such as
            // `(-f32::MAX, f32::MAX)`, where `max - min` is infinite even though
            // both bounds are finite. The convex combination cannot overflow for
            // finite `min <= max`, so hostile config bounds stay representable.
            let value = min * (1.0 - t) + max * t;
            if value.is_finite() {
                value
            } else {
                min
            }
        }
    }
}

/// Largest pool a single [`ParticleSystem`] will grow to.
///
/// [`ParticleEmitterConfig::max_particles`] is a public field with no upper
/// bound, so without a ceiling one `update` with `max_particles: usize::MAX`
/// and a large spawn rate would try to allocate until the process dies.
pub const MAX_PARTICLES: usize = 65_536;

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
    /// Normalized age in `0..=1`: the life-alpha factor that scales size and
    /// colour, and the contract the prologue's quad builders mirror.
    ///
    /// The denominator is tested *before* the division because `f32::clamp` does
    /// not sanitise NaN — `NaN.clamp(0.0, 1.0)` is `NaN`, which would then reach
    /// a vertex attribute through `size` and `color`. `NaN` fails every
    /// comparison (including `<= 0.0`), so it needs its own branch rather than
    /// being folded into the non-positive case: a lifetime of zero or a negative
    /// one is fully expired, while an infinite one means "never expires" and must
    /// keep reading as fresh. Both fields are public, so nothing here may rely on
    /// `emit` having sanitised them first.
    pub fn t(&self) -> f32 {
        if self.lifetime.is_nan() || self.lifetime <= 0.0 {
            return 1.0;
        }
        let raw = self.age / self.lifetime;
        if raw.is_nan() {
            1.0
        } else {
            raw.clamp(0.0, 1.0)
        }
    }

    pub fn is_alive(&self) -> bool {
        self.age < self.lifetime
    }

    /// Whether this particle's attributes can be written into a vertex buffer.
    ///
    /// Integration is plain `f32` arithmetic, so an extreme but *finite* config
    /// (`gravity` near `f32::MAX`, a large `speed`, a huge `position_jitter`)
    /// can overflow a position to infinity over a few frames. A particle that
    /// has flown out of the representable range can never be drawn, so it is
    /// dropped rather than emitted as an `inf` vertex.
    pub fn is_drawable(&self) -> bool {
        let finite3 = |v: Vec3| v.x.is_finite() && v.y.is_finite() && v.z.is_finite();
        finite3(self.position) && self.size.is_finite() && finite3(self.velocity)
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

/// Stable back-to-front order by squared distance to `camera_position`.
///
/// Transparent billboards must be blended in this order: the farthest
/// instance is drawn first so nearer ones composite over it. Equal distances
/// keep their previous order because the sort is stable.
///
/// The depth key is the squared distance, the same key
/// [`ParticleSystem::build_instances`] sorts by; comparing squared distances
/// avoids a square root and orders exactly like the distance for
/// non-negative values. Non-finite positions order deterministically through
/// [`f32::total_cmp`] instead of panicking.
pub fn sort_instances_back_to_front(instances: &mut [ParticleInstance], camera_position: Vec3) {
    instances.sort_by(|a, b| {
        let depth_a = (a.position - camera_position).length_squared();
        let depth_b = (b.position - camera_position).length_squared();
        depth_b.total_cmp(&depth_a)
    });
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

    /// Pool size this system will actually honour.
    ///
    /// `max_particles` is public and unbounded, so a single `update` could ask
    /// for `usize::MAX` particles; the pool is capped at
    /// [`MAX_PARTICLES`] instead (65,536 particles ≈ 3 MB of state).
    pub fn capacity(&self) -> usize {
        self.config.max_particles.min(MAX_PARTICLES)
    }

    pub fn emitted_total(&self) -> u64 {
        self.emitted_total
    }

    /// Emits up to `count` particles at `position`, respecting the pool cap.
    ///
    /// A non-finite emitter position spawns nothing: the particles would carry
    /// NaN positions into the vertex buffer, and [`Self::update`] already
    /// refuses a non-finite step for the same reason. Non-finite appearance
    /// fields of [`ParticleEmitterConfig`] fall back to a sane value
    /// (`size` 0, opaque white, no jitter) instead of poisoning the pool.
    pub fn emit(&mut self, position: Vec3, count: u32) {
        if count == 0 || !(position.x.is_finite() && position.y.is_finite() && position.z.is_finite())
        {
            return;
        }
        let spread = finite_or(self.config.spread_degrees, 35.0)
            .clamp(0.0, 180.0)
            .to_radians();
        let cos_spread = spread.cos();
        let direction = self.direction;
        let size = finite_or(self.config.size.0, 0.0);
        let color = finite_vec4_or(self.config.color_start, Vec4::ONE);

        let right = if direction.cross(Vec3::UP).length_squared() < 1.0e-6 {
            Vec3::RIGHT
        } else {
            direction.cross(Vec3::UP).normalize()
        };
        let up = right.cross(direction).normalize();

        // Expired entries that no `advance` has retained away yet must not block
        // an emission: `emit` is public and can be reached before the next
        // integration step (qa-render R11).
        if self.particles.len() >= self.capacity() {
            self.particles.retain(|particle| particle.is_alive());
        }

        for _ in 0..count {
            if self.particles.len() >= self.capacity() {
                break;
            }
            // Uniform direction inside a cone around `direction`.
            let cos_theta = 1.0 - self.rng.unit() * (1.0 - cos_spread);
            let sin_theta = (1.0 - cos_theta * cos_theta).max(0.0).sqrt();
            let phi = self.rng.unit() * std::f32::consts::TAU;
            let dir = direction * cos_theta
                + right * (sin_theta * phi.cos())
                + up * (sin_theta * phi.sin());

            let speed = self.rng.range(
                finite_or(self.config.speed.0, 0.0),
                finite_or(self.config.speed.1, 0.0),
            );
            let lifetime = self.rng.range(
                finite_or(self.config.lifetime.0, 0.0),
                finite_or(self.config.lifetime.1, 0.0),
            );
            let jitter = finite_vec3_or(self.config.position_jitter, Vec3::ZERO);
            let position = position
                + Vec3::new(
                    self.rng.range(-jitter.x, jitter.x),
                    self.rng.range(-jitter.y, jitter.y),
                    self.rng.range(-jitter.z, jitter.z),
                );
            // A jitter comparable to `f32::MAX` can push the spawn position out of
            // range even though both addends are finite; such a particle cannot be
            // placed anywhere, so it is not emitted at all.
            if !(position.x.is_finite() && position.y.is_finite() && position.z.is_finite()) {
                continue;
            }

            self.particles.push(Particle {
                position,
                velocity: dir * speed,
                age: 0.0,
                lifetime: lifetime.max(0.0),
                size,
                color,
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
            let cap = self.capacity() as f32;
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
    /// [`Self::update`]). Non-finite config fields (`gravity`, `drag`, `size`,
    /// `color_start`/`color_end`) are read through the same fallbacks as
    /// [`Self::emit`], so a poisoned config cannot write NaN into the vertex
    /// attributes.
    pub fn advance(&mut self, dt: f32) {
        if !dt.is_finite() || dt <= 0.0 {
            return;
        }
        let gravity = finite_vec3_or(self.config.gravity, Vec3::ZERO);
        let drag = (1.0 - finite_or(self.config.drag, 0.0) * dt).clamp(0.0, 1.0);
        let (size_start, size_end) = (
            finite_or(self.config.size.0, 0.0),
            finite_or(self.config.size.1, 0.0),
        );
        let (color_start, color_end) = (
            finite_vec4_or(self.config.color_start, Vec4::ONE),
            finite_vec4_or(self.config.color_end, Vec4::new(1.0, 1.0, 1.0, 0.0)),
        );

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
        self.particles
            .retain(|p| p.is_alive() && p.is_drawable());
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
    /// Allocating convenience wrapper around [`Self::build_vertices_into`]:
    /// every call allocates one fresh `Vec` sized for the live particles, so a
    /// per-frame caller should pass its own buffer to the `_into` form
    /// instead.
    #[must_use]
    pub fn build_vertices(&self) -> Vec<ParticleVertex> {
        let mut vertices = Vec::with_capacity(self.alive_count());
        self.build_vertices_into(&mut vertices);
        vertices
    }

    /// Live particles in pool order; expired entries are skipped.
    pub fn live_particles(&self) -> impl Iterator<Item = &Particle> {
        self.particles.iter().filter(|p| p.is_alive())
    }

    /// Writes one instance per live particle into `out`, reusing its
    /// allocation.
    ///
    /// `out` is cleared first and stays in pool order: the draw owns the
    /// back-to-front ordering ([`sort_instances_back_to_front`]) because it is
    /// the one that blends. Expired pool entries are skipped exactly like
    /// [`Self::live_particles`].
    pub fn build_instances_into(&self, out: &mut Vec<ParticleInstance>) {
        out.clear();
        out.extend(self.live_particles().map(instance_from_particle));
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
    use crate::test_alloc::measure_allocations;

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
        for triangle in ParticleInstance::QUAD_INDICES.as_chunks::<3>().0 {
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

    /// The billboard plane is the camera's plane for *any* camera basis: a
    /// non-axis-aligned, non-unit, skewed pair of axes must be normalized and
    /// orthogonalized, not replaced by the world XY plane.
    ///
    /// This is the pin for the deferred audit's "`expand` is XY-plane" claim:
    /// the old implementation ignored its basis entirely, so every assertion
    /// below (exact corner positions on the camera plane, camera-facing normal,
    /// square corners) failed on it.
    #[test]
    fn expand_uses_an_arbitrary_camera_basis() {
        let instance = ParticleInstance {
            position: Vec3::new(-2.0, 0.5, 4.0),
            uv: Vec2::ZERO,
            color: Vec4::ONE,
            size: 0.75,
        };

        // An arbitrary look direction plus a `right`/`up` input pair that is
        // neither world-aligned, unit length, nor orthogonal.
        let view = Vec3::new(1.0, -3.0, 2.0).normalize();
        let right_input = view.cross(Vec3::UP) * 3.0;
        let up_input = right_input.cross(view) * 0.5 + right_input * 0.25;
        // The documented contract, computed independently of the module:
        // normalize `right`, then re-orthogonalize `up` against it.
        let right = right_input.normalize();
        let up = (up_input - right * up_input.dot(&right)).normalize();

        let corners = instance.expand(right_input, up_input);

        // The world XY plane is the documented *fallback*, never the result
        // for a valid arbitrary basis.
        assert_ne!(
            corners,
            instance.expand(Vec3::RIGHT, Vec3::UP),
            "an arbitrary camera basis must not collapse onto the XY plane"
        );

        let eps = 1.0e-5;
        for (corner, offset) in corners.iter().zip(ParticleInstance::QUAD_OFFSETS) {
            let expected = instance.position
                + right * (offset.x * instance.size)
                + up * (offset.y * instance.size);
            assert!(
                (corner.position - expected).length() < eps,
                "corner {corner:?} is not on the camera basis, expected {expected:?}"
            );
            assert_eq!(corner.color, instance.color);
            assert_eq!(corner.size, instance.size);
        }

        // The quad faces the camera: its normal opposes the look direction.
        assert!(
            right.cross(up).dot(&view) < -0.99,
            "the expanded quad must face the camera"
        );

        // ... and it is a square, not the sheared parallelogram a raw
        // (non-orthogonalized) `up` would produce.
        let edge_x = corners[1].position - corners[0].position;
        let edge_y = corners[2].position - corners[0].position;
        assert!((edge_x.length() - instance.size).abs() < eps);
        assert!((edge_y.length() - instance.size).abs() < eps);
        assert!(
            edge_x.dot(&edge_y).abs() < eps,
            "the quad corners must be square after orthogonalization"
        );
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

    /// A poisoned emitter config or emitter position never reaches the vertex
    /// buffer (qa-render sweep: public state → vertex buffer).
    ///
    /// Every `ParticleEmitterConfig` field is public, so an authoring or asset
    /// path can put NaN/infinity straight into it. `size`, `color`, `gravity`,
    /// `drag`, `spread_degrees`, `speed`, `lifetime` and `position_jitter` all
    /// end up in [`ParticleVertex`]/[`ParticleInstance`] attributes, and
    /// `emit`'s position offsets them, so the whole chain is checked here.
    #[test]
    fn non_finite_emitter_state_never_reaches_the_vertex_buffer() {
        let finite3 = |v: Vec3| v.x.is_finite() && v.y.is_finite() && v.z.is_finite();
        let finite4 = |v: Vec4| {
            v.x.is_finite() && v.y.is_finite() && v.z.is_finite() && v.w.is_finite()
        };

        let poisoned = ParticleEmitterConfig {
            max_particles: 8,
            spawn_rate: 120.0,
            lifetime: (f32::NAN, 1.0),
            speed: (f32::NAN, f32::INFINITY),
            spread_degrees: f32::NAN,
            gravity: Vec3::new(f32::NAN, f32::NEG_INFINITY, 0.0),
            drag: f32::NAN,
            size: (f32::NAN, f32::INFINITY),
            color_start: Vec4::new(f32::NAN, 0.0, 0.0, f32::INFINITY),
            color_end: Vec4::new(0.0, f32::NAN, 0.0, f32::NAN),
            position_jitter: Vec3::new(f32::NAN, f32::INFINITY, 0.0),
        };
        let mut system = ParticleSystem::new(poisoned);
        system.emit(Vec3::new(1.0, 2.0, 3.0), 4);
        system.update(0.05, Vec3::new(0.0, 1.0, 0.0));
        system.advance(0.05);

        let vertices = system.build_vertices();
        assert!(
            !vertices.is_empty(),
            "a poisoned config must still produce a drawable (sanitised) pool"
        );
        for vertex in &vertices {
            assert!(finite3(vertex.position), "non-finite position {vertex:?}");
            assert!(finite4(vertex.color), "non-finite colour {vertex:?}");
            assert!(vertex.size.is_finite(), "non-finite size {vertex:?}");
        }
        for instance in system.build_instances(3, Vec3::new(0.0, 0.0, -5.0)) {
            assert!(finite3(instance.position), "instance {instance:?}");
            assert!(finite4(instance.color), "instance {instance:?}");
            assert!(instance.size.is_finite(), "instance {instance:?}");
        }
        for quad in system.build_quad_vertices(Vec3::RIGHT, Vec3::UP) {
            assert!(finite3(quad.position), "quad vertex {quad:?}");
            assert!(finite4(quad.color), "quad vertex {quad:?}");
        }

        // A non-finite emitter position spawns nothing: there is no sane place
        // to put that particle, and `update` refuses a non-finite step for the
        // same reason.
        let mut system = ParticleSystem::new(ParticleEmitterConfig::default());
        system.emit(Vec3::new(f32::NAN, 0.0, 0.0), 4);
        system.emit(Vec3::new(0.0, 0.0, f32::INFINITY), 4);
        assert_eq!(system.particles().len(), 0, "a non-finite position must not spawn");
        assert_eq!(system.emitted_total(), 0);
        assert!(system.build_vertices().is_empty());

        // A finite position still spawns, so the guard is not a blanket refusal.
        system.emit(Vec3::new(0.0, 0.0, 0.0), 4);
        assert_eq!(system.particles().len(), 4);
        assert!(system.build_vertices().iter().all(|v| finite3(v.position)));
    }

    /// Adversarial configs (synthetic, no assets): every field at its documented
    /// maximum at once, and a pool filled with zero-lifetime particles.
    #[test]
    fn a_maximal_config_and_a_dead_pool_stay_bounded_and_finite() {
        // (0) The interpolator must stay finite *and* keep interpolating for a
        // symmetric hostile range: `-MAX + (MAX - -MAX) * t` overflows because
        // `max - min` is infinite even though both bounds are representable.
        // The finiteness fallback alone is not enough: it returns `min`, so every
        // draw collapses onto `-f32::MAX` — finite, silent, and systematically
        // biased instead of distributed. Both halves are asserted.
        {
            let mut rng = Rng::new(1);
            let draws: Vec<f32> = (0..64).map(|_| rng.range(-f32::MAX, f32::MAX)).collect();
            assert!(
                draws.iter().all(|value| value.is_finite()),
                "range(-f32::MAX, f32::MAX) produced a non-finite value: {draws:?}"
            );
            assert!(
                draws.iter().any(|value| *value > -f32::MAX),
                "a symmetric range must not collapse every draw onto its minimum: {draws:?}"
            );
        }

        // (1) Every field at its documented maximum at once. `max_particles` has
        // no documented upper bound, so `usize::MAX` is the hostile value.
        let maxed = ParticleEmitterConfig {
            max_particles: usize::MAX,
            spawn_rate: f32::MAX,
            lifetime: (f32::MAX, f32::MAX),
            speed: (0.0, f32::MAX),
            spread_degrees: 180.0,
            gravity: Vec3::splat(f32::MAX),
            drag: 1.0,
            size: (f32::MAX, f32::MAX),
            color_start: Vec4::splat(f32::MAX),
            color_end: Vec4::splat(f32::MAX),
            position_jitter: Vec3::splat(f32::MAX),
        };
        let mut system = ParticleSystem::new(maxed);
        assert_eq!(
            system.capacity(),
            MAX_PARTICLES,
            "an unbounded max_particles must be clamped to the hard pool ceiling"
        );
        for _ in 0..3 {
            system.update(1.0 / 60.0, Vec3::ZERO);
            for vertex in system.build_vertices() {
                assert!(
                    vertex.position.x.is_finite()
                        && vertex.position.y.is_finite()
                        && vertex.position.z.is_finite(),
                    "spawn overflow reached the vertex buffer: {vertex:?}"
                );
                assert!(vertex.size.is_finite(), "non-finite size {vertex:?}");
                assert!(
                    vertex.color.x.is_finite()
                        && vertex.color.y.is_finite()
                        && vertex.color.z.is_finite()
                        && vertex.color.w.is_finite(),
                    "non-finite colour {vertex:?}"
                );
            }
        }
        assert!(
            system.particles().len() <= MAX_PARTICLES,
            "pool grew past the ceiling: {}",
            system.particles().len()
        );
        assert!(
            system.emitted_total() > 0,
            "the maximal config must still emit"
        );

        // (1b) Integration overflow: a finite `gravity` at the `f32` ceiling with
        // no drag pushes positions out of range within two frames. Such a
        // particle can never be drawn, so it must be dropped before the vertex
        // buffer sees an infinity.
        let mut runaway = ParticleSystem::new(ParticleEmitterConfig {
            max_particles: 64,
            spawn_rate: 1.0e6,
            lifetime: (100.0, 100.0),
            speed: (1.0, 2.0),
            spread_degrees: 0.0,
            gravity: Vec3::splat(f32::MAX),
            drag: 0.0,
            size: (1.0, 1.0),
            color_start: Vec4::ONE,
            color_end: Vec4::ONE,
            position_jitter: Vec3::ZERO,
        });
        for _ in 0..4 {
            runaway.update(1.0, Vec3::ZERO);
            for vertex in runaway.build_vertices() {
                assert!(
                    vertex.position.x.is_finite()
                        && vertex.position.y.is_finite()
                        && vertex.position.z.is_finite(),
                    "integration overflow reached the vertex buffer: {vertex:?}"
                );
            }
        }
        assert!(runaway.emitted_total() > 0);

        // A plain-looking config must still produce drawable vertices, so the
        // guards above cannot pass by dropping every particle.
        let mut sane = ParticleSystem::new(ParticleEmitterConfig {
            max_particles: 512,
            spawn_rate: 200.0,
            lifetime: (0.5, 1.0),
            speed: (5.0, 20.0),
            spread_degrees: 45.0,
            gravity: Vec3::new(0.0, -9.81, 0.0),
            drag: 0.5,
            size: (0.1, 0.4),
            color_start: Vec4::ONE,
            color_end: Vec4::new(1.0, 0.0, 0.0, 0.0),
            position_jitter: Vec3::splat(0.5),
        });
        for _ in 0..60 {
            sane.update(1.0 / 60.0, Vec3::ZERO);
        }
        let sane_vertices = sane.build_vertices();
        assert!(!sane_vertices.is_empty(), "a normal effect must still draw");
        assert!(sane_vertices
            .iter()
            .all(|v| v.position.x.is_finite() && v.size.is_finite()));

        // (2) A pool full of zero-lifetime particles must not starve emission:
        // `emit` is public and can be called before any `advance` retains the
        // dead entries away.
        let mut system = ParticleSystem::new(ParticleEmitterConfig {
            max_particles: 4,
            spawn_rate: 0.0,
            lifetime: (0.0, 0.0),
            ..ParticleEmitterConfig::default()
        });
        system.emit(Vec3::ZERO, 4);
        assert_eq!(system.particles().len(), 4);
        assert_eq!(system.alive_count(), 0, "a zero lifetime is dead on arrival");
        system.emit(Vec3::ZERO, 4);
        assert_eq!(
            system.emitted_total(),
            8,
            "expired entries must not block a later emission"
        );
        assert_eq!(system.particles().len(), 4, "the pool ceiling still holds");
        assert!(system.build_vertices().is_empty());
    }

    #[test]
    fn build_vertices_skips_expired_particles_and_reuses_buffers() {        let mut system = ParticleSystem::new(config());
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

    /// The allocating wrapper's contract, pinned by real heap counts.
    ///
    /// The counting allocator lives in the crate-wide
    /// [`crate::test_alloc`] probe (shared with `deferred.rs`), so this pin
    /// counts actual allocations instead of inferring them from pointers:
    /// `build_vertices` allocates exactly the one exact-size buffer it
    /// returns, while `build_vertices_into` allocates nothing once the
    /// caller's buffer is warm. Pointer/capacity stability alone would prove
    /// nothing - a fresh `Vec` of the same size class can be served the same
    /// address - so the counts are the contract and the pointer checks are
    /// kept only as a corroborating observation.
    #[test]
    fn build_vertices_allocates_per_call_and_the_into_form_reuses() {
        let mut system = ParticleSystem::new(config());
        system.emit(Vec3::ZERO, 8);
        assert_eq!(system.alive_count(), 8);

        // Non-vacuity: a cold `_into` buffer must really grow, so a probe that
        // silently missed the allocation path would fail here instead of
        // reporting a meaningless zero below.
        let mut cold = Vec::new();
        let ((), cold_allocations) = measure_allocations(|| system.build_vertices_into(&mut cold));
        assert!(
            cold_allocations.count > 0,
            "the probe failed to observe a growing buffer allocate"
        );

        // The wrapper's count is exactly one, on every run: the buffer it
        // sizes for the live set and the extend into it never reallocates.
        for run in 0..3 {
            let (vertices, allocations) = measure_allocations(|| system.build_vertices());
            assert_eq!(vertices.len(), system.alive_count());
            assert_eq!(
                allocations.count, 1,
                "build_vertices must allocate exactly its one output buffer (run {run})"
            );
            assert!(
                allocations.largest >= vertices.len() * std::mem::size_of::<ParticleVertex>(),
                "the single allocation must be the {} -vertex buffer, saw {} bytes",
                vertices.len(),
                allocations.largest
            );
            assert_eq!(vertices, cold, "both forms agree on the vertices");
        }

        let first = system.build_vertices();
        let second = system.build_vertices();
        assert_eq!(
            first.capacity(),
            system.alive_count(),
            "the wrapper sizes the buffer for exactly the live set"
        );
        assert_ne!(
            first.as_ptr(),
            second.as_ptr(),
            "each call returns a fresh allocation"
        );

        // Warm the caller's buffer to the live set, then the steady state is
        // allocation-free and keeps the same allocation.
        let mut buffer = Vec::with_capacity(system.alive_count());
        system.build_vertices_into(&mut buffer);
        let (pointer, capacity) = (buffer.as_ptr(), buffer.capacity());
        let ((), steady) = measure_allocations(|| {
            for _ in 0..16 {
                system.build_vertices_into(&mut buffer);
            }
        });
        assert_eq!(
            steady.count, 0,
            "the _into form must not touch the heap in steady state"
        );
        assert_eq!(
            (buffer.as_ptr(), buffer.capacity()),
            (pointer, capacity),
            "the _into form must reuse the caller's allocation"
        );
        assert_eq!(buffer, first, "both forms agree on the vertices");
    }

    /// `alive_count` and the vertex builders agree on the live set even while
    /// an expired particle is still sitting in the pool: nothing has retained
    /// it away yet, so the pool length is *not* the alive count.
    ///
    /// This is the pin for the deferred audit's `alive_count`/`build_vertices`
    /// claims: on the old implementation `alive_count` returned
    /// `self.particles.len()` (3) and `build_vertices` emitted all three pool
    /// entries, so both assertions below failed.
    #[test]
    fn alive_count_and_built_vertices_match_the_live_set() {
        let mut system = ParticleSystem::new(config());
        push_particle(&mut system, Vec3::new(1.0, 0.0, 0.0), 1.0, 0.0);
        push_particle(&mut system, Vec3::new(2.0, 0.0, 0.0), 1.0, 2.0);
        push_particle(&mut system, Vec3::new(3.0, 0.0, 0.0), 1.0, 0.5);

        assert_eq!(system.particles().len(), 3, "the expired entry is still pooled");
        assert_eq!(system.alive_count(), 2, "an expired pool entry is not alive");
        assert_eq!(system.alive_count(), system.live_particles().count());

        let live: Vec<Vec3> = system.live_particles().map(|p| p.position).collect();
        // Pre-fill the buffer with a stale vertex: the builder must replace it,
        // not append to it.
        let mut buffer = vec![ParticleVertex {
            position: Vec3::splat(f32::NAN),
            color: Vec4::ZERO,
            size: 0.0,
        }];
        system.build_vertices_into(&mut buffer);
        assert_eq!(
            buffer.iter().map(|v| v.position).collect::<Vec<_>>(),
            live,
            "built vertices must be exactly the live particles, in pool order"
        );
        assert_eq!(system.build_vertices().len(), system.alive_count());
    }

    /// An expired particle whose pool space is recycled by a later emission
    /// must leave the alive set: `emit` retains dead entries away when the
    /// pool is full, so the count tracks the new live set, not the old pool.
    #[test]
    fn a_recycled_expired_particle_leaves_the_alive_set() {
        let mut system = ParticleSystem::new(ParticleEmitterConfig {
            max_particles: 2,
            spawn_rate: 0.0,
            lifetime: (1.0, 1.0),
            ..config()
        });
        push_particle(&mut system, Vec3::new(9.0, 0.0, 0.0), 1.0, 2.0);
        push_particle(&mut system, Vec3::new(8.0, 0.0, 0.0), 1.0, 2.0);
        assert_eq!(system.alive_count(), 0, "both entries are expired");
        assert!(system.build_vertices().is_empty());

        // The pool is full of dead entries: emission reclaims their space.
        system.emit(Vec3::new(1.0, 2.0, 3.0), 2);
        assert_eq!(system.particles().len(), 2, "the pool stays at its cap");
        assert_eq!(system.alive_count(), 2);
        assert_eq!(system.alive_count(), system.live_particles().count());

        let vertices = system.build_vertices();
        assert_eq!(vertices.len(), system.alive_count());
        assert!(
            vertices.iter().all(|v| {
                v.position != Vec3::new(9.0, 0.0, 0.0) && v.position != Vec3::new(8.0, 0.0, 0.0)
            }),
            "a recycled expired entry must not reappear in the vertex buffer: {vertices:?}"
        );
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

    /// `build_instances_into` is the reusable-buffer twin of
    /// `build_instances`: it replaces stale contents, writes exactly the live
    /// set, and keeps its allocation across calls.
    #[test]
    fn build_instances_into_reuses_the_buffer_and_writes_the_live_set() {
        let mut system = ParticleSystem::new(config());
        push_particle(&mut system, Vec3::new(1.0, 0.0, 0.0), 1.0, 0.0);
        push_particle(&mut system, Vec3::new(2.0, 0.0, 0.0), 1.0, 2.0);
        push_particle(&mut system, Vec3::new(3.0, 0.0, 0.0), 1.0, 0.5);

        // Pre-fill with a stale instance: the builder must replace, not append.
        let mut buffer = Vec::with_capacity(16);
        buffer.push(ParticleInstance {
            position: Vec3::splat(f32::NAN),
            uv: Vec2::ZERO,
            color: Vec4::ZERO,
            size: 0.0,
        });
        system.build_instances_into(&mut buffer);
        assert_eq!(buffer.len(), system.alive_count());
        assert_eq!(
            buffer.iter().map(|i| i.position).collect::<Vec<_>>(),
            vec![Vec3::new(1.0, 0.0, 0.0), Vec3::new(3.0, 0.0, 0.0)],
            "expired pool entries are skipped, live ones keep pool order"
        );

        let capacity = buffer.capacity();
        system.build_instances_into(&mut buffer);
        assert_eq!(buffer.len(), system.alive_count());
        assert_eq!(buffer.capacity(), capacity, "the buffer allocation is reused");
    }

    /// The blend order is far-to-near and stable: equal depths keep their
    /// input order so a batch never flickers between frames.
    #[test]
    fn sort_instances_back_to_front_is_stable_and_far_first() {
        let instance = |id: f32, z: f32| ParticleInstance {
            position: Vec3::new(0.0, 0.0, z),
            uv: Vec2::ZERO,
            color: Vec4::ONE,
            size: id,
        };
        // `size` is the identity; positions differ only in depth.
        let mut instances = vec![
            instance(1.0, 1.0),
            instance(2.0, 5.0),
            instance(3.0, 3.0),
            instance(4.0, 5.0),
        ];
        sort_instances_back_to_front(&mut instances, Vec3::ZERO);
        assert_eq!(
            instances.iter().map(|i| i.size).collect::<Vec<_>>(),
            vec![2.0, 4.0, 3.0, 1.0],
            "farthest first, ties in input order"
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

    /// The life-alpha factor is the `max_life` denominator behind every particle
    /// quad: `t()` scales size and colour, so a non-finite value here reaches a
    /// vertex attribute. `clamp` does not sanitise NaN, and NaN is the one
    /// hostile value that survives every comparison-based guard — which is why it
    /// needs its own branch rather than being folded into the `<= 0.0` case.
    ///
    /// The early return is *load-bearing*, and only for the negative half of
    /// `lifetime <= 0.0`: a NaN lifetime reaches the `raw.is_nan()` branch and a
    /// zero one produces `inf` (or `0/0`) and clamps to the same `1.0`, but a
    /// negative lifetime divides into a negative fraction, which the clamp turns
    /// into `0.0` — a dead particle reported as fresh. Both `age > 0` and
    /// `age == 0` are pinned, because the latter lands on `-0.0` rather than
    /// `0.0`: a second, quiet way to get "not expired" out of an expired
    /// particle.
    #[test]
    fn the_life_alpha_stays_finite_for_a_hostile_lifetime() {
        // Zero, negative and non-finite: reachable through the public `Particle`
        // fields (and, for the config route below, through an emitter config).
        // The expected value is part of the row: "finite and in range" is
        // satisfied by a wrong-but-finite answer.
        let hostile = [
            (0.0f32, 1.0f32, "zero"),
            (-1.0, 1.0, "negative"),
            (f32::NAN, 1.0, "NaN"),
            (f32::NEG_INFINITY, 1.0, "negatively infinite"),
            (f32::INFINITY, 0.0, "infinite"),
        ];

        for (lifetime, expected, label) in hostile {
            let mut system = ParticleSystem::new(config());
            push_particle(&mut system, Vec3::ZERO, lifetime, 0.25);
            let t = system.particles[0].t();
            assert!(
                t.is_finite(),
                "t() must stay finite for a {label} lifetime, got {t}"
            );
            assert!(
                (0.0..=1.0).contains(&t),
                "t() must stay a normalized age for a {label} lifetime, got {t}"
            );
            assert_eq!(
                t, expected,
                "a {label} lifetime must read as {expected}, got {t}"
            );
        }

        // The early return, isolated: only a negative lifetime distinguishes it
        // from the branches below, so these two rows are the ones that fail if
        // it is ever deleted as redundant.
        for age in [0.0f32, 5.0] {
            let mut expired = ParticleSystem::new(config());
            push_particle(&mut expired, Vec3::ZERO, -1.0, age);
            let t = expired.particles[0].t();
            assert_eq!(
                t, 1.0,
                "a negative lifetime is fully expired at age {age}, got {t}"
            );
        }

        // The numerator is the same trap from the other side.
        let mut poisoned_age = ParticleSystem::new(config());
        push_particle(&mut poisoned_age, Vec3::ZERO, 1.0, f32::NAN);
        assert!(
            poisoned_age.particles[0].t().is_finite(),
            "t() must stay finite for a NaN age, got {}",
            poisoned_age.particles[0].t()
        );

        // Through the whole quad: a hostile lifetime must not reach `size` or
        // `color` as a non-finite value.
        for (lifetime, _expected, label) in hostile {
            let mut system = ParticleSystem::new(config());
            push_particle(&mut system, Vec3::ZERO, lifetime, 0.25);
            for vertex in system.build_vertices() {
                assert!(
                    vertex.size.is_finite() && vertex.color.w.is_finite(),
                    "a {label} lifetime reached the vertex buffer: {vertex:?}"
                );
            }
        }

        // The one hostile lifetime that is still drawable: "never expires" must
        // produce a finite quad (a NaN alpha here would be invisible to a
        // finiteness check that only looked at positions).
        let mut immortal = ParticleSystem::new(config());
        push_particle(&mut immortal, Vec3::ZERO, f32::INFINITY, 5.0);
        let vertices = immortal.build_vertices();
        assert_eq!(vertices.len(), 1, "an infinite lifetime is still drawable");
        assert!(
            vertices
                .iter()
                .all(|v| v.size.is_finite() && v.color.w.is_finite()),
            "an infinite lifetime must still draw a finite quad: {vertices:?}"
        );

        // The config route never stores a hostile lifetime in the first place:
        // these particles are dead on arrival, not NaN.
        for (lifetime, _expected, label) in hostile {
            let mut emitter = ParticleSystem::new(ParticleEmitterConfig {
                max_particles: 8,
                spawn_rate: 0.0,
                lifetime: (lifetime, lifetime),
                ..config()
            });
            emitter.emit(Vec3::ZERO, 4);
            for vertex in emitter.build_vertices() {
                assert!(
                    vertex.size.is_finite() && vertex.color.w.is_finite(),
                    "a {label} config lifetime reached the vertex buffer: {vertex:?}"
                );
            }
        }

        // Controls: the guard is not a blanket `1.0`. A healthy particle still
        // interpolates, and an infinite lifetime still reads as fresh.
        let mut controls = ParticleSystem::new(config());
        push_particle(&mut controls, Vec3::ZERO, 1.0, 0.25);
        push_particle(&mut controls, Vec3::ZERO, 1.0, 2.0);
        push_particle(&mut controls, Vec3::ZERO, f32::INFINITY, 1.0e30);
        assert_eq!(controls.particles[0].t(), 0.25);
        assert_eq!(controls.particles[1].t(), 1.0);
        assert_eq!(controls.particles[2].t(), 0.0);
    }
}
