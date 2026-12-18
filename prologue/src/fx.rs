//! Visual effects: blizzard snow, muzzle smoke, explosions, blood and debris.
//!
//! Everything is CPU-simulated and rebuilt into the dynamic mesh each frame —
//! the mission's particle counts are small enough that a buffer upload would
//! cost more than the simulation.

use ow_math::{Vec3, Vec4};

use crate::geom::MeshBuf;
use crate::mission::MissionEvent;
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
/// Largest simulation step for the flake field.
///
/// Unlike the FX pools (which must age entries out after a long frame), snow
/// has no clock to fast-forward: a flake is a position, not a countdown. A huge
/// finite delta multiplied the flake velocity past `f32::MAX` into an infinity
/// that the wrap comparisons cannot recover from, and it overflowed `phase` to
/// infinity, whose `sin` is NaN. Capping the step keeps every integration
/// finite and bounded by the box.
const MAX_SNOW_STEP: f32 = 0.25;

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
    /// Last finite wrap centre, so a poisoned focus cannot stop the field from
    /// being re-centred (a non-finite focus makes every wrap comparison false).
    focus: Vec3,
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
            focus: Vec3::ZERO,
        }
    }

    /// Sets the density multiplier that decides how many flakes are packed.
    ///
    /// `f32::clamp` propagates NaN, so a hostile intensity would otherwise be
    /// stored poisoned and `packed`'s `SNOW_COUNT as f32 * intensity as usize`
    /// would truncate it to zero visible flakes — a silent white-out of the
    /// whole field. The infinities saturate (`+∞` is "as much snow as
    /// possible"); NaN, the case `clamp` cannot handle, falls back to no snow.
    pub fn set_intensity(&mut self, i: f32) {
        self.intensity = if i.is_finite() {
            i.clamp(0.0, 1.0)
        } else if i > 0.0 {
            1.0
        } else {
            0.0
        };
    }

    pub fn set_wind(&mut self, w: Vec3) {
        // A non-finite wind would turn every flake position into NaN within a
        // frame; fall back to calm air instead. Finite but absurd winds are
        // clamped to one box width per second: anything faster is integrated
        // past `f32`'s range within a handful of frames, and the wrap logic
        // cannot recover a position from infinity.
        self.wind = if finite_vec(w) {
            Vec3::new(
                w.x.clamp(-SNOW_BOX, SNOW_BOX),
                w.y.clamp(-SNOW_BOX, SNOW_BOX),
                w.z.clamp(-SNOW_BOX, SNOW_BOX),
            )
        } else {
            Vec3::ZERO
        };
    }

    /// Advances the field and keeps it centred on `focus`.
    ///
    /// A non-finite focus keeps the last finite one: every wrap comparison
    /// against NaN is false, so the field would silently stop re-centring and
    /// drift out of view for good instead of following the camera.
    pub fn update(&mut self, dt: f32, focus: Vec3, t: f32) {
        let dt = sanitize_dt(dt).min(MAX_SNOW_STEP);
        if finite_vec(focus) {
            self.focus = focus;
        }
        let focus = self.focus;
        let half = SNOW_BOX * 0.5;
        for f in &mut self.flakes {
            // Phase is an angle: keep it in one turn instead of letting it grow
            // until it overflows to infinity (`sin(∞)` is NaN, which poisons
            // the position permanently).
            f.phase = (f.phase + dt * 1.7).rem_euclid(std::f32::consts::TAU);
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

/// Clamps a frame delta into a usable step.
///
/// A non-finite delta (a paused clock, a division by zero upstream) or a
/// negative one becomes zero: feeding it to the pools would write NaN
/// lifetimes that never satisfy the expiry test and NaN positions that stay
/// poisoned forever. Large finite deltas are kept as-is so one long frame
/// still ages everything out.
fn sanitize_dt(dt: f32) -> f32 {
    if dt.is_finite() {
        dt.max(0.0)
    } else {
        0.0
    }
}

/// True when every component of `v` is finite.
fn finite_vec(v: Vec3) -> bool {
    v.x.is_finite() && v.y.is_finite() && v.z.is_finite()
}

/// Returns a usable billboard basis, falling back to the world XY plane.
///
/// The basis comes from the gameplay camera, so it can arrive poisoned (a NaN
/// pose) or degenerate (a camera looking straight along its own up axis). Both
/// cases would put NaN into every quad corner, and NaN vertices poison the
/// whole batch instead of dropping one billboard. The contract matches
/// `ow_render::particles`' private `billboard_basis`, which backs
/// `ParticleInstance::expand`: a zero-length, parallel or non-finite basis
/// falls back to `right = +X`, `up = +Y`.
///
/// Unlike that helper this does *not* re-orthonormalise a usable basis: the
/// camera basis is already orthonormal, and leaving it untouched keeps the
/// prologue's quad output bit-identical for any sane camera.
pub(crate) fn quad_basis(cam_right: Vec3, cam_up: Vec3) -> (Vec3, Vec3) {
    const MIN_LENGTH_SQUARED: f32 = 1.0e-8;
    // `length_squared` overflows to infinity for very large vectors, so a
    // merely "finite" basis can still produce an infinite cross product and an
    // infinite normal. Requiring finite squared lengths keeps every later
    // multiply inside the f32 range.
    let (right_sq, up_sq) = (cam_right.length_squared(), cam_up.length_squared());
    let cross_sq = cam_right.cross(cam_up).length_squared();
    let usable = finite_vec(cam_right)
        && finite_vec(cam_up)
        && right_sq.is_finite()
        && up_sq.is_finite()
        && cross_sq.is_finite()
        && right_sq > MIN_LENGTH_SQUARED
        && up_sq > MIN_LENGTH_SQUARED
        && cross_sq > MIN_LENGTH_SQUARED;
    if usable {
        (cam_right, cam_up)
    } else {
        (Vec3::RIGHT, Vec3::UP)
    }
}

/// True when `p` can be simulated and drawn without carrying NaN/inf into the
/// pool (a non-finite lifetime never expires, a non-finite position never
/// recovers).
fn particle_is_finite(p: &Particle) -> bool {
    finite_vec(p.pos)
        && finite_vec(p.vel)
        && p.life.is_finite()
        && p.max_life.is_finite()
        && p.size.is_finite()
        && p.gravity.is_finite()
        && p.drag.is_finite()
        && p.spin.is_finite()
        && p.color.x.is_finite()
        && p.color.y.is_finite()
        && p.color.z.is_finite()
        && p.color.w.is_finite()
}

// ---------------------------------------------------------------------------
// Decals, muzzle flashes and typed events
// ---------------------------------------------------------------------------

/// Hard cap on live bullet-hole decals; the oldest is evicted past it.
pub const MAX_DECALS: usize = 64;
/// Lifetime of a bullet-hole decal, in seconds.
pub const DECAL_LIFE: f32 = 14.0;
/// How far a decal floats above its surface to avoid z-fighting.
const DECAL_OFFSET: f32 = 0.008;
/// Hard cap on live muzzle flashes (overlapping muzzles are cheap).
pub const MAX_FLASHES: usize = 8;
/// Muzzle flash lifetime, in seconds. Fixed, so it is fully deterministic.
pub const MUZZLE_FLASH_LIFE: f32 = 0.045;

/// A bullet hole: an oriented quad on a surface that fades with `life`.
#[derive(Clone, Copy, Debug)]
struct Decal {
    pos: Vec3,
    normal: Vec3,
    /// In-plane U axis; the V axis is `normal × tangent`.
    tangent: Vec3,
    size: f32,
    life: f32,
    max_life: f32,
    color: Vec4,
}

/// A camera-facing muzzle flash quad.
#[derive(Clone, Copy, Debug)]
struct Flash {
    pos: Vec3,
    life: f32,
    max_life: f32,
    size: f32,
    color: Vec4,
}

/// Typed FX triggers consumed by [`Fx::spawn`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum FxEvent {
    /// Bright camera-facing quad at the muzzle.
    MuzzleFlash { point: Vec3 },
    /// Bullet hole on a surface plus a spark burst.
    Impact { point: Vec3, normal: Vec3 },
    /// Blood puff at the hit point.
    Blood { point: Vec3 },
    /// Fireball, smoke, debris, screen shake and flash.
    Explosion { point: Vec3 },
}

impl FxEvent {
    /// Maps one mission event onto the FX event it drives, if any.
    ///
    /// The match is exhaustive on purpose: adding a `MissionEvent` variant
    /// forces a decision here instead of silently falling through a wildcard.
    pub fn from_mission(event: MissionEvent) -> Option<Self> {
        match event {
            MissionEvent::MuzzleFlash(point, _dir) => Some(Self::MuzzleFlash { point }),
            MissionEvent::Impact(point, normal) => Some(Self::Impact { point, normal }),
            MissionEvent::Blood(point, _dir) => Some(Self::Blood { point }),
            MissionEvent::Explosion(point) => Some(Self::Explosion { point }),
            MissionEvent::Sound(_)
            | MissionEvent::Loop(_)
            | MissionEvent::StopLoop(_)
            | MissionEvent::CashBurst(_)
            | MissionEvent::Shake(_)
            | MissionEvent::Flash(_)
            | MissionEvent::LevelDirty => None,
        }
    }
}

pub struct Fx {
    particles: Vec<Particle>,
    /// Bullet-hole decals, oldest first.
    decals: Vec<Decal>,
    /// Muzzle flashes, oldest first.
    flashes: Vec<Flash>,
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
            particles: Vec::with_capacity(MAX_PARTICLES),
            decals: Vec::with_capacity(MAX_DECALS),
            flashes: Vec::with_capacity(MAX_FLASHES),
            snow: Snow::new(seed ^ 0x51ED_2701),
            shake: 0.0,
            flash: 0.0,
            damage_flash: 0.0,
            rng: Rng::new(seed),
            time: 0.0,
        }
    }

    pub fn update(&mut self, dt: f32, camera_focus: Vec3) {
        let dt = sanitize_dt(dt);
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

        for d in &mut self.decals {
            d.life -= dt;
        }
        self.decals.retain(|d| d.life > 0.0);
        for f in &mut self.flashes {
            f.life -= dt;
        }
        self.flashes.retain(|f| f.life > 0.0);

        self.shake = (self.shake - dt * 1.9).max(0.0);
        self.flash = (self.flash - dt * 3.2).max(0.0);
        self.damage_flash = (self.damage_flash - dt * 2.4).max(0.0);
    }

    fn push(&mut self, p: Particle) {
        push_particle(&mut self.particles, p);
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
        emit_impact(&mut self.particles, &mut self.rng, point, normal);
    }

    pub fn blood(&mut self, point: Vec3, dir: Vec3) {
        emit_blood(&mut self.particles, &mut self.rng, point, dir);
    }

    pub fn explosion(&mut self, center: Vec3) {
        if !finite_vec(center) {
            return;
        }
        self.shake = (self.shake + 0.95).min(1.0);
        self.flash = (self.flash + 0.85).min(1.0);
        emit_explosion(&mut self.particles, &mut self.rng, center);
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

    // -- Typed spawns ------------------------------------------------------

    /// Spawns the effect for `event`.
    ///
    /// All randomness comes from `seed`, so the same event and seed produce
    /// the same burst regardless of prior FX state or the `Fx` constructor
    /// seed.
    pub fn spawn(&mut self, event: FxEvent, seed: u64) {
        // Reject non-finite event inputs up front: they would otherwise seed
        // the pool with NaN particles/decals and (for an explosion) shake the
        // camera for an effect that cannot be drawn.
        let (point, normal) = match event {
            FxEvent::MuzzleFlash { point }
            | FxEvent::Blood { point }
            | FxEvent::Explosion { point } => (point, None),
            FxEvent::Impact { point, normal } => (point, Some(normal)),
        };
        if !finite_vec(point) || normal.is_some_and(|n| !finite_vec(n)) {
            return;
        }

        let mut rng = Rng::new(seed);
        match event {
            FxEvent::MuzzleFlash { point } => self.muzzle_flash(point),
            FxEvent::Impact { point, normal } => {
                self.add_decal(point, normal, seed);
                emit_impact(&mut self.particles, &mut rng, point, normal);
            }
            FxEvent::Blood { point } => {
                emit_blood(&mut self.particles, &mut rng, point, Vec3::ZERO);
            }
            FxEvent::Explosion { point } => {
                self.shake = (self.shake + 0.95).min(1.0);
                self.flash = (self.flash + 0.85).min(1.0);
                emit_explosion(&mut self.particles, &mut rng, point);
            }
        }
    }

    /// Adds a bullet-hole decal on the surface at `point` with `normal`.
    ///
    /// Past [`MAX_DECALS`] the oldest decal is evicted first, so recent hits
    /// always stay visible.
    fn add_decal(&mut self, point: Vec3, normal: Vec3, seed: u64) {
        if !finite_vec(point) || !finite_vec(normal) {
            return;
        }
        let (n, mut tangent, bitangent) = decal_basis(normal);
        let mut rng = Rng::new(seed);
        // Deterministic roll around the normal so repeated hits do not look
        // stamped from one stencil.
        let roll = rng.range(0.0, std::f32::consts::TAU);
        let (s, c) = roll.sin_cos();
        tangent = (tangent * c + bitangent * s).normalize();
        let size = rng.range(0.035, 0.06);

        if self.decals.len() >= MAX_DECALS {
            self.decals.remove(0);
        }
        self.decals.push(Decal {
            pos: point,
            normal: n,
            tangent,
            size,
            life: DECAL_LIFE,
            max_life: DECAL_LIFE,
            color: Vec4::new(0.05, 0.045, 0.04, 0.85),
        });
    }

    /// Spawns a bright camera-facing quad at the muzzle.
    fn muzzle_flash(&mut self, point: Vec3) {
        if !finite_vec(point) {
            return;
        }
        if self.flashes.len() >= MAX_FLASHES {
            self.flashes.remove(0);
        }
        self.flashes.push(Flash {
            pos: point,
            life: MUZZLE_FLASH_LIFE,
            max_life: MUZZLE_FLASH_LIFE,
            size: 0.085,
            color: Vec4::new(1.0, 0.93, 0.62, 0.95),
        });
    }

    pub fn decal_count(&self) -> usize {
        self.decals.len()
    }

    pub fn flash_count(&self) -> usize {
        self.flashes.len()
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
    /// * `ParticleInstance::expand` takes the camera basis and orthonormalises
    ///   it (falling back to the world XY plane when the basis is degenerate),
    ///   then expands one `ParticleInstance` attribute set — position, UV rect,
    ///   colour, size — into `ParticleQuadVertex` corners. FX quads have no UV
    ///   rect, need a per-kind growth curve and life-driven alpha, and are
    ///   pushed as `ow_render::mesh::Vertex` with the camera `up` axis as the
    ///   normal, so they cannot be expressed as shared instances.
    /// * `build_instances`/`batch_instances` only read `ParticleSystem`'s own
    ///   pool, so FX particles cannot be fed through them, and the FX pass is a
    ///   single draw call with one blend state, so material grouping has
    ///   nothing to group.
    pub fn build(&self, out: &mut MeshBuf, cam_right: Vec3, cam_up: Vec3) {
        // The basis is gameplay camera state: sanitise it once here so a
        // poisoned or degenerate camera cannot write NaN corners.
        let (cam_right, cam_up) = quad_basis(cam_right, cam_up);

        // Surface decals first: they are the backdrop everything else blends
        // over, and they are already in oldest-to-newest order.
        for d in &self.decals {
            push_decal_quad(out, d);
        }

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
        // Farthest first. The index tie-break reproduces the pool order a
        // stable sort would keep for equal depths, but the unstable sort does
        // not allocate its own scratch buffer on the per-frame path.
        order[..n].sort_unstable_by(|a, b| b.0.total_cmp(&a.0).then_with(|| a.1.cmp(&b.1)));

        for &(_, i) in &order[..n] {
            push_quad(out, &self.particles[i as usize], cam_right, cam_up);
        }

        // Muzzle flashes last: bright overlays on top of everything.
        for f in &self.flashes {
            push_flash_quad(out, f, cam_right, cam_up);
        }
    }

    pub fn particle_count(&self) -> usize {
        self.particles.len()
    }
}

/// Pushes `p` unless the particle pool is at its hard cap or `p` is unusable.
///
/// An expired entry is never allowed into the pool: [`Fx::build`] draws
/// whatever the pool holds, so a zero/negative lifetime would become a
/// zero-alpha quad that is still submitted, and a non-finite one would never
/// satisfy the expiry test.
fn push_particle(particles: &mut Vec<Particle>, p: Particle) {
    if particles.len() < MAX_PARTICLES
        && p.life > 0.0
        && p.max_life > 0.0
        && particle_is_finite(&p)
    {
        particles.push(p);
    }
}

/// Spark burst + dust puff for a surface hit.
fn emit_impact(particles: &mut Vec<Particle>, rng: &mut Rng, point: Vec3, normal: Vec3) {
    for _ in 0..5 {
        let d = (normal
            + Vec3::new(
                rng.range(-0.7, 0.7),
                rng.range(-0.2, 0.9),
                rng.range(-0.7, 0.7),
            ))
        .normalize();
        let (speed, life, size) = (
            rng.range(2.0, 6.0),
            rng.range(0.12, 0.32),
            rng.range(0.012, 0.028),
        );
        push_particle(
            particles,
            Particle {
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
            },
        );
    }
    // A small dust puff at the wall.
    push_particle(
        particles,
        Particle {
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
        },
    );
}

/// Blood puff biased along `dir` (`Vec3::ZERO` for a pure radial burst).
fn emit_blood(particles: &mut Vec<Particle>, rng: &mut Rng, point: Vec3, dir: Vec3) {
    for _ in 0..6 {
        let d = (dir * 0.4
            + Vec3::new(
                rng.range(-0.5, 0.5),
                rng.range(-0.2, 0.8),
                rng.range(-0.5, 0.5),
            ))
        .normalize();
        let (speed, life, size) = (
            rng.range(1.0, 3.0),
            rng.range(0.18, 0.42),
            rng.range(0.02, 0.05),
        );
        push_particle(
            particles,
            Particle {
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
            },
        );
    }
}

/// Fireball, smoke column and metal debris for an explosion.
fn emit_explosion(particles: &mut Vec<Particle>, rng: &mut Rng, center: Vec3) {
    // Fireball
    for _ in 0..26 {
        let d = Vec3::new(
            rng.range(-1.0, 1.0),
            rng.range(-0.2, 1.0),
            rng.range(-1.0, 1.0),
        )
        .normalize();
        let hot = rng.range(0.0, 1.0);
        let (dist, speed, life, size) = (
            rng.range(0.0, 0.7),
            rng.range(2.5, 9.5),
            rng.range(0.30, 0.85),
            rng.range(0.18, 0.55),
        );
        push_particle(
            particles,
            Particle {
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
            },
        );
    }
    // Smoke column
    for _ in 0..22 {
        let d = Vec3::new(
            rng.range(-0.7, 0.7),
            rng.range(0.1, 1.0),
            rng.range(-0.7, 0.7),
        )
        .normalize();
        let (dist, speed, life, size) = (
            rng.range(0.2, 1.6),
            rng.range(0.8, 3.2),
            rng.range(0.9, 2.1),
            rng.range(0.4, 0.95),
        );
        push_particle(
            particles,
            Particle {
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
            },
        );
    }
    // Metal debris
    for _ in 0..16 {
        let d = Vec3::new(
            rng.range(-1.0, 1.0),
            rng.range(0.1, 1.0),
            rng.range(-1.0, 1.0),
        )
        .normalize();
        let (speed, life, size, spin) = (
            rng.range(4.0, 12.0),
            rng.range(0.8, 1.8),
            rng.range(0.04, 0.12),
            rng.range(4.0, 14.0),
        );
        push_particle(
            particles,
            Particle {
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
            },
        );
    }
}

/// Orthonormal surface basis `(normal, tangent, bitangent)` for a hit normal.
///
/// `tangent × bitangent == normal`, so a quad wound
/// `-t - b, +t - b, +t + b, -t + b` faces along the surface normal.
fn decal_basis(normal: Vec3) -> (Vec3, Vec3, Vec3) {
    let n = if normal.length_squared() > 1e-12 {
        normal.normalize()
    } else {
        Vec3::UP
    };
    // Pick a helper axis that is not parallel to the normal.
    let helper = if n.y.abs() < 0.9 { Vec3::UP } else { Vec3::RIGHT };
    let tangent = helper.cross(n).normalize();
    (n, tangent, n.cross(tangent))
}

/// Remaining-life fraction in `0..=1`, for a **countdown** `life`/`max_life`
/// pair (`life -= dt`, so `1.0` is a fresh effect and `0.0` is expired).
///
/// The denominator is sanitised *before* the division: `f32::clamp` does not
/// sanitise NaN — `NaN.clamp(0.0, 1.0)` is `NaN` — so `life / NaN` would pass
/// straight through the clamp into a vertex colour. Three cases, all pinned
/// per geometry path:
///
/// - `max_life` zero, negative or NaN: there is no meaningful fraction, so the
///   effect is treated as expired (`0.0`, full fade-out) rather than drawn at a
///   bogus alpha.
/// - `max_life` infinite: "never expires", i.e. still at full life (`1.0`).
///   (`inf / inf` would otherwise be NaN, which is exactly the trap.)
/// - otherwise the plain quotient, clamped — a non-finite `life` lands on `0.0`
///   or `1.0` through the clamp or the NaN branch, never in between.
fn life_alpha(life: f32, max_life: f32) -> f32 {
    if max_life.is_nan() || max_life <= 0.0 {
        return 0.0;
    }
    if max_life.is_infinite() {
        return 1.0;
    }
    let t = life / max_life;
    if t.is_nan() {
        0.0
    } else {
        t.clamp(0.0, 1.0)
    }
}

/// Clamps a blend factor into `0..=1`, mapping NaN to fully transparent.
///
/// Alpha is a blend factor, so a hostile stored value (negative, infinite or
/// NaN) must never reach the GPU as-is; a NaN alpha in particular would be
/// undefined behaviour for the blend state rather than an invisible quad.
fn clamp_alpha(alpha: f32) -> f32 {
    if alpha.is_nan() {
        0.0
    } else {
        alpha.clamp(0.0, 1.0)
    }
}

/// Appends one oriented, alpha-faded quad for a surface decal.
fn push_decal_quad(out: &mut MeshBuf, d: &Decal) {
    let t = life_alpha(d.life, d.max_life);
    let bitangent = d.normal.cross(d.tangent);
    let h = d.tangent * d.size;
    let v = bitangent * d.size;
    let c = d.pos + d.normal * DECAL_OFFSET;
    let color = Vec4::new(d.color.x, d.color.y, d.color.z, clamp_alpha(d.color.w * t));
    out.quad(c - h - v, c + h - v, c + h + v, c - h + v, d.normal, color);
}

/// Appends one camera-facing quad for a muzzle flash.
fn push_flash_quad(out: &mut MeshBuf, f: &Flash, cam_right: Vec3, cam_up: Vec3) {
    let t = life_alpha(f.life, f.max_life);
    // Shrink slightly as it dies so it reads as a puff, not a popping dot.
    let scale = f.size * (0.7 + 0.3 * t);
    let color = Vec4::new(f.color.x, f.color.y, f.color.z, clamp_alpha(f.color.w * t));
    // `cam_right × cam_up` points towards the camera. Normalise each axis
    // first: a huge (but finite) camera basis overflows the raw cross product
    // to infinity, and normalising an infinite vector leaves it infinite.
    let normal = cam_right
        .normalize()
        .cross(cam_up.normalize())
        .normalize();
    let h = cam_right * scale;
    let v = cam_up * scale;
    let c = f.pos;
    out.quad(c - h - v, c + h - v, c + h + v, c - h + v, normal, color);
}

/// Appends one camera-facing quad for `p`, keeping the original appearance
/// math (kind-dependent growth, life-based alpha fade).
fn push_quad(out: &mut MeshBuf, p: &Particle, cam_right: Vec3, cam_up: Vec3) {
    let t = life_alpha(p.life, p.max_life);
    let scale = match p.kind {
        ParticleKind::Smoke | ParticleKind::Dust => p.size * (1.0 + (1.0 - t) * 1.8),
        _ => p.size,
    };
    let mut color = p.color;
    color.w = clamp_alpha(color.w * t.min(1.0));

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
        let mut remaining: Vec<&[ow_render::mesh::Vertex; 4]> =
            actual.verts.as_chunks::<4>().0.iter().collect();
        for quad in expected.verts.as_chunks::<4>().0 {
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
            .as_chunks::<4>()
            .0
            .iter()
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

    // -- Decals, flashes and typed events ----------------------------------

    #[test]
    fn decals_fade_and_expire() {
        let mut fx = Fx::new(21);
        fx.add_decal(Vec3::new(1.0, 0.0, 0.0), Vec3::UP, 0xDEAD_BEEF_0000_1001);
        assert_eq!(fx.decal_count(), 1);
        let base_alpha = fx.decals[0].color.w;

        fx.update(DECAL_LIFE * 0.5, Vec3::ZERO);
        assert_eq!(fx.decal_count(), 1);
        let half = fx.decals[0].life / fx.decals[0].max_life;
        assert!((half - 0.5).abs() < 1e-4);

        // The built quad alpha follows the remaining lifetime.
        let mut out = MeshBuf::new();
        fx.build(&mut out, Vec3::RIGHT, Vec3::UP);
        assert_eq!(out.verts.len(), 4);
        assert!((out.verts[0].color.w - base_alpha * half).abs() < 1e-4);

        fx.update(DECAL_LIFE, Vec3::ZERO);
        assert_eq!(fx.decal_count(), 0);
        let mut empty = MeshBuf::new();
        fx.build(&mut empty, Vec3::RIGHT, Vec3::UP);
        assert!(empty.is_empty());
    }

    #[test]
    fn decals_evict_oldest_first_at_the_cap() {
        let mut fx = Fx::new(22);
        for i in 0..MAX_DECALS {
            fx.add_decal(
                Vec3::new(i as f32, 0.0, 0.0),
                Vec3::UP,
                0xDEAD_BEEF_0000_2001 + i as u64,
            );
        }
        assert_eq!(fx.decal_count(), MAX_DECALS);

        let second = fx.decals[1].pos;
        fx.add_decal(Vec3::new(-1.0, 0.0, 0.0), Vec3::UP, 0xDEAD_BEEF_0000_3001);

        assert_eq!(fx.decal_count(), MAX_DECALS);
        assert_eq!(fx.decals[0].pos, second, "the oldest decal is evicted first");
        assert_eq!(fx.decals[MAX_DECALS - 1].pos, Vec3::new(-1.0, 0.0, 0.0));
    }

    #[test]
    fn decal_orientation_follows_the_surface_normal() {
        for normal in [
            Vec3::UP,
            Vec3::RIGHT,
            Vec3::FORWARD,
            Vec3::new(1.0, -2.0, 0.5),
        ] {
            let (n, t, b) = decal_basis(normal);
            assert!((n.length() - 1.0).abs() < 1e-5);
            assert!(t.dot(&n).abs() < 1e-5, "tangent lies in the surface");
            assert!(b.dot(&n).abs() < 1e-5, "bitangent lies in the surface");
            assert!((t.length() - 1.0).abs() < 1e-5);
            assert!((b.length() - 1.0).abs() < 1e-5);
            assert!((t.cross(b) - n).length() < 1e-5, "winding faces the normal");
        }

        // The emitted quad is planar in the hit surface and carries its normal.
        let point = Vec3::new(2.0, 1.0, -3.0);
        let normal = Vec3::new(0.0, 1.0, 0.0);
        let mut fx = Fx::new(23);
        fx.add_decal(point, normal, 0xDEAD_BEEF_0000_4001);
        let mut out = MeshBuf::new();
        fx.build(&mut out, Vec3::RIGHT, Vec3::UP);
        assert_eq!(out.verts.len(), 4);
        let quad = &out.verts[..4];
        let edge_u = quad[1].position - quad[0].position;
        let edge_v = quad[3].position - quad[0].position;
        assert!(edge_u.dot(&normal).abs() < 1e-5);
        assert!(edge_v.dot(&normal).abs() < 1e-5);
        for v in quad {
            assert_eq!(v.normal, normal);
        }
    }

    #[test]
    fn muzzle_flash_has_a_fixed_short_lifetime() {
        let point = Vec3::new(0.5, 1.5, 2.0);
        let mut fx = Fx::new(24);
        fx.spawn(FxEvent::MuzzleFlash { point }, 0xDEAD_BEEF_0000_5001);
        assert_eq!(fx.flash_count(), 1);
        assert_eq!(fx.flashes[0].max_life, MUZZLE_FLASH_LIFE);

        // Camera-facing: every corner lies in the plane through the muzzle
        // spanned by the camera's right/up axes.
        let mut out = MeshBuf::new();
        fx.build(&mut out, Vec3::RIGHT, Vec3::UP);
        assert_eq!(out.verts.len(), 4);
        let forward = Vec3::UP.cross(Vec3::RIGHT);
        for v in &out.verts {
            assert!((v.position - point).dot(&forward).abs() < 1e-5);
            assert!(v.normal.dot(&forward) < -0.99, "the quad faces the camera");
        }

        fx.update(MUZZLE_FLASH_LIFE * 0.5, Vec3::ZERO);
        assert_eq!(fx.flash_count(), 1);
        fx.update(MUZZLE_FLASH_LIFE, Vec3::ZERO);
        assert_eq!(fx.flash_count(), 0);
    }

    #[test]
    fn seeded_bursts_are_deterministic() {
        let point = Vec3::new(1.0, 0.5, -2.0);
        let normal = Vec3::new(0.0, 1.0, 0.0);
        let run = |fx_seed: u64, event_seed: u64, event: FxEvent| {
            let mut fx = Fx::new(fx_seed);
            fx.spawn(event, event_seed);
            let mut out = MeshBuf::new();
            fx.build(&mut out, Vec3::RIGHT, Vec3::UP);
            out
        };

        for event in [
            FxEvent::Impact { point, normal },
            FxEvent::Blood { point },
            FxEvent::Explosion { point },
        ] {
            let a = run(0x1111_2222_3333_4444, 0xDEAD_BEEF_0000_6001, event);
            let b = run(0xAAAA_BBBB_CCCC_DDDD, 0xDEAD_BEEF_0000_6001, event);
            assert!(!a.verts.is_empty(), "{event:?} spawned nothing");
            assert_eq!(
                a.verts, b.verts,
                "same seed must reproduce {event:?} regardless of FX state"
            );
            assert_eq!(a.indices, b.indices);

            let c = run(0x1111_2222_3333_4444, 0xA5A5_5A5A_0000_7001, event);
            assert_ne!(a.verts, c.verts, "a different seed must change {event:?}");
        }
    }

    #[test]
    fn buffers_and_pools_keep_their_capacity() {
        let mut fx = Fx::new(25);
        fx.spawn(
            FxEvent::Impact {
                point: Vec3::new(1.0, 0.0, 0.0),
                normal: Vec3::UP,
            },
            0xDEAD_BEEF_0000_8001,
        );

        let mut out = MeshBuf::with_capacity(1024, 2048);
        fx.build(&mut out, Vec3::RIGHT, Vec3::UP);
        let verts_len = out.verts.len();
        let indices_len = out.indices.len();
        assert!(verts_len > 4 && indices_len > 6);

        let (verts_ptr, indices_ptr) = (out.verts.as_ptr(), out.indices.as_ptr());
        let (verts_cap, indices_cap) = (out.verts.capacity(), out.indices.capacity());
        let decal_cap = fx.decals.capacity();
        assert!(
            fx.particles.capacity() >= MAX_PARTICLES,
            "the particle pool is pre-sized to its hard cap"
        );

        // Age everything except the decal out, then rebuild in the same buffer.
        fx.update(1.0, Vec3::ZERO);
        out.clear();
        fx.build(&mut out, Vec3::RIGHT, Vec3::UP);

        assert!(out.verts.len() < verts_len);
        assert!(out.indices.len() < indices_len);
        assert_eq!(out.verts.as_ptr(), verts_ptr, "vertex buffer is reused");
        assert_eq!(out.indices.as_ptr(), indices_ptr, "index buffer is reused");
        assert_eq!(out.verts.capacity(), verts_cap);
        assert_eq!(out.indices.capacity(), indices_cap);

        // The decal pool keeps its allocation after every decal expires.
        fx.update(DECAL_LIFE, Vec3::ZERO);
        assert_eq!(fx.decal_count(), 0);
        assert_eq!(fx.decals.capacity(), decal_cap);
    }

    #[test]
    fn equal_depth_quads_keep_pool_order_at_scale() {
        // The order pass sorts with an unstable sort plus an index tie-break;
        // pin the documented "equal depths keep pool order" guarantee on a
        // pool large enough for the partitioning to actually move items.
        let mut fx = Fx::new(41);
        let count = 32;
        for i in 0..count {
            let color = Vec4::new(i as f32, 0.0, 0.0, 1.0);
            fx.push(particle(Vec3::ZERO, 1.0, color));
        }

        let mut out = MeshBuf::new();
        fx.build(&mut out, Vec3::RIGHT, Vec3::UP);

        let ids: Vec<f32> = out
            .verts
            .as_chunks::<4>()
            .0
            .iter()
            .map(|q| q[0].color.x)
            .collect();
        let expected: Vec<f32> = (0..count).map(|i| i as f32).collect();
        assert_eq!(ids, expected);
    }

    #[test]
    fn non_finite_dt_cannot_poison_the_pools() {
        let mut fx = Fx::new(31);
        fx.push(particle(Vec3::new(1.0, 2.0, 3.0), 1.0, Vec4::ONE));
        fx.add_decal(Vec3::ZERO, Vec3::UP, 0xDEAD_BEEF_0000_B001);
        fx.muzzle_flash(Vec3::ZERO);

        for dt in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, -1.0] {
            fx.update(dt, Vec3::new(4.0, 5.0, 6.0));
        }

        assert_eq!(fx.particle_count(), 1, "a bad dt must not drop the particle");
        let p = &fx.particles[0];
        assert_eq!(p.life, 1.0, "a bad dt must not age the particle");
        assert_eq!(p.pos, Vec3::new(1.0, 2.0, 3.0));
        assert!(particle_is_finite(p));
        assert_eq!(fx.decal_count(), 1);
        assert_eq!(fx.decals[0].life, DECAL_LIFE);
        assert_eq!(fx.flash_count(), 1);
        assert_eq!(fx.flashes[0].life, MUZZLE_FLASH_LIFE);
        assert!(fx
            .snow
            .flakes
            .iter()
            .all(|f| finite_vec(f.pos) && f.phase.is_finite()));

        // A non-finite focus must not poison positions either.
        fx.update(0.5, Vec3::new(f32::NAN, f32::INFINITY, f32::NEG_INFINITY));
        assert!(fx
            .snow
            .flakes
            .iter()
            .all(|f| finite_vec(f.pos) && f.phase.is_finite()));
        assert!(particle_is_finite(&fx.particles[0]));

        // The pool still ages normally afterwards.
        fx.update(1.0, Vec3::ZERO);
        assert_eq!(fx.particle_count(), 0);
    }

    /// A hostile intensity must not be stored: `f32::clamp` passes NaN through,
    /// and NaN truncates to zero visible flakes on top of poisoning the field
    /// for any later reader.
    #[test]
    fn snow_intensity_rejects_non_finite_values() {
        let mut snow = Snow::new(11);
        assert_eq!(snow.packed().len(), SNOW_COUNT);

        snow.set_intensity(f32::NAN);
        assert!(
            snow.intensity.is_finite(),
            "a NaN intensity must not be stored: {}",
            snow.intensity
        );
        assert_eq!(snow.packed().len(), 0, "NaN degrades to no snow");

        snow.set_intensity(f32::INFINITY);
        assert_eq!(snow.intensity, 1.0, "infinity saturates full density");
        assert_eq!(snow.packed().len(), SNOW_COUNT);

        snow.set_intensity(-f32::INFINITY);
        assert_eq!(snow.intensity, 0.0);
        snow.set_intensity(0.5);
        assert_eq!(snow.packed().len(), SNOW_COUNT / 2);
        snow.set_intensity(4.0);
        assert_eq!(snow.intensity, 1.0);
    }

    /// Every wrap comparison against a NaN focus is false, so a single poisoned
    /// frame would stop the field re-centring and let it drift out of view for
    /// good. The last finite focus must be kept instead.
    #[test]
    fn snow_keeps_recentring_after_a_poisoned_focus() {
        let mut snow = Snow::new(7);
        let focus = Vec3::new(100.0, 0.0, -40.0);
        snow.update(0.016, focus, 0.0);

        // A teleport (or a long frame) leaves a flake outside the box.
        let flake = &mut snow.flakes[0];
        flake.pos.x = focus.x + SNOW_BOX * 0.6;

        snow.update(0.016, Vec3::new(f32::NAN, 0.0, 0.0), 0.0);
        let dx = snow.flakes[0].pos.x - focus.x;
        assert!(
            dx.abs() <= SNOW_BOX * 0.5 + 1.0e-3,
            "the field must re-centre on the last finite focus: dx = {dx}"
        );
        assert!(finite_vec(snow.flakes[0].pos));
        assert_eq!(snow.focus, focus, "the poisoned focus must not be stored");
    }

    /// The billboard basis is gameplay camera state, so a poisoned or degenerate
    /// basis must fall back to the world XY plane instead of writing NaN corners
    /// into the FX batch.
    #[test]
    fn fx_quads_survive_a_poisoned_camera_basis() {
        let point = Vec3::new(0.5, 1.5, 2.0);
        let mut fx = Fx::new(24);
        fx.spawn(FxEvent::MuzzleFlash { point }, 0xDEAD_BEEF_0000_5001);

        let mut reference = MeshBuf::new();
        fx.build(&mut reference, Vec3::RIGHT, Vec3::UP);

        for (right, up) in [
            (Vec3::new(f32::NAN, 0.0, 0.0), Vec3::UP),
            (Vec3::RIGHT, Vec3::new(0.0, f32::INFINITY, 0.0)),
            (Vec3::ZERO, Vec3::ZERO),
            (Vec3::RIGHT, Vec3::RIGHT),
        ] {
            let mut out = MeshBuf::new();
            fx.build(&mut out, right, up);
            assert_eq!(out.verts.len(), reference.verts.len());
            for (got, want) in out.verts.iter().zip(&reference.verts) {
                assert!(
                    got.position.x.is_finite()
                        && got.position.y.is_finite()
                        && got.position.z.is_finite(),
                    "degenerate basis ({right:?}, {up:?}) wrote a non-finite corner: {:?}",
                    got.position
                );
                assert_eq!(got.position, want.position, "world XY fallback expected");
            }
        }

        // A usable basis is passed through untouched (no re-normalisation), so
        // a scaled camera basis still scales the quad exactly as before.
        let mut out = MeshBuf::new();
        fx.build(&mut out, Vec3::new(2.0, 0.0, 0.0), Vec3::new(0.0, 3.0, 0.0));
        let xs: Vec<f32> = out.verts.iter().map(|v| v.position.x).collect();
        let ys: Vec<f32> = out.verts.iter().map(|v| v.position.y).collect();
        let size = fx.flashes[0].size;
        let span_x = xs.iter().cloned().fold(f32::NEG_INFINITY, f32::max)
            - xs.iter().cloned().fold(f32::INFINITY, f32::min);
        let span_y = ys.iter().cloned().fold(f32::NEG_INFINITY, f32::max)
            - ys.iter().cloned().fold(f32::INFINITY, f32::min);
        assert!((span_x - 4.0 * size).abs() < 1.0e-5, "span_x = {span_x}");
        assert!((span_y - 6.0 * size).abs() < 1.0e-5, "span_y = {span_y}");
    }

    #[test]
    fn non_finite_spawns_are_rejected() {
        let seed = 0xDEAD_BEEF_0000_C001;
        let mut fx = Fx::new(32);
        let nan = Vec3::new(f32::NAN, 0.0, 0.0);
        let inf = Vec3::new(0.0, f32::INFINITY, 0.0);

        fx.spawn(FxEvent::MuzzleFlash { point: nan }, seed);
        assert_eq!(fx.flash_count(), 0);

        fx.spawn(
            FxEvent::Impact {
                point: nan,
                normal: Vec3::UP,
            },
            seed,
        );
        assert_eq!(fx.decal_count(), 0);
        assert_eq!(fx.particle_count(), 0);

        fx.spawn(
            FxEvent::Impact {
                point: Vec3::ZERO,
                normal: inf,
            },
            seed,
        );
        assert_eq!(fx.decal_count(), 0);
        assert_eq!(fx.particle_count(), 0);

        fx.spawn(FxEvent::Blood { point: inf }, seed);
        assert_eq!(fx.particle_count(), 0);

        fx.spawn(FxEvent::Explosion { point: nan }, seed);
        assert_eq!(fx.particle_count(), 0);
        assert_eq!(fx.shake, 0.0, "a rejected explosion must not shake");
        assert_eq!(fx.flash, 0.0);

        // Direct emitters share the same guards.
        fx.explosion(nan);
        assert_eq!(fx.shake, 0.0);
        fx.impact_sparks(nan, Vec3::UP);
        fx.blood(Vec3::ZERO, nan);
        fx.cash_burst(inf);
        fx.muzzle_smoke(nan, Vec3::FORWARD);
        assert_eq!(fx.particle_count(), 0);

        fx.snow.set_wind(inf);
        assert!(finite_vec(fx.snow.wind));

        // Finite events still work.
        fx.spawn(
            FxEvent::Impact {
                point: Vec3::ZERO,
                normal: Vec3::UP,
            },
            seed,
        );
        assert_eq!(fx.decal_count(), 1);
        assert!(fx.particle_count() > 0);
    }

    #[test]
    fn mission_events_map_to_fx_events() {
        use crate::audio::Sound;

        let point = Vec3::new(1.0, 2.0, 3.0);
        let normal = Vec3::new(0.0, 1.0, 0.0);
        assert_eq!(
            FxEvent::from_mission(MissionEvent::MuzzleFlash(point, normal)),
            Some(FxEvent::MuzzleFlash { point })
        );
        assert_eq!(
            FxEvent::from_mission(MissionEvent::Impact(point, normal)),
            Some(FxEvent::Impact { point, normal })
        );
        assert_eq!(
            FxEvent::from_mission(MissionEvent::Blood(point, normal)),
            Some(FxEvent::Blood { point })
        );
        assert_eq!(
            FxEvent::from_mission(MissionEvent::Explosion(point)),
            Some(FxEvent::Explosion { point })
        );

        // Non-FX mission events are classified as None, not left to a wildcard.
        for event in [
            MissionEvent::Sound(Sound::Impact),
            MissionEvent::Loop(Sound::Wind),
            MissionEvent::StopLoop(Sound::Wind),
            MissionEvent::CashBurst(point),
            MissionEvent::Shake(0.5),
            MissionEvent::Flash(0.25),
            MissionEvent::LevelDirty,
        ] {
            assert_eq!(FxEvent::from_mission(event), None, "{event:?} has no FX event");
        }
    }

    #[test]
    fn spawn_covers_every_fx_event() {
        let point = Vec3::new(0.0, 1.0, 0.0);
        let events = [
            FxEvent::MuzzleFlash { point },
            FxEvent::Impact {
                point,
                normal: Vec3::UP,
            },
            FxEvent::Blood { point },
            FxEvent::Explosion { point },
        ];
        for (i, event) in events.into_iter().enumerate() {
            let mut fx = Fx::new(0xDEAD_BEEF_0000_9001 + i as u64);
            fx.spawn(event, 0xDEAD_BEEF_0000_A001 + i as u64);
            assert!(
                fx.particle_count() + fx.decal_count() + fx.flash_count() > 0,
                "{event:?} spawned nothing"
            );
        }
    }

    /// Gap 3, decal path: the life-alpha denominator is sanitised *before* the
    /// division. `(life / max_life).clamp(0.0, 1.0)` is NaN for a NaN lifetime,
    /// and `inf / inf` is NaN too, so a hostile `max_life` used to put NaN into
    /// the vertex colour while the positions stayed finite. A decal's life counts
    /// *down*, so a meaningless `max_life` means "fully faded" (alpha 0) and an
    /// infinite one means "never expired" (alpha 1); both are pinned.
    #[test]
    fn decal_alpha_survives_a_hostile_lifetime() {
        let decal = |life: f32, max_life: f32| Decal {
            pos: Vec3::new(0.0, 0.0, 5.0),
            normal: Vec3::UP,
            tangent: Vec3::RIGHT,
            size: 0.25,
            life,
            max_life,
            color: Vec4::new(0.5, 0.25, 0.75, 1.0),
        };
        let build = |d: &Decal| {
            let mut out = MeshBuf::new();
            push_decal_quad(&mut out, d);
            out
        };

        for (max_life, label) in [
            (0.0f32, "zero"),
            (-1.0, "negative"),
            (f32::NAN, "NaN"),
        ] {
            let out = build(&decal(DECAL_LIFE, max_life));
            assert_eq!(
                out.verts.len(),
                4,
                "a {label} max_life must still emit one quad"
            );
            for v in &out.verts {
                assert!(
                    v.position.x.is_finite() && v.position.y.is_finite() && v.position.z.is_finite(),
                    "a {label} max_life reached the vertex buffer: {v:?}"
                );
                assert!(
                    (0.0..=1.0).contains(&v.color.w),
                    "a {label} max_life must keep alpha in 0..=1, got {}",
                    v.color.w
                );
                assert_eq!(
                    v.color.w, 0.0,
                    "a {label} max_life has no remaining life, so the decal is fully faded"
                );
            }
        }

        let immortal = build(&decal(DECAL_LIFE, f32::INFINITY));
        assert_eq!(immortal.verts.len(), 4);
        for v in &immortal.verts {
            assert!(
                v.position.x.is_finite() && v.position.y.is_finite() && v.position.z.is_finite()
            );
            assert_eq!(
                v.color.w, 1.0,
                "an infinite lifetime is never expired: full alpha"
            );
        }

        // Control: half a lifetime is exactly half alpha and nothing else moves,
        // so the guard is not a blanket 0.0 or 1.0.
        let half = build(&decal(DECAL_LIFE * 0.5, DECAL_LIFE));
        assert_eq!(half.verts[0].color.w, 0.5);
        assert_eq!(half.verts[0].color.x, 0.5, "the rgb channels are untouched");
    }

    /// Gap 3, muzzle-flash path. The flash also scales its quad by the same
    /// fraction, so a NaN there blanked the alpha *and* resized the quad.
    #[test]
    fn flash_alpha_survives_a_hostile_lifetime() {
        let flash = |life: f32, max_life: f32| Flash {
            pos: Vec3::new(0.0, 0.0, 5.0),
            life,
            max_life,
            size: 0.2,
            color: Vec4::new(1.0, 0.9, 0.6, 1.0),
        };
        let build = |f: &Flash| {
            let mut out = MeshBuf::new();
            push_flash_quad(&mut out, f, Vec3::RIGHT, Vec3::UP);
            out
        };

        for (max_life, label) in [
            (0.0f32, "zero"),
            (-1.0, "negative"),
            (f32::NAN, "NaN"),
        ] {
            let out = build(&flash(MUZZLE_FLASH_LIFE, max_life));
            assert_eq!(
                out.verts.len(),
                4,
                "a {label} max_life must still emit one quad"
            );
            for v in &out.verts {
                assert!(
                    v.position.x.is_finite() && v.position.y.is_finite() && v.position.z.is_finite(),
                    "a {label} max_life reached the vertex buffer: {v:?}"
                );
                assert!(
                    (0.0..=1.0).contains(&v.color.w),
                    "a {label} max_life must keep alpha in 0..=1, got {}",
                    v.color.w
                );
                assert_eq!(v.color.w, 0.0, "a {label} max_life is fully faded");
            }
            // `scale = size * (0.7 + 0.3 * t)`, so the zero fraction leaves the
            // quad at exactly 70% — a specific value, not merely "finite".
            let expected = 0.2 * 0.7;
            assert_eq!(
                out.verts[0].position.x, -expected,
                "a {label} max_life must keep the smallest legal scale"
            );
            assert_eq!(out.verts[0].position.y, -expected);
        }

        let immortal = build(&flash(MUZZLE_FLASH_LIFE, f32::INFINITY));
        assert_eq!(
            immortal.verts[0].color.w, 1.0,
            "an infinite lifetime is never expired: full alpha"
        );
        let full = 0.2 * (0.7 + 0.3);
        assert_eq!(
            immortal.verts[0].position.x, -full,
            "an infinite lifetime keeps the quad at full scale"
        );

        // Control: half a lifetime is exactly half alpha and a 85% scale.
        let half = build(&flash(MUZZLE_FLASH_LIFE * 0.5, MUZZLE_FLASH_LIFE));
        assert_eq!(half.verts[0].color.w, 0.5);
        assert_eq!(half.verts[0].position.x, -(0.2 * (0.7 + 0.3 * 0.5)));
    }

    /// Gap 3, particle path. `push_quad` multiplies the alpha by the fraction and
    /// grows smoke/dust by `1 - t`, so one NaN fraction poisoned the colour and
    /// the scale at once.
    #[test]
    fn particle_alpha_survives_a_hostile_lifetime() {
        let build = |life: f32, max_life: f32| {
            let mut p = particle(Vec3::new(0.0, 0.0, 5.0), life, Vec4::ONE);
            p.max_life = max_life;
            let mut out = MeshBuf::new();
            push_quad(&mut out, &p, Vec3::RIGHT, Vec3::UP);
            out
        };

        for (max_life, label) in [
            (0.0f32, "zero"),
            (-1.0, "negative"),
            (f32::NAN, "NaN"),
        ] {
            let out = build(1.0, max_life);
            assert_eq!(
                out.verts.len(),
                4,
                "a {label} max_life must still emit one quad"
            );
            for v in &out.verts {
                assert!(
                    v.position.x.is_finite() && v.position.y.is_finite() && v.position.z.is_finite(),
                    "a {label} max_life reached the vertex buffer: {v:?}"
                );
                assert!(
                    (0.0..=1.0).contains(&v.color.w),
                    "a {label} max_life must keep alpha in 0..=1, got {}",
                    v.color.w
                );
                assert_eq!(
                    v.color.w, 0.0,
                    "a {label} max_life has no remaining life, so the particle is invisible"
                );
            }
        }

        let immortal = build(1.0, f32::INFINITY);
        assert_eq!(
            immortal.verts[0].color.w, 1.0,
            "an infinite lifetime is never expired: full alpha"
        );

        // Control: half a lifetime is exactly half alpha; a spark has no growth,
        // so the quad keeps its base size.
        let half = build(0.5, 1.0);
        assert_eq!(half.verts[0].color.w, 0.5);
        assert_eq!(
            half.verts[1].position.x + half.verts[0].position.x,
            0.0,
            "a spark quad stays centred on the particle"
        );
    }

    // -- Hostile-input sweep ------------------------------------------------
    //
    // The pools are fed from gameplay events (positions, normals, seeds) and
    // from frame deltas, all of which can arrive poisoned or absurd. The pool
    // boundary is the contract: whatever survives it must simulate and render
    // without a single non-finite vertex, the hard caps must hold, and the whole
    // run must replay bit-exactly from its seed.

    /// Local xorshift so the sweep is deterministic and dependency-free.
    struct SweepRng(u64);

    impl SweepRng {
        fn new(seed: u64) -> Self {
            Self(seed | 1)
        }

        fn next(&mut self) -> u64 {
            let mut x = self.0;
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            self.0 = x;
            x
        }

        fn below(&mut self, bound: usize) -> usize {
            if bound == 0 {
                0
            } else {
                (self.next() as usize) % bound
            }
        }

        fn pick<T: Copy>(&mut self, values: &[T]) -> T {
            values[self.below(values.len())]
        }

        fn range(&mut self, low: f32, high: f32) -> f32 {
            let unit = (self.next() >> 40) as f32 / (1u64 << 24) as f32;
            low + (high - low) * unit
        }

        fn f32(&mut self) -> f32 {
            self.pick(&HOSTILE_FLOATS)
        }

        fn vec3(&mut self) -> Vec3 {
            Vec3::new(self.f32(), self.f32(), self.f32())
        }
    }

    /// Every f32 class a gameplay event or a pool entry can carry.
    const HOSTILE_FLOATS: [f32; 14] = [
        0.0,
        -0.0,
        0.5,
        -1.0,
        1.0,
        3.0,
        1.0e-30,
        -1.0e30,
        1.0e30,
        f32::MAX,
        f32::MIN,
        f32::NAN,
        f32::INFINITY,
        f32::NEG_INFINITY,
    ];

    /// Camera bases: sane, poisoned, degenerate and scaled. The huge one must
    /// fall back (its cross product overflows), never emit an infinite normal.
    const CAMERAS: [(Vec3, Vec3); 7] = [
        (Vec3::RIGHT, Vec3::UP),
        (Vec3::new(f32::NAN, 0.0, 0.0), Vec3::UP),
        (Vec3::RIGHT, Vec3::new(0.0, f32::INFINITY, 0.0)),
        (Vec3::ZERO, Vec3::ZERO),
        (Vec3::RIGHT, Vec3::RIGHT),
        (Vec3::new(2.0, 0.0, 0.0), Vec3::new(0.0, 3.0, 0.0)),
        (
            Vec3::splat(f32::MAX),
            Vec3::new(0.0, f32::MAX, f32::MAX),
        ),
    ];

    fn assert_finite_vertex(v: &ow_render::mesh::Vertex, context: &str) {
        let (p, n, c) = (v.position, v.normal, v.color);
        assert!(
            p.x.is_finite()
                && p.y.is_finite()
                && p.z.is_finite()
                && n.x.is_finite()
                && n.y.is_finite()
                && n.z.is_finite()
                && c.x.is_finite()
                && c.y.is_finite()
                && c.z.is_finite()
                && c.w.is_finite(),
            "{context}: non-finite vertex {v:?}"
        );
        assert!(
            (0.0..=1.0).contains(&c.w),
            "{context}: alpha {} outside 0..=1",
            c.w
        );
    }

    /// One hostile pool entry: every field drawn from a hostile class.
    fn hostile_particle(rng: &mut SweepRng) -> Particle {
        const HOSTILE_LIVES: [f32; 8] = [
            -1.0,
            0.0,
            1.0,
            0.5,
            f32::MAX,
            f32::NAN,
            f32::INFINITY,
            1.0e30,
        ];
        const HOSTILE_SIZES: [f32; 7] =
            [-1.0, 0.0, 1.0e-30, 1.0, 1.0e30, f32::NAN, f32::INFINITY];
        const KINDS: [ParticleKind; 6] = [
            ParticleKind::Smoke,
            ParticleKind::Spark,
            ParticleKind::Blood,
            ParticleKind::Debris,
            ParticleKind::Cash,
            ParticleKind::Dust,
        ];
        Particle {
            pos: Vec3::new(
                rng.range(-1.0e30, 1.0e30),
                rng.range(-1.0e30, 1.0e30),
                rng.range(-1.0e30, 1.0e30),
            ),
            vel: Vec3::new(
                rng.range(-1.0e30, 1.0e30),
                rng.range(-1.0e30, 1.0e30),
                rng.range(-1.0e30, 1.0e30),
            ),
            life: rng.pick(&HOSTILE_LIVES),
            max_life: rng.pick(&HOSTILE_LIVES),
            size: rng.pick(&HOSTILE_SIZES),
            color: Vec4::new(rng.f32(), rng.f32(), rng.f32(), rng.f32()),
            kind: rng.pick(&KINDS),
            gravity: rng.range(-9.0, 9.0),
            drag: rng.range(0.0, 4.0),
            spin: rng.range(-8.0, 8.0),
        }
    }

    #[derive(PartialEq, Eq, Debug)]
    struct BufferDigest {
        verts: usize,
        indices: usize,
        hash: u64,
    }

    /// Bit-level digest of one build plus the pool counts behind it.
    fn digest(out: &MeshBuf, fx: &Fx) -> BufferDigest {
        let mut hash = 0xcbf2_9ce4_8422_2325u64;
        let mut fold = |bits: u32| {
            hash ^= bits as u64;
            hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
        };
        for v in &out.verts {
            for value in [
                v.position.x,
                v.position.y,
                v.position.z,
                v.normal.x,
                v.normal.y,
                v.normal.z,
                v.color.x,
                v.color.y,
                v.color.z,
                v.color.w,
            ] {
                fold(value.to_bits());
            }
        }
        for &index in &out.indices {
            fold(index);
        }
        for count in [fx.particle_count(), fx.decal_count(), fx.flash_count()] {
            fold(count as u32);
        }
        BufferDigest {
            verts: out.verts.len(),
            indices: out.indices.len(),
            hash,
        }
    }

    #[test]
    fn hostile_sweep_stays_finite_capped_and_deterministic() {
        fn run(seed: u64) -> Vec<BufferDigest> {
            const ITERATIONS: usize = 40;
            let mut rng = SweepRng::new(seed);
            let mut fx = Fx::new(seed ^ 0x51ED_2701);
            let mut out = MeshBuf::with_capacity(0, 0);
            let mut digests = Vec::new();

            for iteration in 0..ITERATIONS {
                // Random spawn storm; some iterations exhaust the pools.
                let spawns = if rng.below(8) == 0 {
                    rng.below(320)
                } else {
                    rng.below(8)
                };
                for _ in 0..spawns {
                    let event = match rng.below(4) {
                        0 => FxEvent::Explosion { point: rng.vec3() },
                        1 => FxEvent::Impact {
                            point: rng.vec3(),
                            normal: rng.vec3(),
                        },
                        2 => FxEvent::MuzzleFlash { point: rng.vec3() },
                        _ => FxEvent::Blood { point: rng.vec3() },
                    };
                    fx.spawn(event, rng.next());
                }
                for _ in 0..rng.below(4) {
                    match rng.below(5) {
                        0 => fx.muzzle_smoke(rng.vec3(), rng.vec3()),
                        1 => fx.impact_sparks(rng.vec3(), rng.vec3()),
                        2 => fx.blood(rng.vec3(), rng.vec3()),
                        3 => fx.explosion(rng.vec3()),
                        _ => fx.cash_burst(rng.vec3()),
                    }
                }
                if rng.below(3) == 0 {
                    fx.damage_taken();
                }
                if rng.below(3) == 0 {
                    fx.snow.set_wind(rng.vec3());
                }
                if rng.below(3) == 0 {
                    fx.snow.set_intensity(rng.f32());
                }

                // Hostile frame deltas, sometimes several in a row.
                for _ in 0..rng.below(3) {
                    fx.update(rng.f32(), rng.vec3());
                }

                // Hostile pool entries go through the same `push` boundary an
                // emitter uses; whatever survives it must be usable.
                for _ in 0..rng.below(3) {
                    let before = fx.particle_count();
                    fx.push(hostile_particle(&mut rng));
                    if fx.particle_count() > before {
                        let p = fx.particles.last().expect("count just grew");
                        assert!(particle_is_finite(p), "non-finite entry accepted: {p:?}");
                        assert!(
                            p.life > 0.0 && p.max_life > 0.0,
                            "expired entry accepted: {p:?}"
                        );
                    }
                }

                // Interleave buffer reuse, clearing and fresh allocations.
                if iteration % 7 == 0 {
                    out = MeshBuf::with_capacity(0, 0);
                }
                if iteration % 11 == 0 {
                    out = MeshBuf::with_capacity(4096, 8192);
                }
                if rng.below(3) == 0 {
                    out.clear();
                }

                let (right, up) = rng.pick(&CAMERAS);
                let (verts_before, indices_before) = (out.verts.len(), out.indices.len());
                fx.build(&mut out, right, up);
                let (verts_added, indices_added) = (
                    out.verts.len() - verts_before,
                    out.indices.len() - indices_before,
                );

                // Hard caps hold no matter how many spawns were attempted.
                assert!(fx.particle_count() <= MAX_PARTICLES);
                assert!(fx.decal_count() <= MAX_DECALS);
                assert!(fx.flash_count() <= MAX_FLASHES);

                // Buffer shape, indices and every vertex/colour.
                assert_eq!(out.verts.len() % 4, 0, "iteration {iteration}");
                assert_eq!(out.indices.len() % 6, 0, "iteration {iteration}");
                for v in &out.verts {
                    assert_finite_vertex(v, "fx build");
                }
                for &index in &out.indices {
                    assert!(
                        (index as usize) < out.verts.len(),
                        "iteration {iteration}: index {index} past {} vertices",
                        out.verts.len()
                    );
                }
                assert_eq!(
                    verts_added,
                    4 * (fx.decal_count() + fx.particle_count() + fx.flash_count()),
                    "iteration {iteration}: every pool entry is drawn exactly once"
                );
                assert_eq!(
                    indices_added,
                    6 * (fx.decal_count() + fx.particle_count() + fx.flash_count()),
                    "iteration {iteration}: one quad is two triangles"
                );

                // Snow has its own packed buffer, and it must stay finite too.
                let packed = fx.snow.packed();
                assert!(packed.len() <= SNOW_COUNT);
                for row in packed {
                    assert!(
                        row.iter().all(|v| v.is_finite()),
                        "iteration {iteration}: non-finite snow row {row:?}"
                    );
                }

                // Back-to-front order is documented for the particle quads.
                if right == Vec3::RIGHT && up == Vec3::UP {
                    let forward = up.cross(right);
                    let depths: Vec<f32> = out
                        .verts
                        .as_chunks::<4>()
                        .0
                        .iter()
                        .skip(verts_before / 4 + fx.decal_count())
                        .take(fx.particle_count())
                        .map(|quad| {
                            // Scale each corner first: summing four huge
                            // finite corners can overflow to inf and then
                            // inf - inf = NaN in the centre.
                            let center = quad[0].position * 0.25
                                + quad[1].position * 0.25
                                + quad[2].position * 0.25
                                + quad[3].position * 0.25;
                            center.dot(&forward)
                        })
                        .collect();
                    for pair in depths.windows(2) {
                        assert!(
                            pair[0] >= pair[1],
                            "iteration {iteration}: particle quads not back-to-front: {depths:?}"
                        );
                    }
                }

                digests.push(digest(&out, &fx));
            }
            digests
        }

        let first = run(0xDEAD_BEEF_0000_D001);
        let replay = run(0xDEAD_BEEF_0000_D001);
        let other = run(0xDEAD_BEEF_0000_D002);
        assert_eq!(first, replay, "the same seed must replay bit-exactly");
        assert_ne!(first, other, "a different seed must change the run");
    }

    /// A huge finite delta used to overflow `phase` to infinity (`sin(∞)` is
    /// NaN), and a huge finite wind overflowed positions to infinity that the
    /// wrap comparisons can never recover from. Both are permanent: one hostile
    /// frame poisoned the whole field for the rest of the session.
    #[test]
    fn hostile_dt_and_wind_cannot_poison_the_snow_field() {
        let mut snow = Snow::new(13);
        for dt in [
            f32::MAX,
            f32::MAX,
            1.0e30,
            f32::NAN,
            f32::INFINITY,
            f32::NEG_INFINITY,
            -1.0,
            0.016,
        ] {
            snow.update(dt, Vec3::new(3.0, -2.0, 1.0), 0.0);
            for f in &snow.flakes {
                assert!(finite_vec(f.pos), "dt {dt}: poisoned flake {f:?}");
                assert!(f.phase.is_finite(), "dt {dt}: poisoned phase {f:?}");
            }
        }

        snow.set_wind(Vec3::splat(f32::MAX));
        assert!(finite_vec(snow.wind), "wind must be sanitised: {:?}", snow.wind);
        for _ in 0..16 {
            snow.update(0.25, Vec3::ZERO, 0.0);
            for f in &snow.flakes {
                assert!(finite_vec(f.pos), "huge wind: poisoned flake {f:?}");
            }
        }
        for row in snow.packed() {
            assert!(row.iter().all(|v| v.is_finite()), "snow row {row:?}");
        }
    }

    #[test]
    fn hostile_spawn_storm_respects_caps_and_reuses_the_pools_deterministically() {
        let point = |i: u64| {
            Vec3::new(
                (i % 7) as f32 * 0.5,
                (i % 5) as f32 * 0.25,
                (i % 3) as f32 * -0.5,
            )
        };
        let storm = |fx: &mut Fx, base: u64| {
            for i in 0..2000u64 {
                let p = point(i);
                let event = match i % 4 {
                    0 => FxEvent::Explosion { point: p },
                    1 => FxEvent::Impact {
                        point: p,
                        normal: Vec3::UP,
                    },
                    2 => FxEvent::MuzzleFlash { point: p },
                    _ => FxEvent::Blood { point: p },
                };
                fx.spawn(event, base ^ i.wrapping_mul(0x9E37_79B9_7F4A_7C15));
            }
        };

        let mut fx = Fx::new(35);
        let (particle_cap, decal_cap, flash_cap) = (
            fx.particles.capacity(),
            fx.decals.capacity(),
            fx.flashes.capacity(),
        );
        storm(&mut fx, 0x1234_5678_9ABC_DEF0);

        assert_eq!(fx.particle_count(), MAX_PARTICLES);
        assert_eq!(fx.decal_count(), MAX_DECALS);
        assert_eq!(fx.flash_count(), MAX_FLASHES);

        // Decals keep the newest hits.
        let last_impact = (0..2000u64)
            .rev()
            .find(|i| i % 4 == 1)
            .expect("the storm contains impacts");
        assert_eq!(fx.decals[MAX_DECALS - 1].pos, point(last_impact));

        let mut out = MeshBuf::new();
        fx.build(&mut out, Vec3::RIGHT, Vec3::UP);
        assert_eq!(
            out.verts.len(),
            4 * (MAX_PARTICLES + MAX_DECALS + MAX_FLASHES)
        );
        for v in &out.verts {
            assert_finite_vertex(v, "exhausted build");
        }

        // Age everything out; the pools keep their allocations for reuse.
        fx.update(DECAL_LIFE + 1.0, Vec3::ZERO);
        assert_eq!(fx.particle_count(), 0);
        assert_eq!(fx.decal_count(), 0);
        assert_eq!(fx.flash_count(), 0);
        assert_eq!(fx.particles.capacity(), particle_cap);
        assert_eq!(fx.decals.capacity(), decal_cap);
        assert_eq!(fx.flashes.capacity(), flash_cap);
        let mut empty = MeshBuf::new();
        fx.build(&mut empty, Vec3::RIGHT, Vec3::UP);
        assert!(empty.is_empty(), "an empty pool must draw nothing");

        // The same storm after expiry must match a fresh Fx bit for bit: the
        // reused pools may not leak state from the previous storm.
        storm(&mut fx, 0xAAAA_BBBB_CCCC_DDDD);
        let mut reused = MeshBuf::new();
        fx.build(&mut reused, Vec3::RIGHT, Vec3::UP);
        let mut fresh = Fx::new(36);
        storm(&mut fresh, 0xAAAA_BBBB_CCCC_DDDD);
        let mut fresh_out = MeshBuf::new();
        fresh.build(&mut fresh_out, Vec3::RIGHT, Vec3::UP);
        assert_eq!(reused.verts, fresh_out.verts);
        assert_eq!(reused.indices, fresh_out.indices);
    }

    #[test]
    fn expired_entries_are_never_drawn() {
        let mut fx = Fx::new(33);
        fx.spawn(
            FxEvent::Impact {
                point: Vec3::new(1.0, 0.0, 0.0),
                normal: Vec3::UP,
            },
            0xDEAD_BEEF_0000_E001,
        );
        fx.spawn(
            FxEvent::MuzzleFlash { point: Vec3::ZERO },
            0xDEAD_BEEF_0000_E002,
        );
        assert!(fx.particle_count() > 0);
        assert_eq!(fx.decal_count(), 1);
        assert_eq!(fx.flash_count(), 1);

        // A negative, zero or NaN lifetime must be rejected at the pool
        // boundary: `build` draws whatever the pool holds.
        for (life, max_life) in [
            (-1.0, 1.0),
            (0.0, 1.0),
            (1.0, 0.0),
            (1.0, -1.0),
            (f32::NAN, 1.0),
            (1.0, f32::NAN),
            (f32::INFINITY, 1.0),
        ] {
            let before = fx.particle_count();
            let mut p = particle(Vec3::ZERO, life, Vec4::ONE);
            p.max_life = max_life;
            fx.push(p);
            assert_eq!(
                fx.particle_count(),
                before,
                "an expired/invalid particle (life {life}, max_life {max_life}) entered the pool"
            );
        }

        // Just past the longest lifetime, nothing is left and nothing draws.
        fx.update(DECAL_LIFE + 1.0, Vec3::ZERO);
        assert_eq!(fx.particle_count(), 0);
        assert_eq!(fx.decal_count(), 0);
        assert_eq!(fx.flash_count(), 0);
        let mut out = MeshBuf::new();
        fx.build(&mut out, Vec3::RIGHT, Vec3::UP);
        assert!(out.is_empty());
    }

    #[test]
    fn zero_spawn_update_draws_nothing() {
        let mut fx = Fx::new(34);
        for dt in [
            0.0,
            1.0 / 60.0,
            f32::MAX,
            f32::NAN,
            f32::INFINITY,
            f32::NEG_INFINITY,
            -1.0,
        ] {
            fx.update(dt, Vec3::new(f32::NAN, f32::INFINITY, -1.0));
            assert_eq!(fx.particle_count() + fx.decal_count() + fx.flash_count(), 0);
            let mut out = MeshBuf::new();
            fx.build(&mut out, Vec3::RIGHT, Vec3::UP);
            assert!(
                out.is_empty(),
                "dt {dt} drew {} quads from an empty pool",
                out.verts.len() / 4
            );
            assert!(out.verts.is_empty() && out.indices.is_empty());
        }
    }
}
