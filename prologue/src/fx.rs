//! Visual effects: blizzard snow, muzzle smoke, explosions, blood and debris.
//!
//! Everything is CPU-simulated and rebuilt into the dynamic mesh each frame —
//! the mission's particle counts are small enough that a buffer upload would
//! cost more than the simulation.

use ow_math::{Vec3, Vec4};

use crate::geom::MeshBuf;
use crate::weapons::Rng;

// ---------------------------------------------------------------------------
// Snow
// ---------------------------------------------------------------------------

/// Number of flakes simulated. 3000 quads is ~6k triangles, cheap for the
/// emissive pass.
pub const SNOW_COUNT: usize = 3000;
/// The flake field is a box that follows the camera.
pub const SNOW_BOX: f32 = 42.0;
pub const SNOW_HEIGHT: f32 = 24.0;

#[derive(Clone, Copy, Debug)]
struct Flake {
    pos: Vec3,
    fall: f32,
    drift: f32,
    phase: f32,
    size: f32,
    alpha: f32,
}

pub struct Snow {
    flakes: Vec<Flake>,
    /// Pre-packed vertex data for the renderer.
    packed: Vec<[f32; 7]>,
    wind: Vec3,
    intensity: f32,
}

impl Snow {
    pub fn new(seed: u64) -> Self {
        let mut rng = Rng::new(seed);
        let flakes = (0..SNOW_COUNT)
            .map(|_| Flake {
                pos: Vec3::new(
                    rng.range(-SNOW_BOX * 0.5, SNOW_BOX * 0.5),
                    rng.range(0.0, SNOW_HEIGHT),
                    rng.range(-SNOW_BOX * 0.5, SNOW_BOX * 0.5),
                ),
                fall: rng.range(1.1, 3.4),
                drift: rng.range(-0.6, 0.6),
                phase: rng.range(0.0, std::f32::consts::TAU),
                size: rng.range(0.022, 0.062),
                alpha: rng.range(0.45, 0.95),
            })
            .collect();
        Self {
            flakes,
            packed: Vec::with_capacity(SNOW_COUNT),
            wind: Vec3::new(-2.2, 0.0, 1.4),
            intensity: 1.0,
        }
    }

    pub fn set_intensity(&mut self, i: f32) {
        self.intensity = i.clamp(0.0, 1.0);
    }

    pub fn set_wind(&mut self, w: Vec3) {
        self.wind = w;
    }

    /// Advances the field and keeps it centred on `focus`.
    pub fn update(&mut self, dt: f32, focus: Vec3, t: f32) {
        let half = SNOW_BOX * 0.5;
        for f in &mut self.flakes {
            f.phase += dt * 1.7;
            let swirl = Vec3::new(f.phase.sin() * 0.55, 0.0, (f.phase * 0.73).cos() * 0.45);
            f.pos += (self.wind + swirl + Vec3::new(0.0, -f.fall, 0.0)) * dt;

            // Wrap around the focus point.
            let dx = f.pos.x - focus.x;
            if dx > half {
                f.pos.x -= SNOW_BOX;
            } else if dx < -half {
                f.pos.x += SNOW_BOX;
            }
            let dz = f.pos.z - focus.z;
            if dz > half {
                f.pos.z -= SNOW_BOX;
            } else if dz < -half {
                f.pos.z += SNOW_BOX;
            }
            if f.pos.y < focus.y - 2.0 {
                f.pos.y += SNOW_HEIGHT;
                // Re-randomise the horizontal position so the field does not
                // settle into visible columns.
                f.pos.x += ((f.phase * 3.1).sin()) * 3.0;
                f.pos.z += ((f.phase * 2.3).cos()) * 3.0;
            } else if f.pos.y > focus.y + SNOW_HEIGHT - 2.0 {
                f.pos.y -= SNOW_HEIGHT;
            }
        }
        let _ = t;
    }

