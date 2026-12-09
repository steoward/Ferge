//! Vehicles: the getaway SUV, pursuit cruisers and the train.
//!
//! Driving uses `ow_gameplay::FourWheelVehicle` for the sim, driven on the flat
//! street at y=0 (the level deliberately keeps the escape road level). Pursuit
//! cars use pure-pursuit along the getaway path; the train is a kinematic prop
//! that the mission script animates during the finale.

use ow_gameplay::handling::{DrivetrainType, FourWheelVehicle, HandlingConfig, WheelState};
use ow_math::{Quat, Vec2, Vec3, Vec4};
use ow_render::mesh::Vertex;

use crate::collision::dist_xz;
use crate::geom::MeshBuf;
use crate::level::{build_train_mesh, ROAD_HALF_WIDTH};

// ---------------------------------------------------------------------------
// SUV
// ---------------------------------------------------------------------------

pub const SUV_HALF_LENGTH: f32 = 2.35;
pub const SUV_HALF_WIDTH: f32 = 1.02;

/// Deceleration (m/s²) above which a step counts as a crash rather than normal
/// braking. Engine braking and light taps stay well under this.
const IMPACT_THRESHOLD: f32 = 90.0;

/// Health damage per unit of impact severity (m/s² beyond the threshold).
const IMPACT_DAMAGE_SCALE: f32 = 1.6;
/// Ceiling on the health damage a single impact can deal.
pub const MAX_IMPACT_DAMAGE: f32 = 1000.0;
/// Impact severity that counts as a full-strength hit when scaling dents.
const IMPACT_REFERENCE: f32 = 250.0;

/// Fraction of the car's health that must be gone before the glass cracks.
pub const GLASS_WEAR_THRESHOLD: f32 = 0.25;
/// Fraction of the car's health that must be gone before smoke starts pouring
/// out (health below 40%).
pub const SMOKE_WEAR_THRESHOLD: f32 = 0.6;
/// Fraction of the car's health that must be gone before it catches fire.
pub const CRITICAL_WEAR_THRESHOLD: f32 = 0.8;

/// Deepest dent (metres) at full damage. Panels are displaced inwards by up to
/// this much.
const MAX_DENT_DEPTH: f32 = 0.14;
/// Vertices below this height (wheels, skirts) are never dented.
const DENT_MIN_HEIGHT: f32 = 0.55;

/// Health of a wheel before it is torn off.
pub const WHEEL_MAX_HEALTH: f32 = 100.0;
/// Share of every impact's health damage applied to each wheel.
const WHEEL_DAMAGE_SHARE: f32 = 0.15;

/// Width of one tire skid mark.
const SKID_HALF_WIDTH: f32 = 0.09;
/// Slip intensity above which a skid segment is laid down.
pub const SKID_SLIP_THRESHOLD: f32 = 0.5;
/// How many skid segments a car keeps before the oldest is evicted.
pub const SKID_CAPACITY: usize = 96;
/// Minimum distance between skid samples for one wheel.
const SKID_MIN_STEP: f32 = 0.08;

/// Health damage for an impact whose severity is `energy`, in m/s² of
/// deceleration beyond [`IMPACT_THRESHOLD`].
///
/// Zero below the threshold (braking and kerb rubs do nothing), and clamped so
/// one frame can never deal more than [`MAX_IMPACT_DAMAGE`].
pub fn impact_damage(energy: f32) -> f32 {
    if !energy.is_finite() || energy <= 0.0 {
        return 0.0;
    }
    (energy * IMPACT_DAMAGE_SCALE).clamp(0.0, MAX_IMPACT_DAMAGE)
}

/// Linear ramp that is 0 at `threshold` and 1 at 1.
fn ramp(value: f32, threshold: f32) -> f32 {
    ((value - threshold) / (1.0 - threshold).max(1e-3)).clamp(0.0, 1.0)
}

/// Everything the damage / wear overlays need, derived from health and impact.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DamageState {
    /// 0 = pristine, 1 = wrecked.
    pub wear: f32,
    /// Dent depth factor, 0..1.
    pub dent: f32,
    /// Cracked glass, 0..1.
    pub glass: f32,
    /// Smoke emission, 0..1.
    pub smoke: f32,
    /// Fire / spark emission, 0..1.
    pub fire: f32,
}

impl DamageState {
    pub const PRISTINE: Self = Self {
        wear: 0.0,
        dent: 0.0,
        glass: 0.0,
        smoke: 0.0,
        fire: 0.0,
    };

    /// Derives the visual wear from health. `impact` is the accumulated impact
    /// energy (`0..1`, see [`Car::impact_energy`]); it deepens dents but does
    /// not move the smoke or fire thresholds.
    pub fn from_health(health: f32, max_health: f32, impact: f32) -> Self {
        let max_health = if max_health.is_finite() && max_health > 0.0 {
            max_health
        } else {
            1.0
        };
        let health = if health.is_finite() { health } else { 0.0 };
        let wear = (1.0 - health / max_health).clamp(0.0, 1.0);
        let impact = if impact.is_finite() {
            impact.clamp(0.0, 1.0)
        } else {
            0.0
        };
        Self {
            wear,
            dent: (wear * (0.55 + 0.45 * impact)).clamp(0.0, 1.0),
            glass: ramp(wear, GLASS_WEAR_THRESHOLD),
            smoke: ramp(wear, SMOKE_WEAR_THRESHOLD),
            fire: ramp(wear, CRITICAL_WEAR_THRESHOLD),
        }
    }

    pub fn is_smoking(&self) -> bool {
        self.smoke > 0.0
    }

    pub fn is_burning(&self) -> bool {
        self.fire > 0.0
    }

    /// Soot-darkened body tint; white when pristine.
    pub fn body_tint(&self) -> Vec4 {
        let soot = self.wear;
        Vec4::new(
            1.0 - 0.35 * soot,
            1.0 - 0.42 * soot,
            1.0 - 0.44 * soot,
            1.0,
        )
    }
}

/// Windscreen tint: dark glass frosts over as it cracks.
pub fn glass_tint(cracked: f32) -> Vec4 {
    let t = if cracked.is_finite() {
        cracked.clamp(0.0, 1.0)
    } else {
        0.0
    };
    Vec4::new(0.12 + 0.42 * t, 0.15 + 0.46 * t, 0.18 + 0.48 * t, 1.0)
}

