//! Vehicles: the getaway SUV, pursuit cruisers and the train.
//!
//! Driving uses `ow_gameplay::FourWheelVehicle` for the sim, driven on the flat
//! street at y=0 (the level deliberately keeps the escape road level). Pursuit
//! cars use pure-pursuit along the getaway path; the train is a kinematic prop
//! that the mission script animates during the finale.

use ow_gameplay::handling::{
    ChassisGeometry, DrivetrainType, FourWheelVehicle, HandlingConfig, WheelState,
};
use ow_math::{Quat, Vec2, Vec3, Vec4};
use ow_render::mesh::Vertex;

use crate::collision::dist_xz;
use crate::geom::MeshBuf;
use crate::level::{build_train_mesh, ROAD_HALF_WIDTH};

/// The procedural SUV silhouette shared by every fallback (asset-less) car.
///
/// [`crate::geom::build_fallback_suv`] builds a whole body from a paint colour,
/// and that colour is the only input that varies, so rebuilding it per car per
/// frame was pure steady-state allocation. Damage tints and dents are applied to
/// the *copied* vertices in [`Car::build`], so the shared template is never
/// mutated and no car can observe another's damage.
fn fallback_suv_body() -> &'static MeshBuf {
    static BODY: std::sync::OnceLock<MeshBuf> = std::sync::OnceLock::new();
    BODY.get_or_init(|| crate::geom::build_fallback_suv(Vec4::new(0.16, 0.20, 0.26, 1.0)))
}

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

/// Non-finite pedals are released; finite ones are clamped like the sim does.
fn sanitize_pedal(value: f32) -> f32 {
    if value.is_finite() {
        value.clamp(0.0, 1.0)
    } else {
        0.0
    }
}

/// Non-finite steering is centred; finite values are clamped to full lock.
fn sanitize_steer(value: f32) -> f32 {
    if value.is_finite() {
        value.clamp(-1.0, 1.0)
    } else {
        0.0
    }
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
    /// Remaining body health; reaching zero latches [`Car::destroyed`].
    pub health: f32,
    pub max_health: f32,
    /// One-way wreck latch: a destroyed car ignores driver inputs and is held
    /// on the brake and handbrake (see [`Car::drive`]).
    pub destroyed: bool,
    /// Engine audio pitch 0..1.
    pub throttle: f32,
    pub steer: f32,
    /// Distance travelled, for wheel rotation and HUD.
    pub odometer: f64,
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
    /// Ground height under the car from the last [`Car::drive`], so overlays
    /// (the headlight pool) sit on the road instead of a fixed plane.
    pub ground_y: f32,
}

impl Car {
    /// Baseline handling for the getaway SUV when no `handling.dat` is loaded.
    pub fn suv_handling() -> HandlingConfig {
        Self::suv_handling_for(None)
    }

    /// Baseline handling for the getaway SUV, with the chassis estimated from
    /// `model`'s parsed bounds when one is available.
    ///
    /// The classic `handling.dat` table has no track / wheelbase / wheel-radius
    /// columns, so a row alone leaves the historical fixed chassis in place;
    /// the parsed mesh is the only in-engine source of the real dimensions. A
    /// procedural fallback model is not parsed geometry and keeps the default.
    pub fn suv_handling_for(model: Option<&crate::assets::ModelAsset>) -> HandlingConfig {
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
        Self::with_model_chassis(handling, model)
    }

    /// Lays a parsed model's chassis geometry over `handling`, unless the
    /// caller already supplied explicit geometry (a table variant that really
    /// carries it wins over the bounds estimate).
    ///
    /// Without a model the config is returned untouched, so the default
    /// handling path stays bit-identical.
    fn with_model_chassis(
        mut handling: HandlingConfig,
        model: Option<&crate::assets::ModelAsset>,
    ) -> HandlingConfig {
        let Some(model) = model else {
            return handling;
        };
        // The procedural fallback is engine-authored silhouette geometry, not
        // a parsed body: deriving from it would change the default path.
        if model.procedural {
            return handling;
        }
        if handling.chassis == ChassisGeometry::default() {
            handling.chassis =
                ChassisGeometry::from_model_bounds(model.bounds_min, model.bounds_max);
        }
        handling
    }

    pub fn suv(pos: Vec3, yaw: f32) -> Self {
        Self::suv_with_model(pos, yaw, Self::suv_handling(), None)
    }

    /// Builds the SUV with explicit handling, e.g. a parsed `rancherxl` row.
    pub fn suv_with_handling(pos: Vec3, yaw: f32, handling: HandlingConfig) -> Self {
        Self::suv_with_model(pos, yaw, handling, None)
    }

    /// Builds the SUV with explicit handling and, when the parsed model is
    /// available, chassis geometry estimated from its bounds so the simulated
    /// wheel mounts match the drawn mesh.
    pub fn suv_with_model(
        pos: Vec3,
        yaw: f32,
        handling: HandlingConfig,
        model: Option<&crate::assets::ModelAsset>,
    ) -> Self {
        let handling = Self::with_model_chassis(handling, model);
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
            ground_y: 0.0,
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
        // Hostile frames (negative, NaN, infinite) must not poison the state:
        // a zero step is a no-op for the sim and the light smoothing, while a
        // NaN ground height would leak into the suspension arms.
        let dt = if dt.is_finite() && dt > 0.0 { dt } else { 0.0 };
        let ground_y = if ground_y.is_finite() { ground_y } else { 0.0 };
        self.ground_y = ground_y;
        // `health` is the resource and `destroyed` its latch: a caller that
        // drained the public health without setting the flag still gets a
        // wreck on the next frame. The latch is one-way - a wreck is not
        // revived by writing health back.
        if self.health <= 0.0 {
            self.destroyed = true;
        }
        if self.destroyed {
            // A wreck keeps sliding on its own momentum: drop the driver
            // inputs, let the brake light fade, and keep the odometer honest
            // so the wheels roll instead of freezing at the crash angle.
            self.settle_wreck();
            self.update_brake_light(dt, false);
            let before = self.vehicle.position;
            self.vehicle.update(dt, ground_y);
            // The solver still rotates a wreck as it slides, and the kerb
            // bounds are just as load-bearing for it: run the same post-step
            // block as a live car instead of returning at the crash heading.
            self.settle_step();
            self.advance_travel(dt, before);
            self.emit_skids();
            self.update_wear(dt);
            return;
        }
        // Keep the public fields the overlays read in the same sanitised domain
        // as the sim's own inputs: a hostile pedal must not turn the wheel
        // transforms into NaN geometry.
        let throttle = sanitize_pedal(throttle);
        let brake = sanitize_pedal(brake);
        let steer = sanitize_steer(steer);
        self.throttle = throttle;
        self.steer = steer;
        self.update_brake_light(dt, brake > 0.05 || handbrake);
        // The prologue feeds its single reverse axis into `brake`, so the sim's
        // "brake + throttle at rest selects reverse" rule can never be reached
        // from the player. Once the car has stopped, holding that axis is a
        // reverse request: pass it as both pedals so the car backs up instead
        // of only staying pinned. Releasing it clears the selection again.
        let forward_speed = self
            .vehicle
            .linear_velocity
            .dot(&self.vehicle.forward_vector());
        let (drive_throttle, drive_brake) =
            if brake > 0.05 && throttle <= 0.0 && forward_speed <= 0.5 {
                (brake, brake)
            } else {
                (throttle, brake)
            };
        self.vehicle
            .set_inputs(drive_throttle, drive_brake, handbrake, steer);
        let before = self.vehicle.position;
        let vel_before = self.vehicle.linear_velocity;
        self.vehicle.update(dt, ground_y);

        // Damage comes from impacts, not from travelling fast. Only a violent
        // stop counts (a head-on hit), measured before the kerb helpers below
        // scrub velocity — otherwise rubbing a kerb at speed would wreck the
        // truck during the scripted escape. A zero-length frame has no
        // deceleration to measure (dividing by a floor would fabricate one).
        let decel = if dt > 0.0 {
            (vel_before.length() - self.vehicle.linear_velocity.length()) / dt
        } else {
            0.0
        };
        let severity = (decel - IMPACT_THRESHOLD).max(0.0);
        let damage = impact_damage(severity);
        if damage > 0.0 {
            self.impact_energy = (self.impact_energy + severity / IMPACT_REFERENCE).clamp(0.0, 1.0);
            self.apply_damage(damage);
        }

        self.settle_step();
        self.advance_travel(dt, before);
        self.emit_skids();
        self.update_wear(dt);
    }