    /// Packs the live flakes for `Renderer::build_snow`.
    pub fn packed(&mut self) -> &[[f32; 7]] {
        self.packed.clear();
        let visible = (SNOW_COUNT as f32 * self.intensity) as usize;
        for f in self.flakes.iter().take(visible) {
            // Colour is a cool white; the 7th slot is the quad alpha.
            self.packed
                .push([f.pos.x, f.pos.y, f.pos.z, f.size, 0.93, 0.96, 1.0 * f.alpha]);
        }
        &self.packed
    }
}

// ---------------------------------------------------------------------------
// Generic particles
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ParticleKind {
    Smoke,
    Spark,
    Blood,
    Debris,
    Cash,
    Dust,
}

#[derive(Clone, Copy, Debug)]
struct Particle {
    pos: Vec3,
    vel: Vec3,
    life: f32,
    max_life: f32,
    size: f32,
    color: Vec4,
    kind: ParticleKind,
    gravity: f32,
    drag: f32,
    spin: f32,
}

/// Hard cap on live FX particles; `Fx::push` drops anything past it.
const MAX_PARTICLES: usize = 900;

pub struct Fx {
    particles: Vec<Particle>,
    pub snow: Snow,
    /// Camera trauma from explosions.
    pub shake: f32,
    /// White flash alpha.
    pub flash: f32,
    /// Red damage vignette alpha.
    pub damage_flash: f32,
    rng: Rng,
    time: f32,
}

impl Fx {
    pub fn new(seed: u64) -> Self {
        Self {
            particles: Vec::with_capacity(512),
            snow: Snow::new(seed ^ 0x51ED_2701),
            shake: 0.0,
            flash: 0.0,
            damage_flash: 0.0,
            rng: Rng::new(seed),
            time: 0.0,
        }
    }

    pub fn update(&mut self, dt: f32, camera_focus: Vec3) {
        self.time += dt;
        self.snow.update(dt, camera_focus, self.time);

        let mut i = 0;
        while i < self.particles.len() {
            let p = &mut self.particles[i];
            p.life -= dt;
            if p.life <= 0.0 {
                self.particles.swap_remove(i);
                continue;
            }
            p.vel.y -= p.gravity * dt;
            p.vel *= (1.0 - p.drag * dt).max(0.0);
            p.pos += p.vel * dt;
            if (p.kind == ParticleKind::Debris || p.kind == ParticleKind::Cash)
                && p.pos.y < 0.04 {
                    p.pos.y = 0.04;
                    p.vel.y *= -0.32;
                    p.vel.x *= 0.6;
                    p.vel.z *= 0.6;
                }
            i += 1;
        }

        self.shake = (self.shake - dt * 1.9).max(0.0);
        self.flash = (self.flash - dt * 3.2).max(0.0);
        self.damage_flash = (self.damage_flash - dt * 2.4).max(0.0);
    }

    fn push(&mut self, p: Particle) {
        if self.particles.len() < MAX_PARTICLES {
            self.particles.push(p);
        }
    }

    // -- Emitters ----------------------------------------------------------

    pub fn muzzle_smoke(&mut self, origin: Vec3, dir: Vec3) {
        for _ in 0..3 {
            let jitter = Vec3::new(
                self.rng.range(-0.06, 0.06),
                self.rng.range(-0.04, 0.08),
                self.rng.range(-0.06, 0.06),
            );
            let (speed, life, size) = (
                self.rng.range(1.6, 3.4),
                self.rng.range(0.18, 0.38),
                self.rng.range(0.02, 0.05),
            );
            self.push(Particle {
                pos: origin + jitter,
                vel: dir * speed + Vec3::new(0.0, 0.5, 0.0),
                life,
                max_life: 0.38,
                size,
                color: Vec4::new(0.72, 0.72, 0.74, 0.55),
                kind: ParticleKind::Smoke,
                gravity: -0.6,
                drag: 3.2,
                spin: 0.0,
            });
        }
    }