/// Number of crack lines drawn on the windscreen for a glass damage level.
pub fn glass_cracks(glass: f32) -> usize {
    if !glass.is_finite() || glass <= 0.0 {
        return 0;
    }
    (glass.clamp(0.0, 1.0) * 8.0).ceil() as usize
}

/// How a wheel is drawn relative to its physics mount.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WheelVisual {
    pub attached: bool,
    /// Offset from the mount in body space, metres.
    pub offset: Vec3,
    /// Extra yaw, radians.
    pub yaw: f32,
    /// Extra roll, radians (`FRAC_PI_2` lays a detached wheel flat).
    pub roll: f32,
    /// Remaining health, 0..1.
    pub health: f32,
    /// Contact state of the underlying physics wheel.
    pub grounded: bool,
}

impl WheelVisual {
    /// Builds the visual state for wheel `index` from its remaining health.
    /// The physics wheel itself is never touched.
    pub fn from_state(health: f32, index: usize, grounded: bool) -> Self {
        let health = if health.is_finite() {
            health.max(0.0)
        } else {
            0.0
        };
        let attached = health > 0.0;
        let side = if index.is_multiple_of(2) { -1.0 } else { 1.0 };
        let along = if index < 2 { 1.0 } else { -1.0 };
        if attached {
            Self {
                attached,
                offset: Vec3::ZERO,
                yaw: 0.0,
                roll: 0.0,
                health: (health / WHEEL_MAX_HEALTH).clamp(0.0, 1.0),
                grounded,
            }
        } else {
            Self {
                attached,
                // Kicked out past the body, dropped flat on the ground and
                // dragged a little behind the mount.
                offset: Vec3::new(side * 1.25, -0.30, along * 0.3 - 1.1),
                yaw: side * 0.6,
                roll: std::f32::consts::FRAC_PI_2,
                health: 0.0,
                grounded,
            }
        }
    }
}

/// One straight skid mark between two wheel contact points.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SkidSegment {
    pub from: Vec3,
    pub to: Vec3,
    pub intensity: f32,
}

impl SkidSegment {
    pub fn new(from: Vec3, to: Vec3, intensity: f32) -> Self {
        let intensity = if intensity.is_finite() {
            intensity.clamp(0.0, 1.0)
        } else {
            0.0
        };
        Self {
            from,
            to,
            intensity,
        }
    }

    /// The four road-level corners of the mark, wound for an upward normal.
    fn corners(&self) -> [Vec3; 4] {
        let dir = Vec3::new(self.to.x - self.from.x, 0.0, self.to.z - self.from.z);
        let len = dir.length();
        let side = if len > 1e-5 {
            Vec3::new(-dir.z, 0.0, dir.x) / len * SKID_HALF_WIDTH
        } else {
            Vec3::new(SKID_HALF_WIDTH, 0.0, 0.0)
        };
        [
            self.from - side,
            self.from + side,
            self.to + side,
            self.to - side,
        ]
    }
}

/// Fixed-capacity ring buffer of the most recent skid marks, reused every
/// frame instead of growing.
#[derive(Debug, Clone)]
pub struct SkidMarks {
    segments: [Option<SkidSegment>; SKID_CAPACITY],
    head: usize,
    len: usize,
}

impl SkidMarks {
    pub fn new() -> Self {
        Self {
            segments: [None; SKID_CAPACITY],
            head: 0,
            len: 0,
        }
    }

    pub fn capacity(&self) -> usize {
        SKID_CAPACITY
    }

    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub fn clear(&mut self) {
        self.segments = [None; SKID_CAPACITY];
        self.head = 0;
        self.len = 0;
    }

    /// Adds a segment, evicting the oldest one once the buffer is full.
    pub fn push(&mut self, segment: SkidSegment) {
        let slot = (self.head + self.len) % SKID_CAPACITY;
        self.segments[slot] = Some(segment);
        if self.len == SKID_CAPACITY {
            self.head = (self.head + 1) % SKID_CAPACITY;
        } else {
            self.len += 1;
        }
    }

    /// Oldest to newest.
    pub fn iter(&self) -> impl Iterator<Item = &SkidSegment> + '_ {
        self.segments
            .iter()
            .cycle()
            .skip(self.head)
            .take(self.len)
            .filter_map(|s| s.as_ref())
    }

    /// Appends every buffered mark as a road-level quad.
    pub fn append_to(&self, out: &mut MeshBuf) {
        for seg in self.iter() {
            let [a, b, c, d] = seg.corners();
            let shade = (0.11 - 0.06 * seg.intensity).max(0.03);
            out.quad(a, b, c, d, Vec3::UP, Vec4::new(shade, shade, shade, 1.0));
        }
    }
}

impl Default for SkidMarks {
    fn default() -> Self {
        Self::new()
    }
}

/// Deterministic -1..1 noise from a world position, used to crumple panels.
fn dent_noise(p: Vec3) -> f32 {
    let q = |v: f32| (v * 41.0).round().to_bits();
    let mut h = q(p.x) ^ q(p.y).rotate_left(11) ^ q(p.z).rotate_left(22);
    h = h.wrapping_mul(0x9E37_79B9);
    h ^= h >> 15;
    h = h.wrapping_mul(0x85EB_CA6B);
    h ^= h >> 13;
    (h & 0xFFFF) as f32 / 32767.5 - 1.0
}

pub struct Car {
    pub vehicle: FourWheelVehicle,
    pub yaw: f32,
    pub model: &'static str,
    pub health: f32,
    pub max_health: f32,
    pub destroyed: bool,
    /// Engine audio pitch 0..1.
    pub throttle: f32,
    pub steer: f32,
    /// Distance travelled, for wheel rotation and HUD.
    pub odometer: f32,
    /// Damage smoke accumulator.
    pub smoke_timer: f32,
    /// Normalized impact energy accumulated from crashes, 0..1. Deepens dents.
    pub impact_energy: f32,
    /// Per-wheel health; a wheel at zero is drawn detached but still simulated.
    pub wheel_health: [f32; 4],
    /// Reused ring buffer of tire skid marks.
    pub skids: SkidMarks,
    /// Last skid sample per wheel, so marks form continuous trails.
    last_skid: [Option<Vec3>; 4],
    /// Smoothed brake-light intensity, 0 (off) .. 1 (full glow).
    pub brake_light: f32,
    /// Headlights (and their ground light pool) are on at night.
    pub headlights_on: bool,
}