    /// Adds the ground-plane distance the chassis kept over one step to the
    /// odometer.
    ///
    /// The odometer feeds wheel rotation and the HUD, so it counts the travel
    /// between the pre-step position and the settled one: movement discarded
    /// by [`Car::settle_step`]'s kerb clamp is not travel, a vertical drop does
    /// not roll a wheel, and a zero-length (hostile) frame moves nothing.
    fn advance_travel(&mut self, dt: f32, before: Vec3) {
        if dt <= 0.0 {
            return;
        }
        let moved = self.vehicle.position - before;
        self.advance_odometer(Vec2::new(moved.x, moved.z).length());
    }

    /// Puts the car into the wreck's input state: no driver inputs and the
    /// service brake plus handbrake held.
    ///
    /// Shared by the destruction transition (so the state is settled even when
    /// the car is never driven again, as at the train finale) and every later
    /// wreck frame. Idempotent.
    fn settle_wreck(&mut self) {
        self.throttle = 0.0;
        self.steer = 0.0;
        self.vehicle.set_inputs(0.0, 1.0, true, 0.0);
        // The reverse latch belongs to the driver: `set_inputs` alone leaves
        // it set for a zero-length frame, and a wreck is never reversing.
        self.vehicle.is_reversing = false;
        // The steer angle is normally rewritten by the next solver step; a
        // wreck that is never driven again would keep the crash angle.
        for wheel in &mut self.vehicle.wheels {
            if wheel.is_steering {
                wheel.steer_angle = 0.0;
            }
        }
    }

    /// Adds travelled distance to the odometer, ignoring a poisoned step and
    /// restarting from it if the public counter was poisoned directly.
    ///
    /// The step is an `f32` (a position delta); it is widened before the add
    /// so the `f64` odometer accumulates at its own precision.
    fn advance_odometer(&mut self, moved: f32) {
        if !moved.is_finite() {
            return;
        }
        let moved = f64::from(moved);
        self.odometer = if self.odometer.is_finite() {
            self.odometer + moved
        } else {
            moved
        };
    }