    pub fn impact_sparks(&mut self, point: Vec3, normal: Vec3) {
        for _ in 0..5 {
            let d = (normal
                + Vec3::new(
                    self.rng.range(-0.7, 0.7),
                    self.rng.range(-0.2, 0.9),
                    self.rng.range(-0.7, 0.7),
                ))
            .normalize();
            let (speed, life, size) = (
                self.rng.range(2.0, 6.0),
                self.rng.range(0.12, 0.32),
                self.rng.range(0.012, 0.028),
            );
            self.push(Particle {
                pos: point,
                vel: d * speed,
                life,
                max_life: 0.32,
                size,
                color: Vec4::new(1.0, 0.78, 0.32, 1.0),
                kind: ParticleKind::Spark,
                gravity: 9.0,
                drag: 0.6,
                spin: 0.0,
            });
        }
        // A small dust puff at the wall.
        self.push(Particle {
            pos: point + normal * 0.05,
            vel: normal * 0.8,
            life: 0.30,
            max_life: 0.30,
            size: 0.14,
            color: Vec4::new(0.55, 0.52, 0.48, 0.42),
            kind: ParticleKind::Dust,
            gravity: -0.2,
            drag: 2.0,
            spin: 0.0,
        });
    }

    pub fn blood(&mut self, point: Vec3, dir: Vec3) {
        for _ in 0..6 {
            let d = (dir * 0.4
                + Vec3::new(
                    self.rng.range(-0.5, 0.5),
                    self.rng.range(-0.2, 0.8),
                    self.rng.range(-0.5, 0.5),
                ))
            .normalize();
            let (speed, life, size) = (
                self.rng.range(1.0, 3.0),
                self.rng.range(0.18, 0.42),
                self.rng.range(0.02, 0.05),
            );
            self.push(Particle {
                pos: point,
                vel: d * speed,
                life,
                max_life: 0.42,
                size,
                color: Vec4::new(0.48, 0.05, 0.06, 0.9),
                kind: ParticleKind::Blood,
                gravity: 7.0,
                drag: 0.8,
                spin: 0.0,
            });
        }
    }

    pub fn explosion(&mut self, center: Vec3) {
        self.shake = (self.shake + 0.95).min(1.0);
        self.flash = (self.flash + 0.85).min(1.0);

        // Fireball
        for _ in 0..26 {
            let d = Vec3::new(
                self.rng.range(-1.0, 1.0),
                self.rng.range(-0.2, 1.0),
                self.rng.range(-1.0, 1.0),
            )
            .normalize();
            let hot = self.rng.range(0.0, 1.0);
            let (dist, speed, life, size) = (
                self.rng.range(0.0, 0.7),
                self.rng.range(2.5, 9.5),
                self.rng.range(0.30, 0.85),
                self.rng.range(0.18, 0.55),
            );
            self.push(Particle {
                pos: center + d * dist,
                vel: d * speed,
                life,
                max_life: 0.85,
                size,
                color: Vec4::new(1.0, 0.42 + hot * 0.45, 0.10 + hot * 0.28, 0.95),
                kind: ParticleKind::Spark,
                gravity: -1.4,
                drag: 2.4,
                spin: 0.0,
            });
        }
        // Smoke column
        for _ in 0..22 {
            let d = Vec3::new(
                self.rng.range(-0.7, 0.7),
                self.rng.range(0.1, 1.0),
                self.rng.range(-0.7, 0.7),
            )
            .normalize();
            let (dist, speed, life, size) = (
                self.rng.range(0.2, 1.6),
                self.rng.range(0.8, 3.2),
                self.rng.range(0.9, 2.1),
                self.rng.range(0.4, 0.95),
            );
            self.push(Particle {
                pos: center + d * dist,
                vel: d * speed,
                life,
                max_life: 2.1,
                size,
                color: Vec4::new(0.22, 0.21, 0.21, 0.55),
                kind: ParticleKind::Smoke,
                gravity: -1.6,
                drag: 1.1,
                spin: 0.0,
            });
        }
        // Metal debris
        for _ in 0..16 {
            let d = Vec3::new(
                self.rng.range(-1.0, 1.0),
                self.rng.range(0.1, 1.0),
                self.rng.range(-1.0, 1.0),
            )
            .normalize();
            let (speed, life, size, spin) = (
                self.rng.range(4.0, 12.0),
                self.rng.range(0.8, 1.8),
                self.rng.range(0.04, 0.12),
                self.rng.range(4.0, 14.0),
            );
            self.push(Particle {
                pos: center,
                vel: d * speed,
                life,
                max_life: 1.8,
                size,
                color: Vec4::new(0.24, 0.24, 0.26, 1.0),
                kind: ParticleKind::Debris,
                gravity: 15.0,
                drag: 0.3,
                spin,
            });
        }
    }