impl Car {
    /// Baseline handling for the getaway SUV when no `handling.dat` is loaded.
    pub fn suv_handling() -> HandlingConfig {
        let mut handling = HandlingConfig {
            mass: 2100.0,
            drive_force: 8200.0,
            brake_force: 12000.0,
            steering_lock: 0.58,
            tire_grip_lateral: 1.15,
            drivetrain: DrivetrainType::AllWheelDrive,
            ..HandlingConfig::default()
        };
        handling.gear_ratios = [-3.0, 3.4, 2.2, 1.55, 1.15, 0.92, 0.78];
        handling
    }

    pub fn suv(pos: Vec3, yaw: f32) -> Self {
        Self::suv_with_handling(pos, yaw, Self::suv_handling())
    }

    /// Builds the SUV with explicit handling, e.g. a parsed `rancherxl` row.
    pub fn suv_with_handling(pos: Vec3, yaw: f32, handling: HandlingConfig) -> Self {
        let mut v = FourWheelVehicle::new(handling);
        v.position = Vec3::new(pos.x, pos.y, pos.z);
        v.rotation = Quat::from_axis_angle(Vec3::UP, yaw);

        Self {
            vehicle: v,
            yaw,
            model: "rancherxl",
            health: 1000.0,
            max_health: 1000.0,
            destroyed: false,
            throttle: 0.0,
            steer: 0.0,
            odometer: 0.0,
            smoke_timer: 0.0,
            impact_energy: 0.0,
            wheel_health: [WHEEL_MAX_HEALTH; 4],
            skids: SkidMarks::new(),
            last_skid: [None; 4],
            brake_light: 0.0,
            headlights_on: true,
        }
    }

    pub fn pos(&self) -> Vec3 {
        self.vehicle.position
    }

    pub fn speed(&self) -> f32 {
        let v = self.vehicle.linear_velocity;
        (v.x * v.x + v.z * v.z).sqrt()
    }

    pub fn speed_kmh(&self) -> f32 {
        self.speed() * 3.6
    }

    /// Applies throttle/steer from the player and steps the sim.
    pub fn drive(&mut self, dt: f32, throttle: f32, brake: f32, handbrake: bool, steer: f32, ground_y: f32) {
        if self.destroyed {
            self.update_brake_light(dt, false);
            self.vehicle.set_inputs(0.0, 1.0, true, 0.0);
            self.vehicle.update(dt, ground_y);
            self.emit_skids();
            self.update_wear(dt);
            return;
        }
        self.throttle = throttle;
        self.steer = steer;
        self.update_brake_light(dt, brake > 0.05 || handbrake);
        self.vehicle.set_inputs(throttle, brake, handbrake, steer);
        let before = self.vehicle.position;
        let vel_before = self.vehicle.linear_velocity;
        self.vehicle.update(dt, ground_y);
        let moved = (self.vehicle.position - before).length();
        self.odometer += moved;

        // Keep the yaw in sync with the physics rotation (yaw-only projection).
        let fwd = self.vehicle.forward_vector();
        self.yaw = fwd.x.atan2(fwd.z);

        // Damage comes from impacts, not from travelling fast. Only a violent
        // stop counts (a head-on hit), measured before the kerb helpers below
        // scrub velocity — otherwise rubbing a kerb at speed would wreck the
        // truck during the scripted escape.
        let decel = (vel_before.length() - self.vehicle.linear_velocity.length()) / dt.max(1e-4);
        let severity = (decel - IMPACT_THRESHOLD).max(0.0);
        let damage = impact_damage(severity);
        if damage > 0.0 {
            self.impact_energy = (self.impact_energy + severity / IMPACT_REFERENCE).clamp(0.0, 1.0);
            self.apply_damage(damage);
        }

        // Stay on the road: soft walls at the kerbs so the mission cannot be
        // failed by driving into a building during the scripted sequence.
        let p = &mut self.vehicle.position;
        let limit = ROAD_HALF_WIDTH - SUV_HALF_WIDTH * 0.5;
        if p.x > limit {
            p.x = limit;
            self.vehicle.linear_velocity.x *= -0.2;
        } else if p.x < -limit {
            p.x = -limit;
            self.vehicle.linear_velocity.x *= -0.2;
        }
        if p.z < -372.0 {
            p.z = -372.0;
            self.vehicle.linear_velocity.z *= -0.1;
        }

        self.emit_skids();
        self.update_wear(dt);
    }

    pub fn damage(&mut self, amount: f32) {
        self.apply_damage(amount);
    }

    /// Applies health damage and spreads a share of it to the wheels.
    fn apply_damage(&mut self, amount: f32) {
        if self.destroyed || !amount.is_finite() || amount <= 0.0 {
            return;
        }
        self.health = (self.health - amount).max(0.0);
        if self.health <= 0.0 {
            self.destroyed = true;
        }
        let wheel_damage = amount * WHEEL_DAMAGE_SHARE;
        for health in &mut self.wheel_health {
            *health = (*health - wheel_damage).max(0.0);
        }
    }

    /// Damages one wheel independently of the body. Returns true when the
    /// wheel is (now) detached. The physics wheel is left untouched.
    pub fn damage_wheel(&mut self, index: usize, amount: f32) -> bool {
        let Some(health) = self.wheel_health.get_mut(index) else {
            return false;
        };
        if amount.is_finite() && amount > 0.0 {
            *health = (*health - amount).max(0.0);
        }
        *health <= 0.0
    }

    /// Visual state of wheel `index`, including the detached pose.
    pub fn wheel_visual(&self, index: usize) -> WheelVisual {
        let health = self.wheel_health.get(index).copied().unwrap_or(0.0);
        let grounded = self
            .vehicle
            .wheels
            .get(index)
            .is_some_and(|w| w.is_grounded);
        WheelVisual::from_state(health, index, grounded)
    }

    pub fn wheel_detached(&self, index: usize) -> bool {
        self.wheel_health
            .get(index)
            .is_some_and(|h| *h <= 0.0)
    }

    /// The physics wheel behind the visual state. Detaching the mesh never
    /// removes it from the simulation.
    pub fn physics_wheel(&self, index: usize) -> Option<&WheelState> {
        self.vehicle.wheels.get(index)
    }

    /// Damage-derived visual state for this frame.
    pub fn damage_state(&self) -> DamageState {
        DamageState::from_health(self.health, self.max_health, self.impact_energy)
    }

