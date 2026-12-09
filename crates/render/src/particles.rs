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
#[derive(Clone, Copy, Debug)]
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

    /// Expands the instance into its four quad corners.
    pub fn expand(&self) -> [ParticleQuadVertex; 4] {
        std::array::from_fn(|corner| {
            let offset = Self::QUAD_OFFSETS[corner];
            let uv = Self::QUAD_UVS[corner];
            ParticleQuadVertex {
                position: self.position + Vec3::new(offset.x * self.size, offset.y * self.size, 0.0),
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

    pub fn alive_count(&self) -> usize {
        self.particles.len()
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
    pub fn update(&mut self, dt: f32, emitter_position: Vec3) {
        if dt <= 0.0 {
            return;
        }
        if self.config.spawn_rate > 0.0 {
            self.spawn_accumulator += self.config.spawn_rate * dt;
            let count = self.spawn_accumulator.floor() as u32;
            self.spawn_accumulator -= count as f32;
            if count > 0 {
                self.emit(emitter_position, count);
            }
        }
        self.advance(dt);
    }

    /// Integrates existing particles without emitting new ones.
    pub fn advance(&mut self, dt: f32) {
        if dt <= 0.0 {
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

    /// Snapshot for a renderer, one vertex per live particle.
    pub fn build_vertices(&self) -> Vec<ParticleVertex> {
        self.particles
            .iter()
            .map(|p| ParticleVertex {
                position: p.position,
                color: p.color,
                size: p.size,
            })
            .collect()
    }

    /// Live particles in pool order; expired entries are skipped.
    pub fn live_particles(&self) -> impl Iterator<Item = &Particle> {
        self.particles.iter().filter(|p| p.is_alive())
    }

    /// Deterministic per-instance data for the live particles.
    ///
    /// Expired particles are culled, then the list is stable-sorted by
    /// `material` and back-to-front camera depth (squared distance), so equal
    /// keys keep their pool order.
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
    /// in pool order.
    pub fn build_quad_vertices(&self) -> Vec<ParticleQuadVertex> {
        self.live_particles()
            .flat_map(|p| instance_from_particle(p).expand())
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
        let corners = instance.expand();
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
    fn instanced_output_matches_non_instanced_vertices() {
        let mut system = ParticleSystem::with_seed(config(), 11);
        system.set_direction(Vec3::new(0.3, 1.0, -0.2));
        system.emit(Vec3::ZERO, 16);
        system.advance(0.2);

        let mut reference = system.build_quad_vertices();
        assert_eq!(reference.len(), system.alive_count() * 4);
        for instance in system.build_instances(7, Vec3::new(0.0, 0.0, 5.0)) {
            for corner in instance.expand() {
                let index = reference
                    .iter()
                    .position(|vertex| *vertex == corner)
                    .expect("instanced corner missing from the non-instanced output");
                reference.remove(index);
            }
        }
        assert!(
            reference.is_empty(),
            "{} non-instanced corners left over",
            reference.len()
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
        assert_eq!(system.live_particles().count(), 1);
        assert_eq!(system.build_instances(0, Vec3::ZERO).len(), 1);
        assert_eq!(system.build_quad_vertices().len(), 4);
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