    pub fn cash_burst(&mut self, center: Vec3) {
        for _ in 0..18 {
            let d = Vec3::new(
                self.rng.range(-1.0, 1.0),
                self.rng.range(0.3, 1.0),
                self.rng.range(-1.0, 1.0),
            )
            .normalize();
            let (speed, life, size) = (
                self.rng.range(1.2, 4.0),
                self.rng.range(0.5, 1.1),
                self.rng.range(0.03, 0.06),
            );
            self.push(Particle {
                pos: center + Vec3::new(0.0, 0.4, 0.0),
                vel: d * speed,
                life,
                max_life: 1.1,
                size,
                color: Vec4::new(0.36, 0.62, 0.34, 1.0),
                kind: ParticleKind::Cash,
                gravity: 6.0,
                drag: 0.9,
                spin: 6.0,
            });
        }
    }

    pub fn damage_taken(&mut self) {
        self.damage_flash = (self.damage_flash + 0.55).min(1.0);
    }

    // -- Rendering ---------------------------------------------------------

    /// Builds camera-facing quads for every particle into `out`.
    ///
    /// Quads are emitted back-to-front by view depth (stable: equal depths keep
    /// pool order), so alpha blending composites in the correct order. This is
    /// the ordering `ow_render::particles::build_instances` provides for the
    /// shared particle system; the shared *types* themselves do not fit here:
    ///
    /// * `ow_render::particles::ParticleSystem` applies one
    ///   `ParticleEmitterConfig` to a whole pool, while each FX particle carries
    ///   its own gravity, drag, colour, size curve and [`ParticleKind`] (smoke
    ///   grows as it ages, debris/cash bounce off the floor, ...).
    /// * Shared particles count `age` up to a fixed `lifetime`; FX counts
    ///   `life` down against a per-particle `max_life` that also drives the
    ///   fade and the smoke growth curve.
    /// * `ParticleInstance::expand` expands a billboard in the XY plane, but FX
    ///   quads must be oriented with the camera's `cam_right`/`cam_up` basis in
    ///   world space.
    /// * `build_instances`/`batch_instances` only read `ParticleSystem`'s own
    ///   pool, so FX particles cannot be fed through them, and the FX pass is a
    ///   single draw call with one blend state, so material grouping has
    ///   nothing to group.
    pub fn build(&self, out: &mut MeshBuf, cam_right: Vec3, cam_up: Vec3) {
        // For the basis produced by `camera_basis`, `cam_up × cam_right` points
        // away from the camera. View depth is `(pos - camera) · forward`; the
        // camera position is a constant offset that cannot change the order, so
        // the plain dot product is enough.
        let forward = cam_up.cross(cam_right);

        // Fixed-size scratch: `push` enforces the cap, so no allocation is
        // needed here and no heap work is added to the per-frame path.
        let mut order = [(0.0f32, 0u32); MAX_PARTICLES];
        let n = self.particles.len();
        debug_assert!(n <= MAX_PARTICLES, "push enforces the particle cap");
        for (i, p) in self.particles.iter().enumerate() {
            order[i] = (p.pos.dot(&forward), i as u32);
        }
        // Farthest first. `sort_by` is stable, so equal depths keep pool order
        // and the output is deterministic.
        order[..n].sort_by(|a, b| b.0.total_cmp(&a.0));

        for &(_, i) in &order[..n] {
            push_quad(out, &self.particles[i as usize], cam_right, cam_up);
        }
    }

    pub fn particle_count(&self) -> usize {
        self.particles.len()
    }
}