    /// Advances the smoke clock while the car is damaged.
    fn update_wear(&mut self, dt: f32) {
        if self.damage_state().smoke > 0.0 {
            self.smoke_timer += dt.max(0.0);
        } else {
            self.smoke_timer = 0.0;
        }
    }

    /// Lays skid segments for every grounded wheel that is sliding hard.
    fn emit_skids(&mut self) {
        for (i, wheel) in self.vehicle.wheels.iter().enumerate() {
            if wheel.is_grounded && wheel.skid_intensity > SKID_SLIP_THRESHOLD {
                let point = Vec3::new(wheel.contact_point.x, 0.02, wheel.contact_point.z);
                match self.last_skid[i] {
                    Some(prev) if dist_xz(prev, point) >= SKID_MIN_STEP => {
                        self.skids.push(SkidSegment::new(prev, point, wheel.skid_intensity));
                        self.last_skid[i] = Some(point);
                    }
                    Some(_) => {}
                    None => self.last_skid[i] = Some(point),
                }
            } else {
                self.last_skid[i] = None;
            }
        }
    }

    /// Camera / actor anchor: the driver's seat.
    pub fn driver_seat(&self) -> Vec3 {
        self.pos() + Vec3::new(0.0, 0.35, 0.0)
    }

    /// Eases the brake light on quickly when braking and off more slowly.
    fn update_brake_light(&mut self, dt: f32, braking: bool) {
        let target = if braking { 1.0 } else { 0.0 };
        let rate = if braking { 18.0 } else { 6.0 };
        self.brake_light += (target - self.brake_light) * (dt * rate).min(1.0);
        self.brake_light = self.brake_light.clamp(0.0, 1.0);
    }

    pub fn build(&self, out: &mut MeshBuf, assets: Option<&crate::assets::AssetLibrary>) {
        let p = self.pos();
        let damage = self.damage_state();
        let tint = damage.body_tint();
        // The physics position is the chassis centre; the mesh origin is at the
        // wheel contact plane, so lift it by the ride height.
        let anchor = Vec3::new(p.x, 0.0, p.z);
        let first = out.verts.len();
        let mut procedural = true;
        if let Some(lib) = assets {
            let model = lib.model(self.model);
            procedural = model.procedural;
            model.append(out, anchor, self.yaw, 1.0, tint);
        } else {
            let mesh = crate::geom::build_fallback_suv(Vec4::new(0.16, 0.20, 0.26, 1.0));
            out.append_transformed(
                &mesh,
                &ow_math::Mat4::IDENTITY
                    .translate(anchor)
                    .rotate(Quat::from_axis_angle(Vec3::UP, self.yaw)),
                tint,
            );
        }
        self.apply_dents(&mut out.verts[first..], anchor);
        self.append_damage(out, anchor);
        self.append_lights(out, anchor);
        // Real models carry their wheels, but a detached wheel still needs a
        // mesh of its own, so the overlay runs for every model.
        self.append_wheels(out, anchor, procedural);
        self.append_skids(out);
    }

    /// Crumples body panels inwards. The displacement is deterministic per
    /// position (shared corners stay welded) and scales with damage and impact.
    fn apply_dents(&self, verts: &mut [Vertex], anchor: Vec3) {
        let state = self.damage_state();
        if state.dent <= 0.0 {
            return;
        }
        let center = anchor + Vec3::new(0.0, 0.85, 0.0);
        let depth = MAX_DENT_DEPTH * state.dent;
        for v in verts.iter_mut() {
            if v.position.y < DENT_MIN_HEIGHT {
                continue;
            }
            let radial = (v.position - center).normalize();
            let noise = dent_noise(v.position);
            let amount = if noise >= 0.0 { noise } else { noise * 0.35 };
            v.position -= radial * (depth * amount);
        }
    }

    /// Cracked glass, smoke and fire/sparks, all driven by [`DamageState`].
    fn append_damage(&self, out: &mut MeshBuf, anchor: Vec3) {
        let state = self.damage_state();
        self.append_cracked_glass(out, anchor, state);
        self.append_smoke(out, anchor, state);
        self.append_fire(out, anchor, state);
    }

    /// Overlays the cabin glass with a frosted tint and a deterministic crack
    /// pattern once the car has taken enough damage.
    fn append_cracked_glass(&self, out: &mut MeshBuf, anchor: Vec3, state: DamageState) {
        if state.glass <= 0.0 {
            return;
        }
        let rotation = Quat::from_axis_angle(Vec3::UP, self.yaw);
        let place = |local: Vec3| anchor + rotation.rotate_vector(local);
        let tint = glass_tint(state.glass);

        // Windscreen, rear window and both side windows.
        out.oriented_box(
            place(Vec3::new(0.0, 1.12, 1.66)),
            Vec3::new(0.84, 0.20, 0.012),
            rotation,
            tint,
            1.0,
        );
        out.oriented_box(
            place(Vec3::new(0.0, 1.12, -1.38)),
            Vec3::new(0.84, 0.18, 0.012),
            rotation,
            tint,
            1.0,
        );
        for side in [-1.0f32, 1.0] {
            out.oriented_box(
                place(Vec3::new(side * 0.935, 1.14, 0.2)),
                Vec3::new(0.012, 0.16, 1.26),
                rotation,
                tint,
                1.0,
            );
        }

        // Radial cracks across the windscreen: more and longer as it breaks.
        let crack_color = Vec4::new(0.75, 0.80, 0.84, 1.0);
        for k in 0..glass_cracks(state.glass) {
            let angle = k as f32 * 2.399_963; // golden angle spreads them out
            let len = 0.18 + 0.42 * (k as f32 * 0.618_034 + state.glass).fract();
            let dir = Vec3::new(angle.cos(), angle.sin(), 0.0);
            let center = Vec3::new(0.0, 1.12, 1.675) + dir * (len * 0.5);
            out.oriented_box(
                place(center),
                Vec3::new(len * 0.5, 0.006, 0.004),
                rotation * Quat::from_axis_angle(Vec3::FORWARD, angle),
                crack_color,
                1.0,
            );
        }
    }