    /// Post-step sync shared by live cars and wrecks: project the solver's
    /// heading onto [`Car::yaw`] and keep the body inside the level bounds.
    fn settle_step(&mut self) {
        // Keep the yaw in sync with the physics rotation (yaw-only projection).
        // A poisoned solver result must not overwrite a good yaw with NaN.
        let fwd = self.vehicle.forward_vector();
        if fwd.x.is_finite() && fwd.z.is_finite() {
            self.yaw = fwd.x.atan2(fwd.z);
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
            // The crash inputs must not outlive the car: settle the wreck now
            // instead of waiting for a drive that may never come (the train
            // finale destroys the car and stops driving it).
            self.settle_wreck();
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
        // `destroyed` is the latch: a wreck always looks wrecked, even if a
        // caller wrote the public health field back afterwards.
        let health = if self.destroyed { 0.0 } else { self.health };
        DamageState::from_health(health, self.max_health, self.impact_energy)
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
                let point = Vec3::new(
                    wheel.contact_point.x,
                    self.ground_y + 0.02,
                    wheel.contact_point.z,
                );
                if !point.x.is_finite() || !point.z.is_finite() {
                    self.last_skid[i] = None;
                    continue;
                }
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
        // A hostile frame must not snap the light: negative time would move it
        // away from the target and NaN would collapse to a full step.
        let dt = if dt.is_finite() { dt.clamp(0.0, 0.25) } else { 0.0 };
        if !self.brake_light.is_finite() {
            self.brake_light = 0.0;
        }
        let target = if braking { 1.0 } else { 0.0 };
        let rate = if braking { 18.0 } else { 6.0 };
        self.brake_light += (target - self.brake_light) * (dt * rate).min(1.0);
        self.brake_light = self.brake_light.clamp(0.0, 1.0);
    }

    /// Whether the model drawn for this car is the procedural silhouette.
    /// Real GTA models carry their own wheels, lamps and light bar.
    pub fn is_procedural(&self, assets: Option<&crate::assets::AssetLibrary>) -> bool {
        assets.is_none_or(|lib| lib.model(self.model).procedural)
    }

    pub fn build(&self, out: &mut MeshBuf, assets: Option<&crate::assets::AssetLibrary>) {
        let p = self.pos();
        let damage = self.damage_state();
        let tint = damage.body_tint();
        // The physics position is the chassis centre; the mesh origin is at the
        // wheel contact plane, so anchor it on the ground the car last drove
        // on. `ground_y` is 0 on the flat escape road, but a raised or lowered
        // surface must carry the body, wheels and overlays with it.
        let anchor = Vec3::new(p.x, self.ground_y, p.z);
        let first = out.verts.len();
        let procedural = self.is_procedural(assets);
        if let Some(lib) = assets {
            lib.model(self.model).append(out, anchor, self.yaw, 1.0, tint);
        } else {
            let mesh = fallback_suv_body();
            out.append_transformed(
                mesh,
                &ow_math::Mat4::IDENTITY
                    .translate(anchor)
                    .rotate(Quat::from_axis_angle(Vec3::UP, self.yaw)),
                tint,
            );
        }
        self.apply_dents(&mut out.verts[first..], anchor);
        self.append_overlays(out, anchor, procedural);
        self.append_skids(out);
    }

    /// Damage, lamps and wheels that the procedural silhouette needs.
    ///
    /// The light overlay uses offsets tuned to the procedural body, so real
    /// models (which bake their lamps) skip it; a detached wheel still needs a
    /// mesh of its own, so the wheel overlay runs for every model.
    fn append_overlays(&self, out: &mut MeshBuf, anchor: Vec3, procedural: bool) {
        self.append_damage(out, anchor);
        if procedural {
            self.append_lights(out, anchor);
        }
        self.append_wheels(out, anchor, procedural);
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
        let timer = if self.smoke_timer.is_finite() {
            self.smoke_timer
        } else {
            0.0
        };
        let puffs = 3 + (state.smoke * 5.0) as usize;
        for i in 0..puffs {
            let phase = (timer * 0.55 + i as f32 * 0.23).fract();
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
        let t = if self.smoke_timer.is_finite() {
            self.smoke_timer * 9.0
        } else {
            0.0
        };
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

    /// Draws the wheels of the silhouette.
    ///
    /// Returns (half track, half wheelbase, axle height, spin radius, drawn
    /// radius).
    ///
    /// The wheel mesh cache is keyed by the drawn radius (see
    /// [`Car::wheel_mesh_cached`]), so a wheel always draws the mesh built for
    /// its own radius while each distinct size is still built once per process.
    /// `the_shared_wheel_cache_matches_its_own_key` pins that pairing.
    ///
    /// # Mounts follow the chassis
    ///
    /// When the car's [`ChassisGeometry`] is model-derived (anything but the
    /// historical default), the drawn track, wheelbase, axle height and radius
    /// are the simulation's own: the overlay wheels sit over the raycast
    /// contact patches, and the tire's bottom touches the contact-patch plane
    /// with no radius residual. For the parsed SUV that is a 2.005 m track /
    /// 2.902 m wheelbase and a 0.4145 m wheel against the simulation, versus
    /// the 2.00 m / 2.90 m silhouette and 0.42 m drawn radius before (a
    /// 0.0055 m, 1.3% gap), and 0.08 m (19%) with the historical fixed
    /// chassis.
    ///
    /// With no model geometry the historical silhouette numbers are kept
    /// exactly: they are deliberately wider than the default 1.70 m / 2.70 m
    /// chassis so the overlay covers the wheels baked into the procedural
    /// body, and the drawn tire is 0.02 m larger than the spin radius for the
    /// same reason.
    fn wheel_setup(&self) -> (f32, f32, f32, f32, f32) {
        let (silhouette_track, silhouette_wheelbase, axle_height, radius) = match self.model {
            "policeold1" | "policeold2" => (0.92, 1.45, 0.36, 0.36),
            _ => (1.0, 1.45, 0.42, 0.42),
        };
        let chassis = self.vehicle.handling.chassis;
        if chassis == ChassisGeometry::default() {
            return (
                silhouette_track,
                silhouette_wheelbase,
                axle_height,
                radius,
                radius + 0.02,
            );
        }
        (
            chassis.half_track(),
            chassis.half_wheelbase(),
            chassis.wheel_radius,
            chassis.wheel_radius,
            chassis.wheel_radius,
        )
    }

    /// Rolling angle of the wheels, wrapped to one turn so a long odometer
    /// does not eat the spoke precision.
    fn wheel_spin(&self, radius: f32) -> f32 {
        // A poisoned public field must not turn the spoke transform into NaN.
        if !self.odometer.is_finite() {
            return 0.0;
        }
        let radius = if radius.is_finite() && radius > 0.05 {
            radius
        } else {
            0.05
        };
        // The odometer is f64 so a long drive keeps its precision, and the
        // wheel angle is its only narrowing consumer: convert once, after the
        // wrap, never before it.
        let angle = (self.odometer / f64::from(radius)).rem_euclid(std::f64::consts::TAU);
        angle as f32
    }

    /// One wheel: a treaded cylinder closed on both sidewalls, hub caps and
    /// crossed spokes on each face so the roll reads from either side.
    fn wheel_mesh(draw_radius: f32) -> MeshBuf {
        let tyre = Vec4::new(0.045, 0.045, 0.05, 1.0);
        let hub = Vec4::new(0.42, 0.43, 0.46, 1.0);
        let spoke = Vec4::new(0.16, 0.16, 0.18, 1.0);
        let mut wheel = MeshBuf::new();
        wheel.cylinder(
            Vec3::new(-0.12, 0.0, 0.0),
            Vec3::new(0.12, 0.0, 0.0),
            draw_radius,
            draw_radius,
            12,
            tyre,
        );
        // Close the tread: the cylinder is open, so with backface culling on
        // you could see through the sidewall annulus into the wheel.
        wheel.disc(Vec3::new(0.12, 0.0, 0.0), Vec3::RIGHT, draw_radius, 12, tyre);
        wheel.disc(Vec3::new(-0.12, 0.0, 0.0), Vec3::LEFT, draw_radius, 12, tyre);
        wheel.disc(Vec3::new(0.125, 0.0, 0.0), Vec3::RIGHT, draw_radius * 0.5, 8, hub);
        wheel.disc(Vec3::new(-0.125, 0.0, 0.0), Vec3::LEFT, draw_radius * 0.5, 8, hub);
        // Two crossed spokes on both faces make the rolling rotation visible
        // from either side of the car.
        for face in [0.135f32, -0.135] {
            wheel.aabb(
                Vec3::new(face, 0.0, 0.0),
                Vec3::new(0.012, draw_radius * 0.72, 0.04),
                spoke,
                1.0,
            );
            wheel.aabb(
                Vec3::new(face, 0.0, 0.0),
                Vec3::new(0.012, 0.04, draw_radius * 0.72),
                spoke,
                1.0,
            );
        }
        wheel
    }

    /// The wheel mesh for `draw_radius`, built once per distinct radius.
    ///
    /// The mesh shape is a pure function of the drawn radius (tread, sidewall
    /// caps, hub and spokes all scale with it), so the radius bits are the
    /// cache key: every wheel of a given size shares one mesh for the life of
    /// the process, and no wheel can ever be handed a mesh built for another
    /// size. The meshes are leaked deliberately - there are at most a handful
    /// of distinct radii (the two silhouette buckets plus one per parsed
    /// chassis) and they live as long as the process.
    fn wheel_mesh_cached(draw_radius: f32) -> &'static MeshBuf {
        use std::collections::HashMap;
        use std::sync::{Mutex, OnceLock};

        static CACHE: OnceLock<Mutex<HashMap<u32, &'static MeshBuf>>> = OnceLock::new();
        let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
        // Canonical key: -0.0 and 0.0 describe the same mesh.
        let key = (draw_radius + 0.0).to_bits();
        let mut cache = cache
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        cache.entry(key).or_insert_with(|| -> &'static MeshBuf {
            Box::leak(Box::new(Self::wheel_mesh(draw_radius)))
        })
    }

    /// Draws one steerable, rolling wheel per corner over the baked wheels of
    /// the procedural car. With `overlay_attached` false (real models), only
    /// wheels that have been torn off are drawn.
    fn append_wheels(&self, out: &mut MeshBuf, anchor: Vec3, overlay_attached: bool) {
        let (half_track, wheelbase, axle_height, radius, draw_radius) = self.wheel_setup();
        // Rolling angle from distance travelled (the axle points along +X and
        // +Z is forward, so rolling forward is a positive rotation about X).
        let spin = self.wheel_spin(radius);
        let steer = sanitize_steer(self.steer) * 0.5;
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

            let transform = ow_math::Mat4::IDENTITY
                .translate(center)
                .rotate(Quat::from_axis_angle(Vec3::UP, wheel_yaw))
                .rotate(Quat::from_axis_angle(Vec3::RIGHT, spin))
                .rotate(Quat::from_axis_angle(Vec3::FORWARD, visual.roll));
            let wheel = Self::wheel_mesh_cached(draw_radius);
            out.append_transformed(wheel, &transform, Vec4::ONE);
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
        let brake = if self.brake_light.is_finite() {
            self.brake_light.clamp(0.0, 1.0)
        } else {
            0.0
        };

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
        // One texel for the whole band: the actor pass binds the snow atlas, so
        // uv 0..1 would streak building/asphalt texels across the light pool.
        let pool_uv = Vec2::new(0.5, 0.5);
        for (near, far, near_half, far_half, color) in bands {
            // The anchor already rides the ground the car last drove on, so the
            // pool only needs a hair of clearance over it.
            let y = 0.035;
            let a = place(Vec3::new(-near_half, y, near));
            let b = place(Vec3::new(near_half, y, near));
            let c = place(Vec3::new(far_half, y, far));
            let d = place(Vec3::new(-far_half, y, far));
            out.quad_uv(a, d, c, b, Vec3::UP, pool_uv, pool_uv, color);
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
        Self::with_handling(pos, yaw, path, lane, None)
    }

    /// Builds a cruiser with `handling` when given (for example its parsed
    /// `policeold1` row, or the loaded config the player SUV uses), falling
    /// back to the SUV baseline.
    ///
    /// The player SUV already takes a parsed config through
    /// [`Car::suv_with_handling`]; without this the pursuer and its prey run
    /// different mass, brake and grip whenever a `handling.dat` is loaded.
    pub fn with_handling(
        pos: Vec3,
        yaw: f32,
        path: Vec<Vec3>,
        lane: f32,
        handling: Option<HandlingConfig>,
    ) -> Self {
        let mut car = match handling {
            Some(handling) => Car::suv_with_handling(pos, yaw, handling),
            None => Car::suv(pos, yaw),
        };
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
        // The car's own destroyed flag is the single source of truth; the
        // cached flag only exists so the siren can stop without borrowing it.
        self.wrecked = self.car.destroyed;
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
        if dt.is_finite() && dt > 0.0 {
            // Wrapped so the phase keeps its precision after a long pursuit.
            // A poisoned phase is reset instead of staying NaN forever.
            let phase = if self.siren_phase.is_finite() {
                self.siren_phase
            } else {
                0.0
            };
            self.siren_phase = (phase + dt * 6.0).rem_euclid(std::f32::consts::TAU);
        }
    }

    pub fn build(&self, out: &mut MeshBuf, assets: Option<&crate::assets::AssetLibrary>) {
        self.car.build(out, assets);
        self.append_siren(out, assets);
    }

    /// The pulsing light bar. The procedural police silhouette bakes a static
    /// red/blue bar, so the dynamic one sits just above it; real models carry
    /// their own bar and are left alone.
    fn append_siren(&self, out: &mut MeshBuf, assets: Option<&crate::assets::AssetLibrary>) {
        if self.wrecked || self.car.destroyed || !self.car.is_procedural(assets) {
            return;
        }
        let color = self.siren_color();
        if color.w <= 0.0 {
            return;
        }
        let anchor = Vec3::new(self.car.pos().x, self.car.ground_y, self.car.pos().z);
        let rotation = Quat::from_axis_angle(Vec3::UP, self.car.yaw);
        out.oriented_box(
            anchor + rotation.rotate_vector(Vec3::new(0.0, 1.47, 0.15)),
            Vec3::new(0.30, 0.05, 0.16),
            rotation,
            color,
            1.0,
        );
    }

    /// Pulsing red/blue light bar colour.
    pub fn siren_color(&self) -> Vec4 {
        if self.wrecked || self.car.destroyed {
            return Vec4::new(0.0, 0.0, 0.0, 0.0);
        }
        let phase = if self.siren_phase.is_finite() {
            self.siren_phase
        } else {
            0.0
        };
        let p = phase.sin();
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
        // A hostile frame must not teleport the train (or poison its position
        // for every later frame).
        if !dt.is_finite() || dt <= 0.0 {
            return;
        }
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
    fn hostile_dt_does_not_move_the_car_or_snap_the_brake_light() {
        let mut car = Car::suv(Vec3::ZERO, 0.0);
        let pos = car.pos();

        car.drive(f32::NAN, 1.0, 1.0, false, 1.0, f32::NAN);
        assert_eq!(
            car.brake_light, 0.0,
            "a NaN frame must not snap the brake light on"
        );
        assert_eq!(car.pos(), pos, "a NaN frame must not move the car");
        assert!(car.yaw.is_finite());

        // Negative time used to push the light away from its target.
        car.brake_light = 0.5;
        car.drive(-1.0 / 60.0, 0.0, 0.0, false, 0.0, 0.0);
        assert_eq!(car.brake_light, 0.5, "a negative frame must not change the light");
        assert_eq!(car.pos(), pos);
    }

    #[test]
    fn holding_brake_at_rest_selects_reverse() {
        let mut car = Car::suv(Vec3::ZERO, 0.0);
        let start = car.pos();
        // The mission maps the single backward axis to `brake`; holding it at
        // rest must back the car up instead of only pinning it.
        for _ in 0..180 {
            car.drive(1.0 / 60.0, 0.0, 1.0, false, 0.0, 0.0);
        }
        assert!(
            car.vehicle.is_reversing,
            "brake at rest should select reverse"
        );
        assert_eq!(car.vehicle.current_gear, -1);
        let forward_speed = car
            .vehicle
            .linear_velocity
            .dot(&car.vehicle.forward_vector());
        assert!(
            forward_speed < -0.5,
            "the car should back up, forward speed {forward_speed}"
        );
        assert!(
            car.pos().z < start.z - 0.5,
            "the car should have moved backwards: {:?} -> {:?}",
            start,
            car.pos()
        );

        // Releasing the axis clears the selection; a forward throttle drives
        // forward again instead of being latched backwards.
        car.drive(1.0 / 60.0, 0.0, 0.0, false, 0.0, 0.0);
        assert!(!car.vehicle.is_reversing);
    }

    #[test]
    fn hostile_public_state_never_emits_non_finite_geometry() {
        let mut car = Car::suv(Vec3::ZERO, 0.0);
        car.drive(
            1.0 / 60.0,
            f32::NAN,
            f32::INFINITY,
            false,
            f32::NAN,
            f32::NAN,
        );
        assert_eq!(car.throttle, 0.0, "a NaN throttle must be released");
        assert_eq!(car.steer, 0.0, "a NaN steer must be centred");

        // Fields the overlays read directly can be written by callers too.
        car.health = car.max_health * 0.1;
        car.brake_light = f32::NAN;
        car.smoke_timer = f32::NAN;
        car.odometer = f64::NAN;
        car.drive(1.0 / 60.0, 1.0, 1.0, false, 1.0, 0.0);

        assert!(car.brake_light.is_finite(), "the brake light must recover");
        assert!(car.odometer.is_finite(), "the odometer must recover");

        let mut mesh = MeshBuf::new();
        car.build(&mut mesh, None);
        assert!(!mesh.is_empty());
        for v in &mesh.verts {
            assert!(
                v.position.x.is_finite()
                    && v.position.y.is_finite()
                    && v.position.z.is_finite(),
                "non-finite vertex {:?}",
                v.position
            );
        }
    }

    #[test]
    fn train_ignores_hostile_dt() {
        let mut train = Train::new();
        train.start(10.0);
        let start = train.pos;
        train.update(f32::NAN);
        train.update(f32::INFINITY);
        train.update(-1.0);
        assert_eq!(train.pos, start, "hostile frames must not move the train");
        assert_eq!(train.travelled, 0.0);

        train.update(0.5);
        assert!((train.pos.x - (start.x + 5.0)).abs() < 1e-4);
        assert!((train.travelled - 5.0).abs() < 1e-4);
    }

    #[test]
    fn destroyed_car_drops_inputs_and_keeps_rolling() {
        let mut car = Car::suv(Vec3::ZERO, 0.0);
        car.destroyed = true;
        car.health = 0.0;
        car.throttle = 1.0;
        car.steer = 0.8;
        car.brake_light = 1.0;
        car.vehicle.linear_velocity = Vec3::new(0.0, 0.0, 6.0);
        let odometer = car.odometer;

        car.drive(1.0 / 60.0, 1.0, 0.0, false, 1.0, 0.0);

        assert_eq!(car.throttle, 0.0, "a wreck ignores the throttle");
        assert_eq!(car.steer, 0.0, "a wreck must not stay steered at the crash angle");
        assert!(car.brake_light < 1.0, "the brake light fades on a wreck");
        assert!(
            car.odometer > odometer,
            "a sliding wreck still rolls its wheels"
        );
    }

    #[test]
    fn becoming_a_wreck_settles_the_car_in_the_same_frame() {
        let mut car = Car::suv(Vec3::ZERO, 0.0);
        // Hold the pedals and the wheel so the crash frame has live inputs
        // that a wreck could inherit.
        for _ in 0..30 {
            car.drive(1.0 / 60.0, 1.0, 0.0, false, 0.8, 0.0);
        }
        assert!(car.throttle > 0.0 && car.steer > 0.0);
        assert!(car.vehicle.throttle > 0.0 && car.vehicle.steer_input > 0.0);
        assert!(car.vehicle.wheels[0].steer_angle > 0.0);

        car.damage(car.max_health);
        assert!(car.destroyed);
        assert_eq!(car.health, 0.0);
        // No later drive is guaranteed (the train finale destroys the car and
        // stops driving it), so the transition itself must drop the inputs.
        assert_eq!(car.throttle, 0.0, "a wreck must not keep the throttle");
        assert_eq!(car.steer, 0.0, "a wreck must not keep the steering angle");
        assert_eq!(car.vehicle.throttle, 0.0);
        assert_eq!(car.vehicle.steer_input, 0.0);
        assert_eq!(
            car.vehicle.wheels[0].steer_angle, 0.0,
            "the front wheels must not stay at the crash angle"
        );
        assert!(car.vehicle.handbrake, "a wreck holds the handbrake");
        assert!(!car.vehicle.is_reversing, "a wreck is never reversing");
    }

    #[test]
    fn zero_health_is_driven_as_a_wreck() {
        // The public fields can be written out of order: health is the
        // resource behind the `destroyed` latch, so zero health must win on
        // the next drive instead of driving a dead car.
        let mut car = Car::suv(Vec3::ZERO, 0.0);
        car.health = 0.0;
        assert!(!car.destroyed);
        car.drive(1.0 / 60.0, 1.0, 0.0, false, 1.0, 0.0);
        assert!(car.destroyed, "zero health must latch the wreck state");
        assert_eq!(car.throttle, 0.0);
        assert_eq!(car.steer, 0.0);
        assert!(car.vehicle.handbrake);
    }

    #[test]
    fn a_wreck_keeps_full_wear_even_if_health_is_written_back() {
        let mut car = Car::suv(Vec3::ZERO, 0.0);
        car.damage(car.max_health);
        let wrecked = car.damage_state();
        assert_eq!(wrecked.wear, 1.0);

        // The latch is one-way: a caller healing the public field must not
        // make a destroyed car look pristine while it is still a wreck.
        car.health = car.max_health;
        assert_eq!(car.damage_state(), wrecked);
    }

    #[test]
    fn odometer_counts_only_settled_ground_travel() {
        // A wreck dropped straight down rolls no wheels: the odometer feeds
        // the wheel spin, so it must count ground-plane distance, not fall.
        let mut falling = Car::suv(Vec3::new(0.0, 5.0, 0.0), 0.0);
        falling.destroyed = true;
        falling.health = 0.0;
        let odometer = falling.odometer;
        for _ in 0..60 {
            falling.drive(1.0 / 60.0, 0.0, 0.0, false, 0.0, 0.0);
        }
        assert_eq!(
            falling.odometer, odometer,
            "a vertical drop must not roll the wheels"
        );

        // One frame pushed into the kerb: the solver moves the body past the
        // bound, the clamp puts it back, and the odometer must not count the
        // movement the body never kept.
        let limit = ROAD_HALF_WIDTH - SUV_HALF_WIDTH * 0.5;
        let mut pinned = Car::suv(Vec3::new(limit, 0.0, 0.0), 0.0);
        pinned.destroyed = true;
        pinned.health = 0.0;
        pinned.vehicle.linear_velocity = Vec3::new(8.0, 0.0, 0.0);
        let odometer = pinned.odometer;
        pinned.drive(1.0 / 60.0, 0.0, 0.0, false, 0.0, 0.0);
        assert!(
            (pinned.odometer - odometer).abs() < 0.01,
            "discarded wall movement counted as travel: {} m",
            pinned.odometer - odometer
        );
    }

    #[test]
    fn odometer_accumulates_in_f64_across_the_f32_step() {
        // The step is an f32 (a position delta), but the odometer is f64 so a
        // long drive keeps its precision. 2^24 is where an f32 can no longer
        // represent +0.01 at all: adding there in f32 would silently drop the
        // step, so this pins the conversion before the add.
        let mut car = Car::suv(Vec3::ZERO, 0.0);
        car.odometer = 16_777_216.0;
        let step: f32 = 0.01;
        car.advance_odometer(step);
        assert_eq!(car.odometer, 16_777_216.0 + f64::from(step));
        assert_eq!(
            16_777_216.0_f32 + step,
            16_777_216.0_f32,
            "an f32 accumulator would lose the step"
        );

        // The only narrowing consumer is the wheel angle, narrowed after the
        // wrap, so the spin stays in one turn.
        let radius = car.wheel_setup().3;
        let spin: f32 = car.wheel_spin(radius);
        assert!((0.0..std::f32::consts::TAU).contains(&spin));
    }

    #[test]
    fn destroyed_car_syncs_yaw_and_stays_in_bounds_while_sliding() {
        let limit = ROAD_HALF_WIDTH - SUV_HALF_WIDTH * 0.5;
        // A wreck already pushed past both bounds, with the solver heading
        // rotated away from the yaw it was built with.
        let mut car = Car::suv(Vec3::new(limit + 4.0, 0.0, -380.0), 0.0);
        car.destroyed = true;
        car.health = 0.0;
        car.vehicle.rotation = Quat::from_axis_angle(Vec3::UP, 1.2);
        car.vehicle.linear_velocity = Vec3::new(14.0, 0.0, -11.0);
        let odometer = car.odometer;

        let mut rotated = false;
        for frame in 0..240 {
            car.drive(1.0 / 60.0, 1.0, 0.0, false, 1.0, 0.0);

            let fwd = car.vehicle.forward_vector();
            if fwd.x.is_finite() && fwd.z.is_finite() {
                let expected = fwd.x.atan2(fwd.z);
                assert!(
                    (car.yaw - expected).abs() < 1e-4,
                    "frame {frame}: wreck yaw {} must follow the solver heading {expected}",
                    car.yaw
                );
            }
            let p = car.pos();
            assert!(
                (-limit - 1e-3..=limit + 1e-3).contains(&p.x),
                "frame {frame}: wreck left the road at x={}",
                p.x
            );
            assert!(
                p.z >= -372.0 - 1e-3,
                "frame {frame}: wreck left the level at z={}",
                p.z
            );
            if (car.yaw - 1.2).abs() < 0.3 {
                rotated = true;
            }
        }
        assert!(rotated, "the solver heading must have reached the wreck's yaw");
        assert!(car.odometer > odometer, "the wreck still advances its odometer");
    }

    #[test]
    fn pursuit_wrecked_tracks_the_destroyed_car() {
        let mut pursuit = PursuitCar::new(Vec3::ZERO, 0.0, vec![Vec3::ZERO], 0.0);
        pursuit.car.destroyed = true;
        pursuit.car.health = 0.0;

        pursuit.update(1.0 / 60.0, Vec3::new(0.0, 0.0, 10.0), 10.0, 0.0);

        assert!(pursuit.wrecked, "the cached flag must follow the car");
        assert_eq!(
            pursuit.siren_color().w,
            0.0,
            "a wrecked cruiser's siren is off"
        );
    }

    #[test]
    fn pursuit_siren_bar_pulses_and_goes_dark_when_wrecked() {
        let mut pursuit = PursuitCar::new(Vec3::ZERO, 0.0, vec![], 0.0);

        pursuit.siren_phase = std::f32::consts::FRAC_PI_2;
        assert_eq!(pursuit.siren_color(), Vec4::new(0.95, 0.10, 0.10, 1.0));
        let mut red = MeshBuf::new();
        pursuit.build(&mut red, None);
        assert!(
            red.verts
                .iter()
                .any(|v| v.color.x > 0.9 && v.color.y < 0.2 && v.color.w > 0.5),
            "a live cruiser carries a red siren bar"
        );

        pursuit.siren_phase = -std::f32::consts::FRAC_PI_2;
        let mut blue = MeshBuf::new();
        pursuit.build(&mut blue, None);
        assert!(
            blue.verts
                .iter()
                .any(|v| v.color.z > 0.9 && v.color.x < 0.2),
            "the other half of the cycle is blue"
        );

        pursuit.wrecked = true;
        let mut dark = MeshBuf::new();
        pursuit.build(&mut dark, None);
        assert!(
            dark.verts.len() < red.verts.len(),
            "a wrecked cruiser drops the siren bar"
        );
    }

    #[test]
    fn pursuit_car_can_use_the_parsed_handling_the_player_suv_uses() {
        use ow_gameplay::handling_data::HandlingData;

        // A police row: mass and brake are mapped, drive force is not, so the
        // overlay must keep the shared baseline's engine rather than the
        // parser default.
        let row = "POLICEOLD1 2600.0 1.0 85 0.0 0.0 -0.1 0.5 6 0.5 1.0 150.0 1.2 0.35 1.0 32.0 1.6\n";
        let data = HandlingData::parse(row).expect("row should parse");
        let parsed =
            crate::handling::handling_for(Some(&data), "policeold1").expect("policeold1 row");

        let pursuit =
            PursuitCar::with_handling(Vec3::ZERO, 0.0, vec![Vec3::ZERO], 0.0, Some(parsed));
        assert_eq!(pursuit.car.vehicle.handling.mass, 2600.0);
        assert!((pursuit.car.vehicle.handling.brake_force - 1.2 * 8500.0).abs() < 1e-3);
        assert_eq!(
            pursuit.car.vehicle.handling.drive_force,
            Car::suv_handling().drive_force,
            "unmapped fields inherit the shared baseline"
        );
        assert_ne!(
            pursuit.car.vehicle.handling.drive_force,
            HandlingConfig::default().drive_force
        );
        // The cruiser identity is still applied over the SUV constructor.
        assert_eq!(pursuit.car.model, "policeold1");
        assert_eq!(pursuit.car.max_health, 320.0);
    }

    #[test]
    fn pursuit_car_without_handling_keeps_the_suv_baseline() {
        let pursuit = PursuitCar::new(Vec3::ZERO, 0.0, vec![], 0.0);
        let baseline = Car::suv_handling();
        assert_eq!(pursuit.car.vehicle.handling.mass, baseline.mass);
        assert_eq!(pursuit.car.vehicle.handling.drive_force, baseline.drive_force);
        assert_eq!(pursuit.car.model, "policeold1");
    }

    #[test]
    fn wheel_mesh_has_spokes_on_both_faces_and_a_closed_tread() {
        let radius = 0.44;
        let wheel = Car::wheel_mesh(radius);
        let spoke = Vec4::new(0.16, 0.16, 0.18, 1.0);
        let tyre = Vec4::new(0.045, 0.045, 0.05, 1.0);

        for side in [-1.0f32, 1.0] {
            assert!(
                wheel
                    .verts
                    .iter()
                    .any(|v| v.color == spoke && v.position.x * side > 0.13),
                "spokes must be visible from both sides (side {side})"
            );
            let cap = wheel
                .verts
                .iter()
                .filter(|v| v.color == tyre && v.position.x * side >= 0.119)
                .count();
            assert!(
                cap >= 12,
                "the tyre annulus must be capped (side {side}): {cap}"
            );
        }
    }

    #[test]
    fn headlight_pool_samples_one_texel_and_rides_the_ground() {
        let mut car = Car::suv(Vec3::ZERO, 0.0);
        car.ground_y = 1.5;
        let mut mesh = MeshBuf::new();
        car.build(&mut mesh, None);

        let pool: Vec<_> = mesh
            .verts
            .iter()
            .filter(|v| v.position.z > 2.5)
            .collect();
        assert_eq!(pool.len(), 12, "three bands of four vertices");
        for v in pool {
            assert_eq!(
                v.uv0,
                Vec2::new(0.5, 0.5),
                "the pool must not stretch the whole atlas across a band"
            );
            assert!(
                (v.position.y - 1.535).abs() < 1e-5,
                "the pool must follow the ground height: {}",
                v.position.y
            );
        }
        assert!(
            bounds(&mesh).0.y > 1.4,
            "the body and wheels must ride the same ground as the light pool: {}",
            bounds(&mesh).0.y
        );
    }

    #[test]
    fn real_models_skip_procedural_lights_but_keep_detached_wheels() {
        let mut car = Car::suv(Vec3::ZERO, 0.0);
        let _ = car.damage_wheel(0, WHEEL_MAX_HEALTH);

        let mut procedural = MeshBuf::new();
        car.append_overlays(&mut procedural, Vec3::ZERO, true);
        let mut real = MeshBuf::new();
        car.append_overlays(&mut real, Vec3::ZERO, false);

        assert!(
            bounds(&procedural).1.z > 15.0,
            "the procedural car gets the headlight pool"
        );
        assert!(
            bounds(&real).1.z < 3.0,
            "a real model must not get lights at procedural offsets"
        );
        assert!(
            !real.is_empty(),
            "a torn-off wheel still needs its overlay on a real model"
        );
    }

    #[test]
    fn the_fallback_body_is_built_once_and_shared_by_every_car() {
        // The asset-less silhouette is the only body a procedural build emits,
        // so a per-call build was a whole mesh allocated per car per frame.
        let a = Car::suv(Vec3::ZERO, 0.0);
        let mut b = Car::suv(Vec3::new(4.0, 0.0, 0.0), 0.0);
        b.yaw = 0.7;

        let mut first = MeshBuf::new();
        a.build(&mut first, None);
        let template = fallback_suv_body();
        let (start, capacity, length) = (
            template.verts.as_ptr(),
            template.verts.capacity(),
            template.verts.len(),
        );
        assert!(length > 0, "the fallback body must emit geometry");
        assert!(first.verts.len() >= length, "the body must be copied out");

        // Every later car, at a different pose, reuses that one template.
        for _ in 0..30 {
            let mut out = MeshBuf::new();
            b.build(&mut out, None);
            assert_eq!(out.verts.len(), first.verts.len(), "same silhouette");
        }
        let again = fallback_suv_body();
        assert!(
            std::ptr::eq(template, again),
            "the body template must be shared, not rebuilt per car"
        );
        assert_eq!(again.verts.as_ptr(), start, "the template must not be reallocated");
        assert_eq!(again.verts.capacity(), capacity);
        assert_eq!(again.verts.len(), length);
    }

    #[test]
    fn a_dented_car_does_not_damage_the_shared_body() {
        // The dents are applied to the copied vertices: a wrecked car must not
        // deform the template every other car draws.
        let pristine = fallback_suv_body().verts.iter().map(|v| v.position).collect::<Vec<_>>();
        let mut wreck = Car::suv(Vec3::ZERO, 0.0);
        wreck.health = 20.0;
        let mut out = MeshBuf::new();
        wreck.build(&mut out, None);
        let after = fallback_suv_body().verts.iter().map(|v| v.position).collect::<Vec<_>>();
        assert_eq!(pristine, after, "the shared body must stay untouched");
        assert!(
            out.verts.iter().any(|v| !pristine.contains(&v.position)),
            "the damaged car must still be dented"
        );
    }

    #[test]
    fn wheel_mesh_is_shared_by_size_and_hidden_wheels_emit_nothing() {
        let mut car = Car::suv(Vec3::ZERO, 0.0);
        let mut out = MeshBuf::new();
        car.append_wheels(&mut out, Vec3::ZERO, false);
        assert!(out.verts.is_empty());
        car.append_wheels(&mut out, Vec3::ZERO, true);
        let large = Car::wheel_mesh_cached(car.wheel_setup().4);
        assert_eq!(out.verts.len(), large.verts.len() * 4);
        let other = Car::suv(Vec3::ZERO, 0.0);
        assert!(std::ptr::eq(
            large,
            Car::wheel_mesh_cached(other.wheel_setup().4)
        ));
        car.model = "policeold1";
        car.append_wheels(&mut out, Vec3::ZERO, true);
        assert!(!std::ptr::eq(
            large,
            Car::wheel_mesh_cached(car.wheel_setup().4)
        ));
    }

    #[test]
    fn the_shared_wheel_cache_matches_its_own_key() {
        // The mesh is shared per drawn radius and never rebuilt, so the radius
        // is the cache key: if a wheel ever asked for a radius while drawing a
        // mesh built for another, the tread would not match the transforms.
        // Pin both silhouette buckets and the parsed chassis radius.
        let mut radii = Vec::new();
        for model in ["pursuit", "policeold1"] {
            let mut car = Car::suv(Vec3::ZERO, 0.0);
            car.model = model;
            radii.push(car.wheel_setup().4);
        }
        let model = parsed_suv_model();
        let parsed = Car::suv_with_model(
            Vec3::ZERO,
            0.0,
            Car::suv_handling_for(Some(&model)),
            Some(&model),
        );
        radii.push(parsed.wheel_setup().4);

        for radius in radii {
            let built = Car::wheel_mesh_cached(radius);
            // The wheel axis is X, so the tread radius lives in the YZ plane.
            let max_r = built
                .verts
                .iter()
                .map(|v| (v.position.y * v.position.y + v.position.z * v.position.z).sqrt())
                .fold(0.0f32, f32::max);
            assert!(
                (max_r - radius).abs() < 1e-4,
                "cached wheel radius {max_r} does not match its key {radius}"
            );
            assert!(
                std::ptr::eq(built, Car::wheel_mesh_cached(radius)),
                "one radius must map to exactly one shared mesh"
            );
        }
        // Distinct radii must never share a mesh.
        assert!(!std::ptr::eq(
            Car::wheel_mesh_cached(0.38),
            Car::wheel_mesh_cached(0.44)
        ));
        assert!(!std::ptr::eq(
            Car::wheel_mesh_cached(0.44),
            Car::wheel_mesh_cached(0.4145)
        ));
    }

    /// Parsed body bounds of the prologue SUV, matching the gameplay chassis
    /// fixture (2.3047 m wide, 1.8022 m tall, 5.2773 m long).
    fn parsed_suv_model() -> crate::assets::ModelAsset {
        crate::assets::ModelAsset {
            name: "rancherxl".into(),
            mesh: MeshBuf::new(),
            bounds_min: Vec3::new(-1.15235, 0.0, -2.63865),
            bounds_max: Vec3::new(1.15235, 1.8022, 2.63865),
            source: Some("rancherxl.yft".into()),
            procedural: false,
        }
    }

    #[test]
    fn parsed_suv_wheels_are_drawn_over_the_simulated_contact_patches() {
        let model = parsed_suv_model();
        let handling = Car::suv_handling_for(Some(&model));
        let geometry = ChassisGeometry::from_model_bounds(model.bounds_min, model.bounds_max);
        assert_eq!(handling.chassis, geometry);
        assert_ne!(geometry, ChassisGeometry::default());

        let mut car = Car::suv_with_model(Vec3::ZERO, 0.0, handling, Some(&model));
        assert_eq!(car.vehicle.handling.chassis, geometry);
        // One settled frame so the simulated contact patches are real.
        car.drive(1.0 / 60.0, 0.0, 0.0, false, 0.0, 0.0);

        let (half_track, half_wheelbase, axle_height, radius, _) = car.wheel_setup();
        assert!((half_track - geometry.half_track()).abs() < 1e-5);
        assert!((half_wheelbase - geometry.half_wheelbase()).abs() < 1e-5);

        for wheel in &car.vehicle.wheels {
            let mount = wheel.relative_mount_point;
            let drawn_centre = Vec3::new(
                mount.x.signum() * half_track,
                axle_height,
                mount.z.signum() * half_wheelbase,
            );
            // The drawn tire's contact point...
            let drawn_patch = drawn_centre - Vec3::new(0.0, radius, 0.0);
            // ...against the simulated one, in the car's ground-anchored frame.
            let simulated_patch = wheel.contact_point - Vec3::new(car.pos().x, 0.0, car.pos().z);
            assert!(
                (drawn_patch - simulated_patch).length() < 1e-3,
                "drawn {drawn_patch:?} vs simulated {simulated_patch:?}"
            );
            // The drawn centre is exactly one chassis wheel radius above the
            // patch: the drawn radius is the simulation's own.
            assert!(
                (drawn_centre.y - wheel.wheel_radius).abs() < 1e-6,
                "radius gap {}",
                drawn_centre.y - wheel.wheel_radius
            );
        }
    }

    #[test]
    fn parsed_suv_wheels_are_drawn_at_the_chassis_radius() {
        let model = parsed_suv_model();
        let handling = Car::suv_handling_for(Some(&model));
        let car = Car::suv_with_model(Vec3::ZERO, 0.0, handling, Some(&model));
        let chassis = car.vehicle.handling.chassis;
        assert_ne!(chassis, ChassisGeometry::default());

        let (_, _, axle_height, spin_radius, draw_radius) = car.wheel_setup();
        assert_eq!(draw_radius, chassis.wheel_radius);
        assert_eq!(spin_radius, chassis.wheel_radius);
        assert_eq!(axle_height, chassis.wheel_radius);

        // The emitted wheel really is that mesh: four copies of the cached one,
        // whose tread radius is the chassis radius (residual 0).
        let mut out = MeshBuf::new();
        car.append_wheels(&mut out, Vec3::ZERO, true);
        let mesh = Car::wheel_mesh_cached(draw_radius);
        assert_eq!(out.verts.len(), mesh.verts.len() * 4);
        let max_r = mesh
            .verts
            .iter()
            .map(|v| (v.position.y * v.position.y + v.position.z * v.position.z).sqrt())
            .fold(0.0f32, f32::max);
        assert!(
            (max_r - chassis.wheel_radius).abs() < 1e-5,
            "residual {}",
            max_r - chassis.wheel_radius
        );
    }

    #[test]
    fn default_car_keeps_the_silhouette_wheels_over_the_historical_chassis() {
        let mut car = Car::suv(Vec3::ZERO, 0.0);
        assert_eq!(car.vehicle.handling.chassis, ChassisGeometry::default());
        car.drive(1.0 / 60.0, 0.0, 0.0, false, 0.0, 0.0);

        let (half_track, half_wheelbase, axle_height, radius, draw_radius) = car.wheel_setup();
        // The historical drawn silhouette is unchanged: the default path
        // keeps its exact numbers (and therefore its feel). The drawn tire is
        // still 0.02 m larger than the spin radius to cover the baked wheel.
        assert_eq!(
            (half_track, half_wheelbase, axle_height, radius, draw_radius),
            (1.0, 1.45, 0.42, 0.42, 0.44)
        );

        for wheel in &car.vehicle.wheels {
            let mount = wheel.relative_mount_point;
            // The drawn tire still sits exactly on the contact-patch plane...
            assert!((axle_height - radius).abs() < 1e-6);
            assert!((wheel.contact_point.y - (axle_height - radius)).abs() < 1e-6);
            // ...and the drawn silhouette encloses the simulated mount. The
            // lateral/longitudinal offset is the deliberate historical
            // mismatch: the baked body wheels are wider than the chassis.
            assert!(mount.x.abs() < half_track);
            assert!(mount.z.abs() < half_wheelbase);
        }
    }

    #[test]
    fn model_bounds_only_fill_a_default_chassis() {
        let model = parsed_suv_model();
        let derived = ChassisGeometry::from_model_bounds(model.bounds_min, model.bounds_max);

        let car = Car::suv_with_model(Vec3::ZERO, 0.0, Car::suv_handling(), Some(&model));
        assert_eq!(car.vehicle.handling.chassis, derived);

        // Explicit geometry (a table variant that really carries it) wins
        // over the bounds estimate.
        let explicit = ChassisGeometry {
            track: 1.5,
            wheelbase: 2.4,
            wheel_radius: 0.3,
            mount_height: 0.3,
        };
        let car = Car::suv_with_model(
            Vec3::ZERO,
            0.0,
            HandlingConfig {
                chassis: explicit,
                ..Car::suv_handling()
            },
            Some(&model),
        );
        assert_eq!(car.vehicle.handling.chassis, explicit);
    }

    #[test]
    fn wheel_spin_keeps_small_steps_after_long_drives() {
        let mut car = Car::suv(Vec3::ZERO, 0.0);
        car.odometer = 10_000_000.0;
        let radius = car.wheel_setup().3;
        let before = car.wheel_spin(radius);
        car.advance_odometer(0.01);
        let delta = (car.wheel_spin(radius) - before).rem_euclid(std::f32::consts::TAU);
        assert!((delta - 0.01 / radius).abs() < 1e-5);
    }

    #[test]
    fn wheel_spin_wraps_with_the_odometer() {
        let mut car = Car::suv(Vec3::ZERO, 0.0);
        let radius = car.wheel_setup().3;
        car.odometer = 1234.5;
        let before = car.wheel_spin(radius);
        assert!((0.0..std::f32::consts::TAU).contains(&before));
        car.odometer += f64::from(radius) * std::f64::consts::TAU;
        let after = car.wheel_spin(radius);
        assert!(
            (before - after).abs() < 1e-2,
            "a full turn must not change the spin: {before} vs {after}"
        );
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