/// Appends one camera-facing quad for `p`, keeping the original appearance
/// math (kind-dependent growth, life-based alpha fade).
fn push_quad(out: &mut MeshBuf, p: &Particle, cam_right: Vec3, cam_up: Vec3) {
    let t = (p.life / p.max_life).clamp(0.0, 1.0);
    let scale = match p.kind {
        ParticleKind::Smoke | ParticleKind::Dust => p.size * (1.0 + (1.0 - t) * 1.8),
        _ => p.size,
    };
    let mut color = p.color;
    color.w *= t.min(1.0);

    let h = cam_right * scale;
    let v = cam_up * scale;
    let c = p.pos;

    let base = out.verts.len() as u32;
    out.verts.push(
        ow_render::mesh::Vertex::new(c - h - v)
            .with_normal(cam_up)
            .with_color(color),
    );
    out.verts.push(
        ow_render::mesh::Vertex::new(c + h - v)
            .with_normal(cam_up)
            .with_color(color),
    );
    out.verts.push(
        ow_render::mesh::Vertex::new(c + h + v)
            .with_normal(cam_up)
            .with_color(color),
    );
    out.verts.push(
        ow_render::mesh::Vertex::new(c - h + v)
            .with_normal(cam_up)
            .with_color(color),
    );
    out.indices
        .extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
}