    /// Grey puffs rising off the engine bay; the puff count and size grow with
    /// the smoke level and animate from [`Car::smoke_timer`].
    fn append_smoke(&self, out: &mut MeshBuf, anchor: Vec3, state: DamageState) {
        if state.smoke <= 0.0 {
            return;
        }
        let rotation = Quat::from_axis_angle(Vec3::UP, self.yaw);
        let puffs = 3 + (state.smoke * 5.0) as usize;
        for i in 0..puffs {
            let phase = (self.smoke_timer * 0.55 + i as f32 * 0.23).fract();
            let local = Vec3::new(
                (i as f32 * 1.7).sin() * (0.12 + 0.10 * phase),
                1.22 + phase * 1.9,
                1.15 - phase * 1.1,
            );
            let size = 0.09 + phase * 0.22;
            let shade = 0.30 + phase * 0.20;
            out.oriented_box(
                anchor + rotation.rotate_vector(local),
                Vec3::splat(size * 0.6),
                rotation * Quat::from_axis_angle(Vec3::UP, phase * 5.0),
                Vec4::new(shade, shade, shade * 1.04, 1.0),
                1.0,
            );
        }
    }

    /// Engine-bay flames and sparks once the car is at critical health.
    fn append_fire(&self, out: &mut MeshBuf, anchor: Vec3, state: DamageState) {
        if state.fire <= 0.0 {
            return;
        }
        let rotation = Quat::from_axis_angle(Vec3::UP, self.yaw);
        let t = self.smoke_timer * 9.0;
        for i in 0..3 {
            let flicker = (t + i as f32 * 2.1).sin() * 0.5 + 0.5;
            let height = (0.16 + 0.36 * flicker) * state.fire;
            let local = Vec3::new((i as f32 - 1.0) * 0.24, 0.92 + height * 0.5, 1.22);
            out.oriented_box(
                anchor + rotation.rotate_vector(local),
                Vec3::new(0.10, height, 0.10),
                rotation,
                Vec4::new(1.2, 0.30 + 0.45 * flicker, 0.04, 1.0),
                1.0,
            );
        }
        let sparks = 2 + (state.fire * 6.0) as usize;
        for i in 0..sparks {
            let phase = (t * 0.7 + i as f32 * 0.37).fract();
            let local = Vec3::new(
                (i as f32 * 2.3).sin() * (0.35 + 0.4 * phase),
                0.95 + phase * 0.9,
                1.25 - phase * 1.8,
            );
            out.aabb(
                anchor + rotation.rotate_vector(local),
                Vec3::new(0.018, 0.018, 0.07),
                Vec4::new(2.2, 1.1, 0.25, 1.0),
                1.0,
            );
        }
    }

    /// Draws the buffered skid marks; the buffer is reused every frame.
    fn append_skids(&self, out: &mut MeshBuf) {
        self.skids.append_to(out);
    }

    /// Wheel placement of the procedural silhouettes:
    /// (half track, wheelbase, axle height, radius).
    fn wheel_setup(&self) -> (f32, f32, f32, f32) {
        match self.model {
            "policeold1" | "policeold2" => (0.92, 1.45, 0.36, 0.36),
            _ => (1.0, 1.45, 0.42, 0.42),
        }
    }

    /// Draws one steerable, rolling wheel per corner over the baked wheels of
    /// the procedural car. With `overlay_attached` false (real models), only
    /// wheels that have been torn off are drawn.
    fn append_wheels(&self, out: &mut MeshBuf, anchor: Vec3, overlay_attached: bool) {
        let (half_track, wheelbase, axle_height, radius) = self.wheel_setup();
        // Slightly larger than the baked silhouette wheel so the overlay
        // covers it instead of z-fighting with it.
        let draw_radius = radius + 0.02;
        // Rolling angle from distance travelled (the axle points along +X and
        // +Z is forward, so rolling forward is a positive rotation about X).
        let spin = self.odometer / radius.max(0.05);
        let steer = self.steer.clamp(-1.0, 1.0) * 0.5;
        let tyre = Vec4::new(0.045, 0.045, 0.05, 1.0);
        let hub = Vec4::new(0.42, 0.43, 0.46, 1.0);
        let spoke = Vec4::new(0.16, 0.16, 0.18, 1.0);
        let body_rotation = Quat::from_axis_angle(Vec3::UP, self.yaw);

        for (index, (side, along)) in [
            (-1.0f32, 1.0f32),
            (1.0, 1.0),
            (-1.0, -1.0),
            (1.0, -1.0),
        ]
        .into_iter()
        .enumerate()
        {
            let visual = self.wheel_visual(index);
            if !overlay_attached && visual.attached {
                continue;
            }
            let front = along > 0.0;
            let wheel_yaw = self.yaw + if front { steer } else { 0.0 } + visual.yaw;
            let mut center = anchor
                + body_rotation.rotate_vector(Vec3::new(
                    side * half_track,
                    axle_height,
                    along * wheelbase,
                ));
            if !visual.attached {
                center += body_rotation.rotate_vector(visual.offset);
            }

            let mut wheel = MeshBuf::new();
            wheel.cylinder(
                Vec3::new(-0.12, 0.0, 0.0),
                Vec3::new(0.12, 0.0, 0.0),
                draw_radius,
                draw_radius,
                12,
                tyre,
            );
            wheel.disc(Vec3::new(0.125, 0.0, 0.0), Vec3::RIGHT, draw_radius * 0.5, 8, hub);
            wheel.disc(Vec3::new(-0.125, 0.0, 0.0), Vec3::LEFT, draw_radius * 0.5, 8, hub);
            // Two crossed spokes make the rolling rotation visible.
            wheel.aabb(
                Vec3::new(0.135, 0.0, 0.0),
                Vec3::new(0.012, draw_radius * 0.72, 0.04),
                spoke,
                1.0,
            );
            wheel.aabb(
                Vec3::new(0.135, 0.0, 0.0),
                Vec3::new(0.012, 0.04, draw_radius * 0.72),
                spoke,
                1.0,
            );

            let transform = ow_math::Mat4::IDENTITY
                .translate(center)
                .rotate(Quat::from_axis_angle(Vec3::UP, wheel_yaw))
                .rotate(Quat::from_axis_angle(Vec3::RIGHT, spin))
                .rotate(Quat::from_axis_angle(Vec3::FORWARD, visual.roll));
            out.append_transformed(&wheel, &transform, Vec4::ONE);
        }
    }

    /// Brake lights (brightening with [`Car::brake_light`]) and, at night,
    /// headlamps plus a ground light pool.
    ///
    /// The opaque actor buffer has no additive blending, so the headlight beam
    /// is projected onto the road as a few fading bands instead of a
    /// translucent cone.
    fn append_lights(&self, out: &mut MeshBuf, anchor: Vec3) {
        let rotation = Quat::from_axis_angle(Vec3::UP, self.yaw);
        let place = |local: Vec3| anchor + rotation.rotate_vector(local);
        let brake = self.brake_light.clamp(0.0, 1.0);

        let lens = Vec4::new(
            0.35 + 2.2 * brake,
            0.02 + 0.06 * brake,
            0.015 + 0.03 * brake,
            1.0,
        );
        for side in [-1.0f32, 1.0] {
            // Housing, then a wider halo behind the lens and the lens itself.
            out.oriented_box(
                place(Vec3::new(side * 0.62, 0.72, -2.30)),
                Vec3::new(0.18, 0.10, 0.05),
                rotation,
                Vec4::new(0.10, 0.015, 0.015, 1.0),
                1.0,
            );
            if brake > 0.01 {
                out.oriented_box(
                    place(Vec3::new(side * 0.62, 0.72, -2.36)),
                    Vec3::new(0.26, 0.15, 0.01),
                    rotation,
                    Vec4::new(0.9 * brake, 0.04 * brake, 0.02 * brake, 1.0),
                    1.0,
                );
            }
            out.oriented_box(
                place(Vec3::new(side * 0.62, 0.72, -2.38)),
                Vec3::new(0.15, 0.08, 0.02),
                rotation,
                lens,
                1.0,
            );
        }

        if !self.headlights_on {
            return;
        }
        for side in [-1.0f32, 1.0] {
            out.oriented_box(
                place(Vec3::new(side * 0.62, 0.72, 2.36)),
                Vec3::new(0.16, 0.09, 0.03),
                rotation,
                Vec4::new(2.4, 2.2, 1.7, 1.0),
                1.0,
            );
        }
        // (near z, far z, near half width, far half width, colour)
        let bands = [
            (2.6f32, 9.0f32, 1.5f32, 3.6f32, Vec4::new(0.85, 0.82, 0.62, 1.0)),
            (9.0, 15.0, 3.6, 5.4, Vec4::new(0.55, 0.53, 0.42, 1.0)),
            (15.0, 20.0, 5.4, 7.2, Vec4::new(0.32, 0.31, 0.26, 1.0)),
        ];
        for (near, far, near_half, far_half, color) in bands {
            let y = 0.035f32;
            let a = place(Vec3::new(-near_half, y, near));
            let b = place(Vec3::new(near_half, y, near));
            let c = place(Vec3::new(far_half, y, far));
            let d = place(Vec3::new(-far_half, y, far));
            out.quad_uv(a, d, c, b, Vec3::UP, Vec2::ZERO, Vec2::ONE, color);
        }
    }
}

// ---------------------------------------------------------------------------
// Pursuit cruisers
// ---------------------------------------------------------------------------

pub struct PursuitCar {
    pub car: Car,
    pub path: Vec<Vec3>,
    pub index: usize,
    /// Lateral offset from the path so the cruisers do not stack.
    pub lane: f32,
    pub siren_phase: f32,
    pub wrecked: bool,
}

impl PursuitCar {
    pub fn new(pos: Vec3, yaw: f32, path: Vec<Vec3>, lane: f32) -> Self {
        let mut car = Car::suv(pos, yaw);
        car.model = "policeold1";
        car.health = 320.0;
        car.max_health = 320.0;
        Self {
            car,
            path,
            index: 1,
            lane,
            siren_phase: lane,
            wrecked: false,
        }
    }

    /// Pure pursuit: aim at a lookahead point on the path.
    pub fn update(&mut self, dt: f32, target: Vec3, target_speed: f32, ground_y: f32) {
        if self.wrecked {
            self.car.drive(dt, 0.0, 1.0, true, 0.0, ground_y);
            return;
        }

        // Advance along the path.
        while self.index + 1 < self.path.len()
            && dist_xz(self.car.pos(), self.path[self.index]) < 9.0
        {
            self.index += 1;
        }
        let aim = if self.index < self.path.len() {
            self.path[self.index]
        } else {
            target
        };
        let aim = aim + Vec3::new(self.lane, 0.0, 0.0);

        let to = Vec3::new(aim.x - self.car.pos().x, 0.0, aim.z - self.car.pos().z);
        let desired_yaw = to.x.atan2(to.z);
        let err = crate::camera::wrap_angle(desired_yaw - self.car.yaw);
        let steer = (err * 2.6).clamp(-1.0, 1.0);

        // Throttle by speed error.
        let speed = self.car.speed();
        let want = target_speed + (dist_xz(self.car.pos(), target) * 0.02).min(6.0);
        let throttle = ((want - speed) * 0.35).clamp(0.0, 1.0);
        let brake = if speed > want + 3.0 { 0.55 } else { 0.0 };

        self.car.drive(dt, throttle, brake, false, steer, ground_y);
        self.siren_phase += dt * 6.0;
    }

    pub fn build(&self, out: &mut MeshBuf, assets: Option<&crate::assets::AssetLibrary>) {
        self.car.build(out, assets);
    }

    /// Pulsing red/blue light bar colour.
    pub fn siren_color(&self) -> Vec4 {
        if self.wrecked {
            return Vec4::new(0.0, 0.0, 0.0, 0.0);
        }
        let p = self.siren_phase.sin();
        if p >= 0.0 {
            Vec4::new(0.95, 0.10, 0.10, 1.0)
        } else {
            Vec4::new(0.10, 0.25, 0.95, 1.0)
        }
    }
}

// ---------------------------------------------------------------------------
// Train
// ---------------------------------------------------------------------------

pub struct Train {
    pub pos: Vec3,
    pub yaw: f32,
    pub speed: f32,
    /// Distance travelled since spawn.
    pub travelled: f32,
    pub horn_played: bool,
    mesh: MeshBuf,
}

impl Train {
    pub fn new() -> Self {
        Self {
            // Runs along +X at the crossing, starting off to the west.
            pos: Vec3::new(-230.0, 0.0, crate::level::TRAIN_CROSSING_Z),
            yaw: std::f32::consts::FRAC_PI_2,
            speed: 0.0,
            travelled: 0.0,
            horn_played: false,
            mesh: build_train_mesh(),
        }
    }

    pub fn start(&mut self, speed: f32) {
        self.speed = speed.max(1.0);
    }