impl Default for Fx {
    fn default() -> Self {
        Self::new(0xFE12_6E00_u64.wrapping_mul(2654435761))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn particle(pos: Vec3, life: f32, color: Vec4) -> Particle {
        Particle {
            pos,
            vel: Vec3::ZERO,
            life,
            max_life: 1.0,
            size: 0.1,
            color,
            kind: ParticleKind::Spark,
            gravity: 0.0,
            drag: 0.0,
            spin: 0.0,
        }
    }

    /// Builds the way `Fx::build` did before ordering: plain pool order.
    fn pool_order_build(fx: &Fx, cam_right: Vec3, cam_up: Vec3) -> MeshBuf {
        let mut out = MeshBuf::new();
        for p in &fx.particles {
            push_quad(&mut out, p, cam_right, cam_up);
        }
        out
    }

    /// Asserts both buffers contain the same quads, ignoring their order.
    fn assert_same_quads(actual: &MeshBuf, expected: &MeshBuf) {
        assert_eq!(actual.verts.len(), expected.verts.len());
        assert_eq!(actual.indices.len(), expected.indices.len());
        let mut remaining: Vec<&[ow_render::mesh::Vertex]> =
            actual.verts.chunks_exact(4).collect();
        for quad in expected.verts.chunks_exact(4) {
            let index = remaining
                .iter()
                .position(|candidate| *candidate == quad)
                .expect("quad from the reference build is missing");
            remaining.remove(index);
        }
        assert!(remaining.is_empty());
    }

    #[test]
    fn build_orders_quads_back_to_front() {
        let mut fx = Fx::new(1);
        // right = X, up = Y gives forward = up × right = -Z, so the smallest z
        // is the farthest particle.
        fx.push(particle(Vec3::new(0.0, 0.0, 0.0), 1.0, Vec4::ONE)); // near
        fx.push(particle(Vec3::new(0.0, 0.0, -10.0), 1.0, Vec4::ONE)); // far
        fx.push(particle(Vec3::new(0.0, 0.0, -5.0), 1.0, Vec4::ONE)); // middle

        let mut out = MeshBuf::new();
        fx.build(&mut out, Vec3::RIGHT, Vec3::UP);
        let zs: Vec<f32> = out
            .verts
            .chunks_exact(4)
            .map(|quad| quad[0].position.z)
            .collect();
        assert_eq!(zs, vec![-10.0, -5.0, 0.0]);
    }

    #[test]
    fn equal_depth_quads_keep_pool_order() {
        let mut fx = Fx::new(2);
        let red = Vec4::new(1.0, 0.0, 0.0, 1.0);
        let green = Vec4::new(0.0, 1.0, 0.0, 1.0);
        fx.push(particle(Vec3::ZERO, 1.0, red));
        fx.push(particle(Vec3::ZERO, 1.0, green));

        let mut first = MeshBuf::new();
        fx.build(&mut first, Vec3::RIGHT, Vec3::UP);
        let mut second = MeshBuf::new();
        fx.build(&mut second, Vec3::RIGHT, Vec3::UP);

        assert_eq!(first.verts, second.verts, "repeated builds must match");
        assert_eq!(first.indices, second.indices);
        // Stable sort: equal depth keeps the order the particles were pushed.
        assert_eq!(first.verts[0].color, red);
        assert_eq!(first.verts[4].color, green);
    }

    #[test]
    fn same_seed_builds_identical_buffers() {
        fn run(seed: u64) -> (MeshBuf, usize) {
            let mut fx = Fx::new(seed);
            fx.muzzle_smoke(Vec3::new(0.0, 1.0, 2.0), Vec3::new(0.0, 0.0, 1.0));
            fx.impact_sparks(Vec3::new(1.0, 0.0, 0.0), Vec3::new(-1.0, 0.2, 0.0));
            fx.blood(Vec3::new(0.5, 1.0, 0.0), Vec3::new(1.0, 0.0, 0.0));
            fx.explosion(Vec3::new(3.0, 0.5, -2.0));
            fx.cash_burst(Vec3::new(-1.0, 0.0, 1.0));
            for _ in 0..5 {
                fx.update(1.0 / 60.0, Vec3::new(1.0, 2.0, 3.0));
            }
            let mut out = MeshBuf::new();
            fx.build(&mut out, Vec3::RIGHT, Vec3::UP);
            (out, fx.particle_count())
        }

        // `weapons::Rng` clamps seeds below 0x9E37_79B9_7F4A_7C15, so use
        // full-range seeds when expecting different streams.
        let (a, count_a) = run(0xDEAD_BEEF_0000_0001);
        let (b, count_b) = run(0xDEAD_BEEF_0000_0001);
        assert_eq!(count_a, count_b);
        assert!(count_a > 0);
        assert_eq!(a.verts, b.verts);
        assert_eq!(a.indices, b.indices);

        let (c, _) = run(0xA5A5_5A5A_0000_0002);
        assert_ne!(a.verts, c.verts, "a different seed should change the field");
    }

    #[test]
    fn expiry_culls_exactly_like_the_pool_order_path() {
        let mut fx = Fx::new(5);
        fx.push(particle(Vec3::ZERO, 0.05, Vec4::ONE));
        fx.push(particle(Vec3::new(1.0, 0.0, 0.0), 1.0, Vec4::ONE));

        let check = |fx: &Fx, expected_particles: usize| {
            let mut sorted = MeshBuf::new();
            fx.build(&mut sorted, Vec3::RIGHT, Vec3::UP);
            let reference = pool_order_build(fx, Vec3::RIGHT, Vec3::UP);
            assert_eq!(fx.particle_count(), expected_particles);
            assert_eq!(sorted.verts.len(), expected_particles * 4);
            assert_same_quads(&sorted, &reference);
        };

        check(&fx, 2);
        fx.update(0.1, Vec3::ZERO);
        check(&fx, 1);
        fx.update(1.0, Vec3::ZERO);
        check(&fx, 0);
    }

    #[test]
    fn ordering_only_permutes_the_quads() {
        let mut fx = Fx::new(9);
        fx.explosion(Vec3::new(1.0, 0.5, -2.0));
        fx.cash_burst(Vec3::new(0.0, 0.0, 1.0));
        fx.muzzle_smoke(Vec3::new(0.0, 1.5, 0.0), Vec3::new(0.0, 0.0, 1.0));
        fx.update(0.3, Vec3::ZERO);

        let mut sorted = MeshBuf::new();
        fx.build(&mut sorted, Vec3::RIGHT, Vec3::UP);
        let reference = pool_order_build(&fx, Vec3::RIGHT, Vec3::UP);

        assert_same_quads(&sorted, &reference);
        assert_ne!(
            sorted.verts, reference.verts,
            "the sorted build should actually reorder this scene"
        );
    }
}