    pub fn update(&mut self, dt: f32) {
        let step = self.speed * dt;
        self.travelled += step;
        self.pos.x += step;
    }

    /// True when the locomotive is within `r` of `p` on the X axis.
    pub fn near(&self, p: Vec3, r: f32) -> bool {
        (self.pos.x + 14.0 - p.x).abs() < r && (self.pos.z - p.z).abs() < 6.0
    }

    pub fn build(&self, out: &mut MeshBuf) {
        let mat = ow_math::Mat4::IDENTITY
            .translate(self.pos)
            .rotate(Quat::from_axis_angle(Vec3::UP, self.yaw));
        out.append_transformed(&self.mesh, &mat, Vec4::ONE);
    }
}

impl Default for Train {
    fn default() -> Self {
        Self::new()
    }
}

impl Car {
    pub fn is_player_inside(&self, feet: Vec3) -> bool {
        dist_xz(feet, self.pos()) < 2.4
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bounds(mesh: &MeshBuf) -> (Vec3, Vec3) {
        let mut min = Vec3::splat(f32::MAX);
        let mut max = Vec3::splat(f32::MIN);
        for v in &mesh.verts {
            min = Vec3::new(
                min.x.min(v.position.x),
                min.y.min(v.position.y),
                min.z.min(v.position.z),
            );
            max = Vec3::new(
                max.x.max(v.position.x),
                max.y.max(v.position.y),
                max.z.max(v.position.z),
            );
        }
        (min, max)
    }

    #[test]
    fn brake_light_ramps_with_braking_and_decays_after() {
        let mut car = Car::suv(Vec3::ZERO, 0.0);
        for _ in 0..10 {
            car.drive(1.0 / 60.0, 0.0, 1.0, false, 0.0, 0.0);
        }
        assert!(car.brake_light > 0.8, "brake light did not light up: {}", car.brake_light);

        for _ in 0..60 {
            car.drive(1.0 / 60.0, 0.0, 0.0, false, 0.0, 0.0);
        }
        assert!(car.brake_light < 0.1, "brake light did not fade: {}", car.brake_light);
    }

    #[test]
    fn wheels_steer_and_roll_with_the_car() {
        let mut car = Car::suv(Vec3::ZERO, 0.0);
        car.odometer = 5.0;

        let mut straight = MeshBuf::new();
        car.append_wheels(&mut straight, Vec3::ZERO, true);
        assert!(!straight.indices.is_empty());
        let (min, max) = bounds(&straight);
        assert!(min.x < -1.0 && max.x > 1.0, "wheels must span both sides");
        assert!(min.z < -1.0 && max.z > 1.0, "wheels must span both axles");

        car.steer = 1.0;
        let mut steered = MeshBuf::new();
        car.append_wheels(&mut steered, Vec3::ZERO, true);
        assert_ne!(straight.verts, steered.verts, "steering must move the front wheels");

        car.steer = 0.0;
        car.odometer = 6.0;
        let mut rolled = MeshBuf::new();
        car.append_wheels(&mut rolled, Vec3::ZERO, true);
        assert_ne!(
            straight.verts, rolled.verts,
            "rolling must rotate the wheel spokes"
        );
    }

    #[test]
    fn brake_lights_brighten_with_brake_intensity() {
        let mut car = Car::suv(Vec3::ZERO, 0.0);
        // Isolate the tail lights from the headlamp geometry.
        car.headlights_on = false;
        let max_red = |mesh: &MeshBuf| {
            mesh.verts
                .iter()
                .map(|v| v.color.x)
                .fold(0.0f32, f32::max)
        };

        car.brake_light = 0.0;
        let mut off = MeshBuf::new();
        car.append_lights(&mut off, Vec3::ZERO);

        car.brake_light = 1.0;
        let mut on = MeshBuf::new();
        car.append_lights(&mut on, Vec3::ZERO);

        assert!(
            max_red(&on) > max_red(&off) + 1.0,
            "braking should make the lens much brighter"
        );
    }

    #[test]
    fn headlights_only_build_when_on() {
        let mut car = Car::suv(Vec3::ZERO, 0.0);

        car.headlights_on = false;
        let mut off = MeshBuf::new();
        car.append_lights(&mut off, Vec3::ZERO);

        car.headlights_on = true;
        let mut on = MeshBuf::new();
        car.append_lights(&mut on, Vec3::ZERO);

        assert!(on.indices.len() > off.indices.len());
        let (_, max) = bounds(&on);
        assert!(max.z > 15.0, "the light pool should reach ahead of the car");
    }

    #[test]
    fn impact_damage_clamps() {
        assert_eq!(impact_damage(0.0), 0.0);
        assert_eq!(impact_damage(-10.0), 0.0);
        assert_eq!(impact_damage(f32::NAN), 0.0);
        assert_eq!(impact_damage(f32::INFINITY), 0.0);
        assert!((impact_damage(10.0) - 16.0).abs() < 1e-4);
        assert_eq!(impact_damage(1.0e9), MAX_IMPACT_DAMAGE);
        assert!(impact_damage(50.0) <= impact_damage(100.0));
    }

    #[test]
    fn smoke_starts_at_the_wear_threshold() {
        let max = 1000.0;
        let pristine = DamageState::from_health(max, max, 0.0);
        assert_eq!(pristine, DamageState::PRISTINE);
        assert!(!pristine.is_smoking());

        let edge = DamageState::from_health(max * (1.0 - SMOKE_WEAR_THRESHOLD), max, 0.0);
        assert_eq!(edge.smoke, 0.0, "smoke starts strictly below the health threshold");

        let half = DamageState::from_health(max * 0.5, max, 0.0);
        assert!(!half.is_smoking(), "50% health is still below the smoke threshold");
        assert!(!half.is_burning(), "50% health must not burn");

        let smoking = DamageState::from_health(max * 0.3, max, 0.0);
        assert!(smoking.is_smoking(), "30% health should smoke");
        assert!(!smoking.is_burning(), "fire needs critical health");

        let wreck = DamageState::from_health(0.0, max, 0.0);
        assert_eq!(wreck.wear, 1.0);
        assert_eq!(wreck.smoke, 1.0);
        assert!(wreck.is_burning());
        assert!(wreck.fire > half.fire);
    }

    #[test]
    fn impact_energy_deepens_dents() {
        let soft = DamageState::from_health(500.0, 1000.0, 0.0);
        let hard = DamageState::from_health(500.0, 1000.0, 1.0);
        assert!(hard.dent > soft.dent);
        assert_eq!(hard.wear, soft.wear);
        assert_eq!(hard.smoke, soft.smoke);
        // Out-of-range impact is clamped, not propagated as NaN.
        let wild = DamageState::from_health(500.0, 1000.0, f32::NAN);
        assert_eq!(wild.dent, soft.dent);
    }

    #[test]
    fn glass_cracks_grow_with_damage() {
        assert_eq!(glass_cracks(0.0), 0);
        assert_eq!(glass_cracks(f32::NAN), 0);
        assert!(glass_cracks(0.5) > glass_cracks(0.1));
        assert_eq!(glass_cracks(1.0), 8);
        assert!(glass_tint(1.0).x > glass_tint(0.0).x);
    }

    #[test]
    fn wheel_detaches_when_its_health_is_gone() {
        let mut car = Car::suv(Vec3::ZERO, 0.0);
        assert!(car.wheel_visual(0).attached);
        assert_eq!(car.wheel_visual(0).offset, Vec3::ZERO);

        assert!(!car.damage_wheel(0, WHEEL_MAX_HEALTH * 0.5));
        assert!(car.wheel_visual(0).attached);

        assert!(car.damage_wheel(0, WHEEL_MAX_HEALTH));
        let detached = car.wheel_visual(0);
        assert!(!detached.attached);
        assert_ne!(detached.offset, Vec3::ZERO);
        assert!((detached.roll - std::f32::consts::FRAC_PI_2).abs() < 1e-6);

        // The physics wheel is still there and still simulated.
        assert_eq!(car.vehicle.wheels.len(), 4);
        let physics = car.physics_wheel(0).expect("physics wheel must remain");
        assert_eq!(
            physics.corner,
            ow_gameplay::handling::WheelCorner::FrontLeft
        );

        // Detached wheels are thrown to opposite sides.
        car.wheel_health = [0.0; 4];
        assert!(car.wheel_visual(1).offset.x > 0.0);
        assert!(car.wheel_visual(0).offset.x < 0.0);
    }

    #[test]
    fn skid_ring_buffer_evicts_the_oldest() {
        let mut marks = SkidMarks::new();
        assert!(marks.is_empty());
        assert_eq!(marks.capacity(), SKID_CAPACITY);

        for i in 0..SKID_CAPACITY + 5 {
            let x = i as f32;
            marks.push(SkidSegment::new(
                Vec3::new(x, 0.0, 0.0),
                Vec3::new(x, 0.0, 1.0),
                1.0,
            ));
        }
        assert_eq!(marks.len(), SKID_CAPACITY);
        assert_eq!(marks.iter().next().unwrap().from.x, 5.0);
        assert_eq!(
            marks.iter().last().unwrap().from.x,
            (SKID_CAPACITY + 4) as f32
        );

        let mut mesh = MeshBuf::new();
        marks.append_to(&mut mesh);
        assert_eq!(mesh.verts.len(), SKID_CAPACITY * 4);
        assert_eq!(mesh.indices.len(), SKID_CAPACITY * 6);

        marks.clear();
        assert!(marks.is_empty());
    }

    #[test]
    fn skid_marks_are_emitted_only_on_high_slip() {
        let mut car = Car::suv(Vec3::ZERO, 0.0);
        car.vehicle.wheels[2].is_grounded = true;
        car.vehicle.wheels[2].skid_intensity = 0.2;
        car.vehicle.wheels[2].contact_point = Vec3::ZERO;
        car.emit_skids();
        assert!(car.skids.is_empty(), "low slip must not mark the road");

        car.vehicle.wheels[2].skid_intensity = 0.9;
        car.emit_skids(); // first sample only anchors the trail
        car.vehicle.wheels[2].contact_point = Vec3::new(0.0, 0.0, 0.5);
        car.emit_skids();
        assert_eq!(car.skids.len(), 1, "a sliding wheel leaves a segment");

        car.vehicle.wheels[2].skid_intensity = 0.0;
        car.emit_skids();
        car.vehicle.wheels[2].skid_intensity = 0.9;
        car.vehicle.wheels[2].contact_point = Vec3::new(0.0, 0.0, 1.0);
        car.emit_skids();
        assert_eq!(car.skids.len(), 1, "releasing the skid breaks the trail");
    }

    #[test]
    fn dents_scale_with_damage_and_leave_low_geometry_alone() {
        let mut car = Car::suv(Vec3::ZERO, 0.0);
        let mut mesh = MeshBuf::new();
        mesh.aabb(
            Vec3::new(0.0, 1.1, 0.0),
            Vec3::new(0.8, 0.25, 1.8),
            Vec4::ONE,
            1.0,
        );
        mesh.aabb(
            Vec3::new(0.0, 0.2, 0.0),
            Vec3::new(0.9, 0.1, 1.8),
            Vec4::ONE,
            1.0,
        );

        let pristine = mesh.verts.clone();
        car.apply_dents(&mut mesh.verts, Vec3::ZERO);
        assert_eq!(mesh.verts, pristine, "a pristine car must not be dented");

        car.health = car.max_health * 0.25;
        car.impact_energy = 1.0;
        car.apply_dents(&mut mesh.verts, Vec3::ZERO);
        assert_ne!(mesh.verts, pristine);
        for (before, after) in pristine.iter().zip(&mesh.verts) {
            if before.position.y < DENT_MIN_HEIGHT {
                assert_eq!(before.position, after.position, "wheels and skirts stay put");
            }
        }

        // Deterministic: the same state crumples the same way every frame.
        let mut again = pristine.clone();
        car.apply_dents(&mut again, Vec3::ZERO);
        assert_eq!(again, mesh.verts);
    }

    #[test]
    fn damage_overlays_appear_as_health_drops() {
        let mut car = Car::suv(Vec3::ZERO, 0.0);
        let mut clean = MeshBuf::new();
        car.append_damage(&mut clean, Vec3::ZERO);
        assert!(clean.is_empty());

        car.health = car.max_health * 0.15;
        car.smoke_timer = 0.7;
        let mut wrecked = MeshBuf::new();
        car.append_damage(&mut wrecked, Vec3::ZERO);
        assert!(!wrecked.is_empty());
        assert!(
            wrecked.verts.len() > 32,
            "critical damage should add flames and sparks"
        );
    }
}
