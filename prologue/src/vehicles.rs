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

/// Re-expresses already-appended world-space vertices in the frame `model`.
///
/// Positions go through the inverse transform; normals, tangents and
/// bitangents through its linear part (the models used here are rigid, so no
/// inverse-transpose is needed) and are renormalised. A non-invertible model
/// leaves the vertices untouched: the caller still draws them with that
/// (identity-fallback) model, so the picture is never lost.
fn localize_into_frame(verts: &mut [Vertex], model: ow_math::Mat4) {
    let Some(inverse) = model.inverse() else {
        return;
    };
    for v in verts {
        v.position = inverse.transform_point(v.position);
        v.normal = inverse.transform_vector(v.normal).normalize();
        v.tangent = inverse.transform_vector(v.tangent).normalize();
        v.bitangent = inverse.transform_vector(v.bitangent).normalize();
    }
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
    /// Catalog archetype this car was built from.
    ///
    /// The legacy constructors ([`Car::suv`], [`Car::suv_with_handling`],
    /// [`Car::suv_with_model`]) set [`VehicleArchetype::Suv`] - the pursuit
    /// cruiser included, because [`PursuitCar`] keeps its own model-driven
    /// path - so their behavior is unchanged. Catalog cars come from
    /// [`Car::from_archetype`].
    pub archetype: VehicleArchetype,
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
    /// Stable render id of this car, from [`crate::render::next_entity_id`].
    ///
    /// The renderer keys a car's temporal history on it: it survives the
    /// police/pursuit list reordering around a despawn and is never reused, so
    /// a recycled slot starts without the previous occupant's transform.
    pub render_id: u64,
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
        Self::assembled(
            VehicleArchetype::Suv,
            "rancherxl",
            pos,
            yaw,
            handling,
            model,
            1000.0,
        )
    }

    /// Shared constructor: one chassis, one model name and one catalog
    /// identity. The legacy SUV constructor and the catalog both come through
    /// here so their field initialization cannot drift apart.
    #[allow(clippy::too_many_arguments)]
    fn assembled(
        archetype: VehicleArchetype,
        model: &'static str,
        pos: Vec3,
        yaw: f32,
        handling: HandlingConfig,
        model_asset: Option<&crate::assets::ModelAsset>,
        max_health: f32,
    ) -> Self {
        let handling = Self::with_model_chassis(handling, model_asset);
        let mut v = FourWheelVehicle::new(handling);
        v.position = pos;
        v.rotation = Quat::from_axis_angle(Vec3::UP, yaw);

        Self {
            vehicle: v,
            yaw,
            model,
            archetype,
            health: max_health,
            max_health,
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
            render_id: crate::render::next_entity_id(),
        }
    }

    /// Ground anchor of the drawn body: the physics centre at the last road
    /// height, which is the origin every overlay is placed around.
    fn anchor(&self) -> Vec3 {
        let p = self.pos();
        Vec3::new(p.x, self.ground_y, p.z)
    }

    /// Model transform of the car's local frame:
    /// `translate(anchor) * rotate(yaw)`.
    fn model(&self) -> ow_math::Mat4 {
        ow_math::Mat4::IDENTITY
            .translate(self.anchor())
            .rotate(Quat::from_axis_angle(Vec3::UP, self.yaw))
    }

    /// Builds a drivable car from the catalog, or `None` for the train prop.
    ///
    /// The archetype supplies its handling row, model name, wheel/mesh binding
    /// and health; see [`VehicleSpec`]. The SUV entry reproduces [`Car::suv`]
    /// exactly.
    pub fn from_archetype(archetype: VehicleArchetype, pos: Vec3, yaw: f32) -> Option<Self> {
        let spec = archetype.spec()?;
        Self::from_archetype_with_handling(archetype, pos, yaw, spec.row.to_handling())
    }

    /// [`Car::from_archetype`] with an explicit handling config: a
    /// `handling.dat` overlay, or a hostile row that the solver's existing
    /// sanitiser must absorb.
    pub fn from_archetype_with_handling(
        archetype: VehicleArchetype,
        pos: Vec3,
        yaw: f32,
        handling: HandlingConfig,
    ) -> Option<Self> {
        let spec = archetype.spec()?;
        Some(Self::assembled(
            archetype,
            spec.model,
            pos,
            yaw,
            handling,
            None,
            spec.max_health,
        ))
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
        let limit = ROAD_HALF_WIDTH - self.body_half_width() * 0.5;
        let p = &mut self.vehicle.position;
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

    /// Half width used by the road kerb clamp, in metres.
    ///
    /// The SUV and cruiser keep the historical [`SUV_HALF_WIDTH`] exactly (the
    /// cruiser is the SUV body with a light bar), so their clamping arithmetic
    /// is unchanged; the new catalog archetypes clamp with their own body.
    fn body_half_width(&self) -> f32 {
        match self.archetype {
            VehicleArchetype::Suv | VehicleArchetype::Cruiser => SUV_HALF_WIDTH,
            _ => self
                .archetype
                .spec()
                .map_or(SUV_HALF_WIDTH, |spec| spec.half_width),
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

    /// Appends this car's body, overlays and skids to the merged actor buffer.
    ///
    /// The car's world transform (position, ground anchor, yaw) is baked into
    /// the vertices. That keeps this entry point byte-compatible for callers
    /// that only want a mesh; the app draws cars through [`Self::build_local`]
    /// instead, so the renderer's history can follow a car as an entity.
    pub fn build(&self, out: &mut MeshBuf, assets: Option<&crate::assets::AssetLibrary>) {
        self.append_body_and_overlays(out, assets);
        self.append_skids(out);
    }

    /// Appends this car's body and overlays in the car's local frame and
    /// returns the model transform that places them in the world.
    ///
    /// The vertices are exactly [`Self::build`]'s body/overlay output
    /// re-expressed in the frame `translate(anchor) * rotate(yaw)`, so
    /// transforming them by the returned model reproduces the baked picture
    /// (up to float rounding). Splitting the transform out is what lets the
    /// renderer reproject a driving car with its own previous model instead of
    /// a camera-only vector.
    ///
    /// Skid marks are road-space trails, not part of the car, so they stay out
    /// of the local run: the caller appends them with [`SkidMarks::append_to`].
    /// A non-finite pose keeps the baked geometry and returns the identity, so
    /// a poisoned public field renders exactly as before instead of feeding
    /// NaN into a model matrix.
    pub fn build_local(
        &self,
        out: &mut MeshBuf,
        assets: Option<&crate::assets::AssetLibrary>,
    ) -> ow_math::Mat4 {
        let model = self.model();
        if !model.m.iter().all(|value| value.is_finite()) {
            self.append_body_and_overlays(out, assets);
            return ow_math::Mat4::IDENTITY;
        }
        let first = out.verts.len();
        self.append_body_and_overlays(out, assets);
        localize_into_frame(&mut out.verts[first..], model);
        model
    }

    /// Body, damage overlays, lamps and wheels in world space.
    fn append_body_and_overlays(
        &self,
        out: &mut MeshBuf,
        assets: Option<&crate::assets::AssetLibrary>,
    ) {
        let damage = self.damage_state();
        let tint = damage.body_tint();
        // The physics position is the chassis centre; the mesh origin is at the
        // wheel contact plane, so anchor it on the ground the car last drove
        // on. `ground_y` is 0 on the flat escape road, but a raised or lowered
        // surface must carry the body, wheels and overlays with it.
        let anchor = self.anchor();
        let first = out.verts.len();
        let procedural = self.is_procedural(assets);
        if let Some(lib) = assets {
            lib.model(self.model).append(out, anchor, self.yaw, 1.0, tint);
        } else {
            let mesh = self
                .archetype
                .spec()
                .map_or(BodyBinding::Suv, |spec| spec.body)
                .fallback_mesh();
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
        if self.archetype == VehicleArchetype::Bike {
            // A bike has no cabin: the SUV window offsets would float in the
            // air beside it, so glass damage is skipped rather than misplaced.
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
        if self.archetype == VehicleArchetype::Bike {
            self.append_bike_wheels(out, anchor, overlay_attached);
            return;
        }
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

    /// Draws the bike's two centreline wheels over the solver's four contacts.
    ///
    /// The shared solver keeps a left/right pair per axle (see [`BIKE_TRACK`]);
    /// each drawn wheel sits on the centreline at its axle, uses the pair's
    /// average health and the shared wheel mesh at the bike's radius.
    fn append_bike_wheels(&self, out: &mut MeshBuf, anchor: Vec3, overlay_attached: bool) {
        let chassis = self.vehicle.handling.chassis;
        let radius = chassis.wheel_radius;
        let spin = self.wheel_spin(radius);
        let steer = sanitize_steer(self.steer) * 0.5;
        let body_rotation = Quat::from_axis_angle(Vec3::UP, self.yaw);
        let front_health = (self.wheel_health[0] + self.wheel_health[1]) * 0.5;
        let rear_health = (self.wheel_health[2] + self.wheel_health[3]) * 0.5;

        for (index, health, along) in [(0usize, front_health, 1.0f32), (2, rear_health, -1.0)] {
            // The axle touches while either half of the solver's pair does.
            let grounded = self.vehicle.wheels[index].is_grounded
                || self.vehicle.wheels[index + 1].is_grounded;
            let visual = WheelVisual::from_state(health, index, grounded);
            if !overlay_attached && visual.attached {
                continue;
            }
            let front = along > 0.0;
            let wheel_yaw = self.yaw + if front { steer } else { 0.0 } + visual.yaw;
            let mut center = anchor
                + body_rotation.rotate_vector(Vec3::new(
                    0.0,
                    chassis.wheel_radius,
                    along * chassis.half_wheelbase(),
                ));
            if !visual.attached {
                center += body_rotation.rotate_vector(visual.offset);
            }
            let transform = ow_math::Mat4::IDENTITY
                .translate(center)
                .rotate(Quat::from_axis_angle(Vec3::UP, wheel_yaw))
                .rotate(Quat::from_axis_angle(Vec3::RIGHT, spin))
                .rotate(Quat::from_axis_angle(Vec3::FORWARD, visual.roll));
            out.append_transformed(Self::wheel_mesh_cached(radius), &transform, Vec4::ONE);
        }
    }

    /// Brake lights (brightening with [`Car::brake_light`]) and, at night,
    /// headlamps plus a ground light pool.
    ///
    /// The opaque actor buffer has no additive blending, so the headlight beam
    /// is projected onto the road as a few fading bands instead of a
    /// translucent cone.
    fn append_lights(&self, out: &mut MeshBuf, anchor: Vec3) {
        if self.archetype == VehicleArchetype::Bike {
            self.append_bike_lights(out, anchor);
            return;
        }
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

    /// A motorcycle's single headlamp, tail light and narrow ground pool.
    ///
    /// The car light rig is 1.24 m wide and 2.3 m long, which would float off
    /// a 0.35 m bike; this is the bike-sized version of the same idea.
    fn append_bike_lights(&self, out: &mut MeshBuf, anchor: Vec3) {
        let rotation = Quat::from_axis_angle(Vec3::UP, self.yaw);
        let place = |local: Vec3| anchor + rotation.rotate_vector(local);
        let brake = if self.brake_light.is_finite() {
            self.brake_light.clamp(0.0, 1.0)
        } else {
            0.0
        };

        // Tail light: one lamp, brightening with the brake pedal.
        out.oriented_box(
            place(Vec3::new(0.0, 0.66, -0.82)),
            Vec3::new(0.07, 0.04, 0.02),
            rotation,
            Vec4::new(
                0.35 + 2.2 * brake,
                0.02 + 0.06 * brake,
                0.015 + 0.03 * brake,
                1.0,
            ),
            1.0,
        );
        if !self.headlights_on {
            return;
        }
        // Headlamp above the front wheel.
        out.oriented_box(
            place(Vec3::new(0.0, 0.93, 0.66)),
            Vec3::new(0.07, 0.06, 0.03),
            rotation,
            Vec4::new(2.4, 2.2, 1.7, 1.0),
            1.0,
        );
        // Narrow pool ahead of the front wheel, one texel like the car pool.
        let pool_uv = Vec2::new(0.5, 0.5);
        let (near, far, near_half, far_half) = (0.9f32, 6.0f32, 0.35f32, 1.1f32);
        let y = 0.035;
        let a = place(Vec3::new(-near_half, y, near));
        let b = place(Vec3::new(near_half, y, near));
        let c = place(Vec3::new(far_half, y, far));
        let d = place(Vec3::new(-far_half, y, far));
        out.quad_uv(
            a,
            d,
            c,
            b,
            Vec3::UP,
            pool_uv,
            pool_uv,
            Vec4::new(0.62, 0.60, 0.46, 1.0),
        );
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

    /// Local-space variant of [`Self::build`] for the tracked dynamic draw.
    ///
    /// The body and the siren are re-expressed in the car's frame and the
    /// model that places them is returned, so the renderer can reproject the
    /// cruiser with its own previous transform. Skid marks stay world-space
    /// and are appended by the caller.
    pub fn build_local(
        &self,
        out: &mut MeshBuf,
        assets: Option<&crate::assets::AssetLibrary>,
    ) -> ow_math::Mat4 {
        let model = self.car.model();
        if !model.m.iter().all(|value| value.is_finite()) {
            self.car.append_body_and_overlays(out, assets);
            self.append_siren(out, assets);
            return ow_math::Mat4::IDENTITY;
        }
        let first = out.verts.len();
        self.car.append_body_and_overlays(out, assets);
        self.append_siren(out, assets);
        localize_into_frame(&mut out.verts[first..], model);
        model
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
    /// Stable render id from [`crate::render::next_entity_id`].
    pub render_id: u64,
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
            render_id: crate::render::next_entity_id(),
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

    /// Local-space variant of [`Self::build`] for the tracked dynamic draw:
    /// the same mesh at the origin plus the model that places it.
    pub fn build_local(&self, out: &mut MeshBuf) -> ow_math::Mat4 {
        let model = ow_math::Mat4::IDENTITY
            .translate(self.pos)
            .rotate(Quat::from_axis_angle(Vec3::UP, self.yaw));
        if !model.m.iter().all(|value| value.is_finite()) {
            self.build(out);
            return ow_math::Mat4::IDENTITY;
        }
        out.append_transformed(&self.mesh, &ow_math::Mat4::IDENTITY, Vec4::ONE);
        model
    }
}

impl Default for Train {
    fn default() -> Self {
        Self::new()
    }
}

// ---------------------------------------------------------------------------
// Vehicle catalog
// ---------------------------------------------------------------------------

/// Every vehicle the Prologue catalog knows, drivable or not.
///
/// [`VehicleArchetype::Train`] is a prop: the locomotive is animated by
/// [`Train`] and has no handling row, wheel binding or mesh binding here.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum VehicleArchetype {
    /// The getaway SUV (`rancherxl`).
    Suv,
    /// The pursuit cruiser (`policeold1`).
    Cruiser,
    /// A four-door sedan (`asea`).
    Sedan,
    /// A panel van (`burrito`).
    Van,
    /// A motorcycle (`bati`). It runs the shared four-wheel solver as a
    /// pinned approximation; see [`BIKE_TRACK`].
    Bike,
    /// The locomotive: a kinematic prop, not a drivable vehicle.
    Train,
}

impl VehicleArchetype {
    /// Every archetype, in catalog order.
    pub const ALL: [Self; 6] = [
        Self::Suv,
        Self::Cruiser,
        Self::Sedan,
        Self::Van,
        Self::Bike,
        Self::Train,
    ];

    /// The archetypes with a handling row that can be spawned as a [`Car`].
    pub const DRIVABLE: [Self; 5] = [
        Self::Suv,
        Self::Cruiser,
        Self::Sedan,
        Self::Van,
        Self::Bike,
    ];

    pub const fn is_drivable(self) -> bool {
        !matches!(self, Self::Train)
    }

    /// The catalog entry, or `None` for the train prop.
    pub const fn spec(self) -> Option<&'static VehicleSpec> {
        match self {
            Self::Suv => Some(&SUV_SPEC),
            Self::Cruiser => Some(&CRUISER_SPEC),
            Self::Sedan => Some(&SEDAN_SPEC),
            Self::Van => Some(&VAN_SPEC),
            Self::Bike => Some(&BIKE_SPEC),
            Self::Train => None,
        }
    }
}

/// Track the bike's solver chassis runs: the narrowest track
/// [`ChassisGeometry`] accepts (0.5 m).
///
/// # The bike is a documented four-contact approximation
///
/// A real motorcycle is a single track: its two wheels are in one plane and it
/// steers by leaning. The Prologue's only vehicle solver is
/// [`FourWheelVehicle`], whose wheel array is a fixed `[WheelState; 4]` with no
/// lean or single-track degree of freedom, so a true two-wheel model would
/// need a new solver in `ow_gameplay` - outside this file's ownership. What
/// the catalog does instead:
///
/// - the solver chassis runs a 0.5 m track, so each axle has two contact
///   patches 0.25 m either side of the centreline: the bike is simulated as a
///   very narrow four-wheeler, with the car solver's roll resistance;
/// - only two wheels are drawn, both on the centreline (front and rear), using
///   the average health of each solver axle pair;
/// - a zero track is *not* representable: the solver treats a non-positive
///   chassis length as malformed and falls back to the 1.70 m car chassis, so
///   0.5 m is the honest closest stance rather than a silent four-wheel bike.
///
/// `the_bike_is_a_pinned_two_wheel_approximation` pins all of this; the
/// handling itself is therefore an approximation, not a motorcycle model.
pub const BIKE_TRACK: f32 = 0.5;

/// One authored handling row: the tuning numbers a catalog entry drives with.
///
/// This is the Prologue's own row shape, not a `handling.dat` line: it carries
/// exactly the fields the catalog sets explicitly, and
/// [`HandlingRow::to_handling`] fills the rest from [`HandlingConfig::default`].
/// Values are *not* sanitised here: the solver's existing sanitiser runs when
/// the [`FourWheelVehicle`] is constructed (and every step), exactly as it does
/// for every other car, so a hostile row reaches it unchanged.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct HandlingRow {
    pub mass: f32,
    pub drive_force: f32,
    pub brake_force: f32,
    pub steering_lock: f32,
    pub tire_grip_lateral: f32,
    pub tire_grip_longitudinal: f32,
    pub drivetrain: DrivetrainType,
    pub drive_bias_front: f32,
    pub gear_ratios: [f32; 7],
    pub chassis: ChassisGeometry,
    pub suspension_stiffness: f32,
    pub suspension_comp_damping: f32,
    pub suspension_rebound_damping: f32,
    pub suspension_travel: f32,
    pub suspension_rest_length: f32,
    pub anti_roll_bar_stiffness: f32,
}

impl HandlingRow {
    /// The getaway SUV's row: exactly the values [`Car::suv_handling`] builds.
    pub const fn suv() -> Self {
        Self {
            mass: 2100.0,
            drive_force: 8200.0,
            brake_force: 12000.0,
            steering_lock: 0.58,
            tire_grip_lateral: 1.15,
            // `HandlingConfig::default` is not const; this is its longitudinal
            // grip, pinned by `catalog_suv_row_reproduces_the_legacy_baseline`.
            tire_grip_longitudinal: 1.35,
            drivetrain: DrivetrainType::AllWheelDrive,
            drive_bias_front: 0.4,
            gear_ratios: [-3.0, 3.4, 2.2, 1.55, 1.15, 0.92, 0.78],
            // The historical fixed chassis; pinned against
            // `ChassisGeometry::default()`.
            chassis: ChassisGeometry {
                track: 1.70,
                wheelbase: 2.70,
                wheel_radius: 0.34,
                mount_height: 0.35,
            },
            // Car suspension defaults (`HandlingConfig::default` is not const;
            // pinned by the SUV baseline test).
            suspension_stiffness: 38000.0,
            suspension_comp_damping: 3400.0,
            suspension_rebound_damping: 4200.0,
            suspension_travel: 0.22,
            suspension_rest_length: 0.45,
            anti_roll_bar_stiffness: 9500.0,
        }
    }

    /// The pursuit cruiser's row. Pursuit cars share the SUV baseline today,
    /// so the catalog does too.
    pub const fn cruiser() -> Self {
        Self::suv()
    }

    /// A mid-size rear-drive sedan.
    pub const fn sedan() -> Self {
        Self {
            mass: 1500.0,
            drive_force: 6200.0,
            brake_force: 9500.0,
            steering_lock: 0.62,
            tire_grip_lateral: 1.20,
            tire_grip_longitudinal: 1.30,
            drivetrain: DrivetrainType::RearWheelDrive,
            drive_bias_front: 0.0,
            gear_ratios: [-3.0, 3.5, 2.1, 1.5, 1.1, 0.9, 0.75],
            chassis: ChassisGeometry {
                track: 1.56,
                wheelbase: 2.72,
                wheel_radius: 0.33,
                mount_height: 0.35,
            },
            suspension_stiffness: 38000.0,
            suspension_comp_damping: 3400.0,
            suspension_rebound_damping: 4200.0,
            suspension_travel: 0.22,
            suspension_rest_length: 0.45,
            anti_roll_bar_stiffness: 9500.0,
        }
    }

    /// A heavy front-drive panel van.
    pub const fn van() -> Self {
        Self {
            mass: 2400.0,
            drive_force: 7200.0,
            brake_force: 10500.0,
            steering_lock: 0.55,
            tire_grip_lateral: 1.05,
            tire_grip_longitudinal: 1.25,
            drivetrain: DrivetrainType::FrontWheelDrive,
            drive_bias_front: 1.0,
            gear_ratios: [-3.4, 4.0, 2.4, 1.6, 1.15, 0.9, 0.72],
            chassis: ChassisGeometry {
                track: 1.74,
                wheelbase: 3.20,
                wheel_radius: 0.36,
                mount_height: 0.38,
            },
            suspension_stiffness: 38000.0,
            suspension_comp_damping: 3400.0,
            suspension_rebound_damping: 4200.0,
            suspension_travel: 0.22,
            suspension_rest_length: 0.45,
            anti_roll_bar_stiffness: 9500.0,
        }
    }

    /// A light rear-drive motorcycle. The track is the solver's minimum; see
    /// [`BIKE_TRACK`].
    ///
    /// The suspension is deliberately soft and short: the solver's car
    /// defaults (38 kN/m springs) are grossly stiff for a 220 kg bike and make
    /// it pogo metres into the air instead of driving. The stiffness stays
    /// above the solver's support requirement
    /// (`mass * g / (4 * travel * 0.8)` = 4,496 N/m) so the row is used as
    /// written rather than boosted behind its back.
    pub const fn bike() -> Self {
        Self {
            mass: 220.0,
            drive_force: 2300.0,
            brake_force: 3600.0,
            steering_lock: 0.70,
            tire_grip_lateral: 1.35,
            tire_grip_longitudinal: 1.30,
            drivetrain: DrivetrainType::RearWheelDrive,
            drive_bias_front: 0.0,
            gear_ratios: [-2.8, 3.2, 2.1, 1.5, 1.1, 0.9, 0.7],
            chassis: ChassisGeometry {
                track: BIKE_TRACK,
                wheelbase: 1.42,
                wheel_radius: 0.31,
                mount_height: 0.30,
            },
            suspension_stiffness: 4600.0,
            suspension_comp_damping: 400.0,
            suspension_rebound_damping: 500.0,
            suspension_travel: 0.15,
            suspension_rest_length: 0.28,
            anti_roll_bar_stiffness: 2000.0,
        }
    }

    /// The solver config this row describes. Unset fields stay at
    /// [`HandlingConfig::default`].
    pub fn to_handling(self) -> HandlingConfig {
        HandlingConfig {
            chassis: self.chassis,
            mass: self.mass,
            drivetrain: self.drivetrain,
            drive_bias_front: self.drive_bias_front,
            gear_ratios: self.gear_ratios,
            drive_force: self.drive_force,
            brake_force: self.brake_force,
            steering_lock: self.steering_lock,
            tire_grip_lateral: self.tire_grip_lateral,
            tire_grip_longitudinal: self.tire_grip_longitudinal,
            suspension_stiffness: self.suspension_stiffness,
            suspension_comp_damping: self.suspension_comp_damping,
            suspension_rebound_damping: self.suspension_rebound_damping,
            suspension_travel: self.suspension_travel,
            suspension_rest_length: self.suspension_rest_length,
            anti_roll_bar_stiffness: self.anti_roll_bar_stiffness,
            ..HandlingConfig::default()
        }
    }
}

/// How an archetype's real wheels map onto the shared four-wheel solver.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WheelLayout {
    /// One real wheel per solver corner.
    Four,
    /// Two real wheels (front and rear). The solver still simulates four
    /// contacts; see [`BIKE_TRACK`].
    Two,
}

/// Per-archetype wheel binding: how many real wheels the vehicle has and which
/// solver corners the drawn wheels use.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WheelBinding {
    pub layout: WheelLayout,
}

impl WheelBinding {
    /// Solver corner indices drawn for each real wheel.
    ///
    /// A two-wheel layout draws the front-left and rear-left corners on the
    /// centreline: the solver's left/right pair of each axle is one real wheel.
    pub const fn drawn(self) -> &'static [usize] {
        match self.layout {
            WheelLayout::Four => &[0, 1, 2, 3],
            WheelLayout::Two => &[0, 2],
        }
    }

    pub const fn wheel_count(self) -> usize {
        match self.layout {
            WheelLayout::Four => 4,
            WheelLayout::Two => 2,
        }
    }
}

/// The procedural body an archetype draws when no real model asset exists.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BodyBinding {
    /// The shared SUV silhouette (the cruiser reuses it plus its siren bar).
    Suv,
    Sedan,
    Van,
    Bike,
}

impl BodyBinding {
    /// The body mesh, built once per process and shared by every car with the
    /// same binding.
    fn fallback_mesh(self) -> &'static MeshBuf {
        match self {
            Self::Suv => fallback_suv_body(),
            Self::Sedan => {
                static MESH: std::sync::OnceLock<MeshBuf> = std::sync::OnceLock::new();
                MESH.get_or_init(build_sedan_body)
            }
            Self::Van => {
                static MESH: std::sync::OnceLock<MeshBuf> = std::sync::OnceLock::new();
                MESH.get_or_init(build_van_body)
            }
            Self::Bike => {
                static MESH: std::sync::OnceLock<MeshBuf> = std::sync::OnceLock::new();
                MESH.get_or_init(build_bike_body)
            }
        }
    }
}

/// One catalog entry: the handling row, wheel and mesh bindings, and spawn
/// identity of an archetype.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct VehicleSpec {
    pub archetype: VehicleArchetype,
    /// The model name assets are looked up by: a real GTA model when the owner
    /// has it locally, the procedural silhouette otherwise.
    pub model: &'static str,
    pub row: HandlingRow,
    pub wheels: WheelBinding,
    pub body: BodyBinding,
    /// Half body width used by the road kerb clamp, metres.
    pub half_width: f32,
    pub max_health: f32,
}

static SUV_SPEC: VehicleSpec = VehicleSpec {
    archetype: VehicleArchetype::Suv,
    model: "rancherxl",
    row: HandlingRow::suv(),
    wheels: WheelBinding {
        layout: WheelLayout::Four,
    },
    body: BodyBinding::Suv,
    half_width: SUV_HALF_WIDTH,
    max_health: 1000.0,
};

static CRUISER_SPEC: VehicleSpec = VehicleSpec {
    archetype: VehicleArchetype::Cruiser,
    model: "policeold1",
    row: HandlingRow::cruiser(),
    wheels: WheelBinding {
        layout: WheelLayout::Four,
    },
    body: BodyBinding::Suv,
    half_width: SUV_HALF_WIDTH,
    max_health: 320.0,
};

static SEDAN_SPEC: VehicleSpec = VehicleSpec {
    archetype: VehicleArchetype::Sedan,
    model: "asea",
    row: HandlingRow::sedan(),
    wheels: WheelBinding {
        layout: WheelLayout::Four,
    },
    body: BodyBinding::Sedan,
    half_width: 0.90,
    max_health: 800.0,
};

static VAN_SPEC: VehicleSpec = VehicleSpec {
    archetype: VehicleArchetype::Van,
    model: "burrito",
    row: HandlingRow::van(),
    wheels: WheelBinding {
        layout: WheelLayout::Four,
    },
    body: BodyBinding::Van,
    half_width: 1.00,
    max_health: 900.0,
};

static BIKE_SPEC: VehicleSpec = VehicleSpec {
    archetype: VehicleArchetype::Bike,
    model: "bati",
    row: HandlingRow::bike(),
    wheels: WheelBinding {
        layout: WheelLayout::Two,
    },
    body: BodyBinding::Bike,
    half_width: 0.16,
    max_health: 350.0,
};

/// A place a catalog archetype can spawn, in level space.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SpawnMarker {
    pub archetype: VehicleArchetype,
    pub pos: Vec3,
    pub yaw: f32,
    /// Human-readable purpose, e.g. "getaway".
    pub label: &'static str,
}

/// Catalog spawn markers.
///
/// The SUV and cruiser keep their existing level positions; the new archetypes
/// are parked along the escape road, inside the kerbs. The train has no marker:
/// it is a prop on rails, not a spawnable vehicle.
pub const SPAWN_MARKERS: [SpawnMarker; 5] = [
    SpawnMarker {
        archetype: VehicleArchetype::Suv,
        pos: crate::level::SUV_SPAWN,
        yaw: crate::level::SUV_SPAWN_YAW,
        label: "getaway",
    },
    SpawnMarker {
        archetype: VehicleArchetype::Cruiser,
        pos: crate::level::POLICE_ARRIVAL[0].0,
        yaw: crate::level::POLICE_ARRIVAL[0].1,
        label: "pursuit",
    },
    SpawnMarker {
        archetype: VehicleArchetype::Sedan,
        pos: Vec3::new(ROAD_HALF_WIDTH - 3.0, 0.0, -120.0),
        yaw: std::f32::consts::PI,
        label: "parked sedan",
    },
    SpawnMarker {
        archetype: VehicleArchetype::Van,
        pos: Vec3::new(-ROAD_HALF_WIDTH + 3.0, 0.0, -190.0),
        yaw: std::f32::consts::PI,
        label: "parked van",
    },
    SpawnMarker {
        archetype: VehicleArchetype::Bike,
        pos: Vec3::new(-3.0, 0.0, -260.0),
        yaw: std::f32::consts::PI,
        label: "parked bike",
    },
];

/// Every catalog spawn marker.
pub fn spawn_markers() -> &'static [SpawnMarker] {
    &SPAWN_MARKERS
}

/// Procedural four-door sedan (`asea` fallback).
fn build_sedan_body() -> MeshBuf {
    let body = Vec4::new(0.36, 0.11, 0.10, 1.0);
    let glass = Vec4::new(0.10, 0.13, 0.16, 1.0);
    let trim = Vec4::new(0.10, 0.10, 0.11, 1.0);
    let tyre = Vec4::new(0.045, 0.045, 0.05, 1.0);
    let mut m = MeshBuf::new();

    // Lower body, hood and trunk.
    m.aabb(Vec3::new(0.0, 0.62, 0.0), Vec3::new(0.86, 0.26, 2.30), body, 1.0);
    m.aabb(Vec3::new(0.0, 0.86, 1.55), Vec3::new(0.82, 0.10, 0.72), body, 1.0);
    m.aabb(Vec3::new(0.0, 0.86, -1.62), Vec3::new(0.82, 0.10, 0.62), body, 1.0);
    // Cabin and glass.
    m.aabb(Vec3::new(0.0, 1.10, -0.10), Vec3::new(0.78, 0.24, 1.15), body, 1.0);
    m.aabb(Vec3::new(0.0, 1.12, 1.02), Vec3::new(0.74, 0.18, 0.04), glass, 1.0);
    m.aabb(Vec3::new(0.0, 1.12, -1.22), Vec3::new(0.74, 0.16, 0.04), glass, 1.0);
    for side in [-1.0f32, 1.0] {
        m.aabb(
            Vec3::new(side * 0.79, 1.13, -0.10),
            Vec3::new(0.02, 0.15, 0.95),
            glass,
            1.0,
        );
    }
    // Bumpers.
    m.aabb(Vec3::new(0.0, 0.50, 2.34), Vec3::new(0.88, 0.10, 0.08), trim, 1.0);
    m.aabb(Vec3::new(0.0, 0.50, -2.34), Vec3::new(0.88, 0.10, 0.08), trim, 1.0);
    // Baked wheels, closed on both sidewalls like the SUV silhouette.
    for sx in [-1.0f32, 1.0] {
        for sz in [-1.45f32, 1.45] {
            let (inner_x, outer_x) = (sx * 0.72, sx * 0.88);
            let (outward, inward) = if sx > 0.0 {
                (Vec3::RIGHT, Vec3::LEFT)
            } else {
                (Vec3::LEFT, Vec3::RIGHT)
            };
            m.cylinder(
                Vec3::new(inner_x, 0.33, sz),
                Vec3::new(outer_x, 0.33, sz),
                0.33,
                0.33,
                12,
                tyre,
            );
            m.disc(Vec3::new(outer_x, 0.33, sz), outward, 0.33, 12, tyre);
            m.disc(Vec3::new(inner_x, 0.33, sz), inward, 0.33, 12, tyre);
        }
    }
    m
}

/// Procedural panel van (`burrito` fallback).
fn build_van_body() -> MeshBuf {
    let body = Vec4::new(0.68, 0.68, 0.66, 1.0);
    let glass = Vec4::new(0.10, 0.13, 0.16, 1.0);
    let trim = Vec4::new(0.10, 0.10, 0.11, 1.0);
    let tyre = Vec4::new(0.045, 0.045, 0.05, 1.0);
    let mut m = MeshBuf::new();

    // Cab, long cargo box and rear doors.
    m.aabb(Vec3::new(0.0, 0.72, 1.55), Vec3::new(0.95, 0.34, 0.95), body, 1.0);
    m.aabb(Vec3::new(0.0, 1.28, -0.55), Vec3::new(0.97, 0.72, 2.05), body, 1.0);
    m.aabb(Vec3::new(0.0, 1.22, 1.75), Vec3::new(0.92, 0.42, 0.72), body, 1.0);
    // Windscreen and cab side glass.
    m.aabb(Vec3::new(0.0, 1.35, 2.40), Vec3::new(0.85, 0.26, 0.05), glass, 1.0);
    for side in [-1.0f32, 1.0] {
        m.aabb(
            Vec3::new(side * 0.94, 1.32, 1.75),
            Vec3::new(0.02, 0.22, 0.55),
            glass,
            1.0,
        );
    }
    // Bumpers and rear door seam.
    m.aabb(Vec3::new(0.0, 1.15, -2.62), Vec3::new(0.90, 0.55, 0.04), trim, 1.0);
    m.aabb(Vec3::new(0.0, 0.52, 2.55), Vec3::new(0.96, 0.12, 0.08), trim, 1.0);
    m.aabb(Vec3::new(0.0, 0.52, -2.68), Vec3::new(0.96, 0.12, 0.08), trim, 1.0);
    // Wheels.
    for sx in [-1.0f32, 1.0] {
        for sz in [-1.70f32, 1.70] {
            let (inner_x, outer_x) = (sx * 0.80, sx * 0.94);
            let (outward, inward) = if sx > 0.0 {
                (Vec3::RIGHT, Vec3::LEFT)
            } else {
                (Vec3::LEFT, Vec3::RIGHT)
            };
            m.cylinder(
                Vec3::new(inner_x, 0.36, sz),
                Vec3::new(outer_x, 0.36, sz),
                0.36,
                0.36,
                12,
                tyre,
            );
            m.disc(Vec3::new(outer_x, 0.36, sz), outward, 0.36, 12, tyre);
            m.disc(Vec3::new(inner_x, 0.36, sz), inward, 0.36, 12, tyre);
        }
    }
    m
}

/// Procedural motorcycle (`bati` fallback).
///
/// No wheels are baked: the two-wheel overlay in [`Car::append_bike_wheels`]
/// draws them on the centreline.
fn build_bike_body() -> MeshBuf {
    let body = Vec4::new(0.12, 0.14, 0.20, 1.0);
    let trim = Vec4::new(0.30, 0.30, 0.32, 1.0);
    let dark = Vec4::new(0.05, 0.05, 0.06, 1.0);
    let mut m = MeshBuf::new();

    // Engine block and gearbox.
    m.aabb(Vec3::new(0.0, 0.42, 0.0), Vec3::new(0.16, 0.16, 0.24), trim, 1.0);
    // Fuel tank.
    m.aabb(Vec3::new(0.0, 0.64, 0.16), Vec3::new(0.14, 0.10, 0.34), body, 1.0);
    // Seat.
    m.aabb(Vec3::new(0.0, 0.70, -0.36), Vec3::new(0.11, 0.05, 0.26), dark, 1.0);
    // Front fork, handlebar and headstock.
    m.aabb(Vec3::new(0.0, 0.55, 0.62), Vec3::new(0.04, 0.28, 0.05), trim, 1.0);
    m.aabb(Vec3::new(0.0, 0.93, 0.62), Vec3::new(0.30, 0.025, 0.025), trim, 1.0);
    // Rear swingarm and exhaust.
    m.aabb(Vec3::new(0.0, 0.38, -0.56), Vec3::new(0.05, 0.05, 0.36), trim, 1.0);
    m.aabb(
        Vec3::new(0.12, 0.30, -0.36),
        Vec3::new(0.04, 0.04, 0.30),
        Vec4::new(0.32, 0.30, 0.26, 1.0),
        1.0,
    );
    m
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

    /// The local build is the same picture as the baked one: applying the
    /// returned model to every local vertex reproduces the world vertex, and
    /// road-space skid marks are not part of the car's run.
    #[test]
    fn local_build_reproduces_the_baked_car_under_its_model() {
        let mut car = Car::suv(Vec3::new(3.0, 0.0, -2.0), 0.9);
        car.ground_y = 0.4;
        car.skids.push(SkidSegment::new(
            Vec3::ZERO,
            Vec3::new(1.0, 0.0, 0.0),
            0.8,
        ));

        let mut baked = MeshBuf::new();
        car.build(&mut baked, None);
        let mut local = MeshBuf::new();
        let model = car.build_local(&mut local, None);

        assert_eq!(
            baked.verts.len() - local.verts.len(),
            4,
            "only the skid quad stays out of the local run"
        );
        for (l, w) in local.verts.iter().zip(&baked.verts) {
            let placed = model.transform_point(l.position);
            assert!(
                (placed - w.position).length() < 1e-4,
                "local {placed:?} does not reproduce baked {:?}",
                w.position
            );
            let normal = model.transform_vector(l.normal).normalize();
            assert!(
                (normal - w.normal).length() < 1e-4,
                "local normal {normal:?} does not reproduce {:?}",
                w.normal
            );
        }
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

    // -- vehicle catalog ---------------------------------------------------

    /// One catalog car at its own handling and a level pose.
    fn catalog_car(archetype: VehicleArchetype) -> Car {
        Car::from_archetype(archetype, Vec3::ZERO, 0.0)
            .unwrap_or_else(|| panic!("{archetype:?} must be drivable"))
    }

    /// Field-by-field equality: `HandlingConfig` deliberately has no
    /// `PartialEq` (it is a tuning bag, not a value type).
    fn assert_same_handling(actual: &HandlingConfig, expected: &HandlingConfig) {
        assert_eq!(actual.chassis, expected.chassis);
        assert_eq!(actual.mass, expected.mass);
        assert_eq!(actual.drag_coefficient, expected.drag_coefficient);
        assert_eq!(actual.downforce_mult, expected.downforce_mult);
        assert_eq!(actual.drivetrain, expected.drivetrain);
        assert_eq!(actual.drive_bias_front, expected.drive_bias_front);
        assert_eq!(actual.gear_count, expected.gear_count);
        assert_eq!(actual.gear_ratios, expected.gear_ratios);
        assert_eq!(actual.final_drive_ratio, expected.final_drive_ratio);
        assert_eq!(actual.drive_force, expected.drive_force);
        assert_eq!(actual.brake_force, expected.brake_force);
        assert_eq!(actual.handbrake_force, expected.handbrake_force);
        assert_eq!(actual.steering_lock, expected.steering_lock);
        assert_eq!(actual.suspension_stiffness, expected.suspension_stiffness);
        assert_eq!(
            actual.suspension_comp_damping,
            expected.suspension_comp_damping
        );
        assert_eq!(
            actual.suspension_rebound_damping,
            expected.suspension_rebound_damping
        );
        assert_eq!(actual.suspension_travel, expected.suspension_travel);
        assert_eq!(
            actual.suspension_rest_length,
            expected.suspension_rest_length
        );
        assert_eq!(
            actual.anti_roll_bar_stiffness,
            expected.anti_roll_bar_stiffness
        );
        assert_eq!(actual.tire_grip_lateral, expected.tire_grip_lateral);
        assert_eq!(
            actual.tire_grip_longitudinal,
            expected.tire_grip_longitudinal
        );
    }

    /// Accelerate, turn and brake one catalog car, asserting each phase.
    fn assert_drives_brakes_and_turns(archetype: VehicleArchetype) {
        let mut car = catalog_car(archetype);
        let start = car.pos();

        // Accelerate: the car must gain speed and move forward.
        for _ in 0..120 {
            car.drive(1.0 / 60.0, 1.0, 0.0, false, 0.0, 0.0);
        }
        let cruise = car.speed();
        assert!(cruise > 1.0, "{archetype:?} did not accelerate: {cruise} m/s");
        assert!(
            car.pos().z > start.z + 0.5,
            "{archetype:?} did not move forward: {:?} -> {:?}",
            start,
            car.pos()
        );

        // Turn: the heading must leave the straight line. The solver's yaw
        // response is gentle (especially for the narrow bike), so this holds
        // the wheel over a long phase and checks the heading really moved.
        let heading = car.vehicle.forward_vector();
        for _ in 0..300 {
            car.drive(1.0 / 60.0, 0.6, 0.0, false, 1.0, 0.0);
        }
        let turned = car.vehicle.forward_vector();
        assert!(
            heading.dot(&turned) < 0.99,
            "{archetype:?} did not turn (dot {})",
            heading.dot(&turned)
        );

        // Brake: forward speed must at least halve; holding the pedal after
        // that may select reverse, which is still a decrease.
        let before = car.vehicle.linear_velocity.dot(&car.vehicle.forward_vector());
        for _ in 0..90 {
            car.drive(1.0 / 60.0, 0.0, 1.0, false, 0.0, 0.0);
        }
        let after = car.vehicle.linear_velocity.dot(&car.vehicle.forward_vector());
        assert!(
            after < before * 0.5,
            "{archetype:?} did not brake: {before} -> {after}"
        );
    }

    /// A short mixed segment from the archetype's spawn marker: the in-module
    /// stand-in for the shared smoke run (`smoke.rs` is outside this package's
    /// file ownership). Every frame must stay finite and the segment must end
    /// with a buildable mesh.
    fn smoke_segment(archetype: VehicleArchetype) {
        let marker = spawn_markers()
            .iter()
            .find(|marker| marker.archetype == archetype)
            .copied()
            .expect("every drivable archetype has a spawn marker");
        let mut car = Car::from_archetype(archetype, marker.pos, marker.yaw)
            .expect("drivable archetype");
        let start = car.pos();
        let mut peak = 0.0f32;
        for frame in 0..240 {
            let throttle = if frame < 150 { 0.8 } else { 0.0 };
            let brake = if frame >= 180 { 0.7 } else { 0.0 };
            let steer = if (60..120).contains(&frame) { 0.45 } else { 0.0 };
            car.drive(1.0 / 60.0, throttle, brake, false, steer, 0.0);
            let p = car.pos();
            assert!(
                p.x.is_finite() && p.y.is_finite() && p.z.is_finite(),
                "{archetype:?} frame {frame}: position {p:?}"
            );
            assert!(car.yaw.is_finite(), "{archetype:?} frame {frame}: yaw");
            peak = peak.max(car.speed());
        }
        assert!(peak > 1.0, "{archetype:?} never moved");
        assert!(
            dist_xz(start, car.pos()) > 0.5,
            "{archetype:?} ended where it started"
        );

        let mut mesh = MeshBuf::new();
        car.build(&mut mesh, None);
        assert!(!mesh.is_empty(), "{archetype:?} built no mesh");
        for v in &mesh.verts {
            assert!(
                v.position.x.is_finite() && v.position.y.is_finite() && v.position.z.is_finite(),
                "{archetype:?}: non-finite vertex {:?}",
                v.position
            );
        }
    }

    #[test]
    fn catalog_lists_every_archetype_once() {
        let mut seen: Vec<VehicleArchetype> = Vec::new();
        for archetype in VehicleArchetype::ALL {
            assert!(!seen.contains(&archetype), "{archetype:?} listed twice");
            seen.push(archetype);
        }
        assert_eq!(seen.len(), 6);
        for archetype in VehicleArchetype::DRIVABLE {
            assert!(archetype.is_drivable());
            let spec = archetype.spec().expect("drivable archetypes have a spec");
            assert_eq!(spec.archetype, archetype);
            assert!(!spec.model.is_empty());
        }
        assert_eq!(
            VehicleArchetype::ALL
                .iter()
                .filter(|a| a.is_drivable())
                .count(),
            VehicleArchetype::DRIVABLE.len()
        );
    }

    #[test]
    fn catalog_spawn_markers_cover_every_drivable_archetype() {
        for archetype in VehicleArchetype::DRIVABLE {
            let markers: Vec<_> = spawn_markers()
                .iter()
                .filter(|marker| marker.archetype == archetype)
                .collect();
            assert_eq!(markers.len(), 1, "{archetype:?} must spawn at one marker");
            let marker = markers[0];
            assert!(
                marker.pos.x.is_finite() && marker.pos.y.is_finite() && marker.pos.z.is_finite()
            );
            assert!(
                marker.pos.x.abs() < ROAD_HALF_WIDTH,
                "{archetype:?} spawns off the road"
            );
            assert!(
                (crate::level::ROAD_END_Z..=crate::level::ROAD_START_Z).contains(&marker.pos.z),
                "{archetype:?} spawns off the escape road at z={}",
                marker.pos.z
            );
            assert!(marker.yaw.is_finite());
            let car = Car::from_archetype(marker.archetype, marker.pos, marker.yaw)
                .expect("drivable archetype");
            assert_eq!(car.archetype, archetype);
        }
        for marker in spawn_markers() {
            assert!(
                marker.archetype.is_drivable(),
                "the train is a prop, not a spawn"
            );
        }
    }

    #[test]
    fn train_stays_a_prop() {
        assert!(!VehicleArchetype::Train.is_drivable());
        assert!(VehicleArchetype::Train.spec().is_none());
        assert!(Car::from_archetype(VehicleArchetype::Train, Vec3::ZERO, 0.0).is_none());
        assert!(spawn_markers()
            .iter()
            .all(|marker| marker.archetype != VehicleArchetype::Train));

        // The prop itself still animates on its rail.
        let mut train = Train::new();
        train.start(12.0);
        let x = train.pos.x;
        train.update(0.5);
        assert!(train.pos.x > x);
    }

    #[test]
    fn catalog_suv_row_reproduces_the_legacy_baseline() {
        let spec = VehicleArchetype::Suv.spec().expect("suv spec");
        assert_eq!(spec.row.chassis, ChassisGeometry::default());
        let mapped = spec.row.to_handling();
        assert_same_handling(&mapped, &Car::suv_handling());

        // The catalog constructor is the legacy one, field for field.
        let catalog = catalog_car(VehicleArchetype::Suv);
        let legacy = Car::suv(Vec3::ZERO, 0.0);
        assert_eq!(catalog.model, legacy.model);
        assert_eq!(catalog.max_health, legacy.max_health);
        assert_eq!(catalog.archetype, VehicleArchetype::Suv);
        assert_same_handling(&catalog.vehicle.handling, &legacy.vehicle.handling);
        assert_eq!(catalog.vehicle.position, legacy.vehicle.position);
        assert_eq!(catalog.vehicle.rotation, legacy.vehicle.rotation);
        assert_eq!(catalog.wheel_setup(), legacy.wheel_setup());
    }

    #[test]
    fn catalog_wheel_bindings_follow_the_solver_chassis() {
        for archetype in VehicleArchetype::DRIVABLE {
            let spec = archetype.spec().expect("drivable spec");
            let car = catalog_car(archetype);
            let chassis = car.vehicle.handling.chassis;
            assert_eq!(
                chassis, spec.row.chassis,
                "{archetype:?}: a legal row must survive the sanitiser unchanged"
            );
            // The solver always has four contacts, whatever the real vehicle.
            assert_eq!(car.vehicle.wheels.len(), 4, "{archetype:?}");
            for wheel in &car.vehicle.wheels {
                assert!((wheel.relative_mount_point.x.abs() - chassis.half_track()).abs() < 1e-6);
                assert!(
                    (wheel.relative_mount_point.z.abs() - chassis.half_wheelbase()).abs() < 1e-6
                );
                assert_eq!(wheel.wheel_radius, chassis.wheel_radius);
            }
            let expected_wheels = if archetype == VehicleArchetype::Bike {
                2
            } else {
                4
            };
            assert_eq!(spec.wheels.wheel_count(), expected_wheels, "{archetype:?}");
        }
    }

    #[test]
    fn sedan_handling_row_maps_to_the_solver() {
        let spec = VehicleArchetype::Sedan.spec().expect("sedan spec");
        let mapped = spec.row.to_handling();
        assert_eq!(mapped.mass, 1500.0);
        assert_eq!(mapped.drivetrain, DrivetrainType::RearWheelDrive);
        assert_eq!(mapped.drive_bias_front, 0.0);
        assert_eq!(mapped.chassis.track, 1.56);
        assert_eq!(mapped.gear_ratios, spec.row.gear_ratios);

        let car = catalog_car(VehicleArchetype::Sedan);
        assert_same_handling(&car.vehicle.handling, &mapped);
        assert_eq!(car.model, "asea");
        assert_eq!(car.max_health, spec.max_health);
    }

    #[test]
    fn van_handling_row_maps_to_the_solver() {
        let spec = VehicleArchetype::Van.spec().expect("van spec");
        let mapped = spec.row.to_handling();
        assert_eq!(mapped.mass, 2400.0);
        assert_eq!(mapped.drivetrain, DrivetrainType::FrontWheelDrive);
        assert_eq!(mapped.drive_bias_front, 1.0);
        assert_eq!(mapped.chassis.wheelbase, 3.20);

        let car = catalog_car(VehicleArchetype::Van);
        assert_same_handling(&car.vehicle.handling, &mapped);
        assert_eq!(car.model, "burrito");
        assert_eq!(car.max_health, spec.max_health);
    }

    #[test]
    fn bike_handling_row_maps_to_the_solver() {
        let spec = VehicleArchetype::Bike.spec().expect("bike spec");
        let mapped = spec.row.to_handling();
        assert_eq!(mapped.mass, 220.0);
        assert_eq!(mapped.drivetrain, DrivetrainType::RearWheelDrive);
        assert_eq!(mapped.chassis.track, BIKE_TRACK);
        // The bike's soft springs must survive the solver's support check as
        // written; a stiffer required minimum would silently re-tune the row.
        assert_eq!(mapped.suspension_stiffness, 4600.0);
        assert_eq!(mapped.suspension_travel, 0.15);
        assert!(
            mapped.suspension_stiffness
                >= mapped.mass * 9.81 / (4.0 * mapped.suspension_travel * 0.8)
        );

        let car = catalog_car(VehicleArchetype::Bike);
        assert_same_handling(&car.vehicle.handling, &mapped);
        assert_eq!(car.model, "bati");
        assert_eq!(car.max_health, spec.max_health);
    }

    #[test]
    fn sedan_drives_brakes_and_turns() {
        assert_drives_brakes_and_turns(VehicleArchetype::Sedan);
        smoke_segment(VehicleArchetype::Sedan);
    }

    #[test]
    fn van_drives_brakes_and_turns() {
        assert_drives_brakes_and_turns(VehicleArchetype::Van);
        smoke_segment(VehicleArchetype::Van);
    }

    #[test]
    fn bike_drives_brakes_and_turns() {
        assert_drives_brakes_and_turns(VehicleArchetype::Bike);
        smoke_segment(VehicleArchetype::Bike);
    }

    #[test]
    fn hostile_handling_rows_reach_the_existing_sanitiser() {
        let hostile = HandlingRow {
            mass: f32::NAN,
            drive_force: f32::INFINITY,
            brake_force: -10.0,
            steering_lock: f32::NAN,
            tire_grip_lateral: f32::NAN,
            tire_grip_longitudinal: -1.0,
            drivetrain: DrivetrainType::RearWheelDrive,
            drive_bias_front: f32::NAN,
            gear_ratios: [f32::NAN; 7],
            chassis: ChassisGeometry {
                track: f32::NAN,
                wheelbase: 0.0,
                wheel_radius: -2.0,
                mount_height: f32::INFINITY,
            },
            suspension_stiffness: f32::NAN,
            suspension_comp_damping: -1.0,
            suspension_rebound_damping: f32::INFINITY,
            suspension_travel: f32::NAN,
            suspension_rest_length: 0.01,
            anti_roll_bar_stiffness: -5.0,
        };
        let mut car = Car::from_archetype_with_handling(
            VehicleArchetype::Sedan,
            Vec3::ZERO,
            0.0,
            hostile.to_handling(),
        )
        .expect("the sedan is drivable");

        // The solver's own sanitiser is the authority: non-finite values fall
        // back to the defaults, finite ones clamp to the legal range.
        let handling = &car.vehicle.handling;
        let defaults = HandlingConfig::default();
        assert_eq!(handling.chassis, ChassisGeometry::default());
        assert_eq!(handling.mass, defaults.mass);
        assert_eq!(handling.drive_force, defaults.drive_force);
        assert_eq!(handling.brake_force, 0.0, "a negative brake clamps to none");
        assert_eq!(handling.steering_lock, defaults.steering_lock);
        assert_eq!(handling.tire_grip_lateral, defaults.tire_grip_lateral);
        assert_eq!(
            handling.tire_grip_longitudinal, 0.05,
            "grip clamps to its floor"
        );
        assert_eq!(handling.drive_bias_front, 0.0, "a NaN bias is 0 for RWD");
        assert!(handling.gear_ratios.iter().all(|ratio| *ratio == 1.0));
        assert_eq!(handling.suspension_stiffness, defaults.suspension_stiffness);
        assert_eq!(handling.suspension_comp_damping, 0.0);
        assert_eq!(
            handling.suspension_rebound_damping,
            defaults.suspension_rebound_damping
        );
        assert_eq!(handling.suspension_travel, defaults.suspension_travel);
        assert!(
            (0.245..=0.247).contains(&handling.suspension_rest_length),
            "a too-short rest length is raised to the geometry minimum: {}",
            handling.suspension_rest_length
        );
        assert_eq!(handling.anti_roll_bar_stiffness, 0.0);

        // And it still drives: the hostile row cannot poison later frames.
        for _ in 0..60 {
            car.drive(1.0 / 60.0, 1.0, 0.0, false, 0.5, 0.0);
        }
        let p = car.pos();
        assert!(p.x.is_finite() && p.y.is_finite() && p.z.is_finite());
        assert!(car.yaw.is_finite());
        let mut mesh = MeshBuf::new();
        car.build(&mut mesh, None);
        assert!(!mesh.is_empty());
        assert!(mesh.verts.iter().all(|v| {
            v.position.x.is_finite() && v.position.y.is_finite() && v.position.z.is_finite()
        }));
    }

    #[test]
    fn the_bike_is_a_pinned_two_wheel_approximation() {
        let spec = VehicleArchetype::Bike.spec().expect("bike spec");
        // The catalog says two wheels...
        assert_eq!(spec.wheels.wheel_count(), 2);
        assert_eq!(spec.wheels.drawn(), &[0, 2]);

        // ...but the shared solver always simulates four contacts.
        let car = catalog_car(VehicleArchetype::Bike);
        assert_eq!(car.vehicle.wheels.len(), 4);
        let chassis = car.vehicle.handling.chassis;
        assert_eq!(chassis.track, BIKE_TRACK);
        assert_eq!(chassis.track, 0.5, "the narrowest track the solver accepts");
        for wheel in &car.vehicle.wheels {
            assert_eq!(wheel.relative_mount_point.x.abs(), chassis.half_track());
        }

        // A true zero track is not representable: the sanitiser treats a
        // non-positive chassis length as malformed and restores the car
        // default, which is why the catalog pins 0.5 m instead.
        let zero_track = HandlingRow {
            chassis: ChassisGeometry {
                track: 0.0,
                ..spec.row.chassis
            },
            ..spec.row
        };
        let zero = Car::from_archetype_with_handling(
            VehicleArchetype::Bike,
            Vec3::ZERO,
            0.0,
            zero_track.to_handling(),
        )
        .expect("bike");
        assert_eq!(
            zero.vehicle.handling.chassis.track,
            ChassisGeometry::default().track
        );

        // Only two wheels are drawn, both on the centreline, one per axle.
        let mut mesh = MeshBuf::new();
        car.append_wheels(&mut mesh, Vec3::ZERO, true);
        let wheel = Car::wheel_mesh_cached(chassis.wheel_radius);
        assert_eq!(mesh.verts.len(), wheel.verts.len() * 2);
        let per = wheel.verts.len();
        for (i, chunk) in mesh.verts.chunks_exact(per).enumerate() {
            let mean = chunk.iter().fold(Vec3::ZERO, |a, v| a + v.position) / per as f32;
            let expected_z = if i == 0 {
                chassis.half_wheelbase()
            } else {
                -chassis.half_wheelbase()
            };
            assert!(
                mean.x.abs() < 1e-4,
                "drawn bike wheel left the centreline: {}",
                mean.x
            );
            assert!((mean.z - expected_z).abs() < 1e-4, "wheel {i} at {}", mean.z);
        }
    }

    // ------------------------------------------------------------------
    // vehicle-model: deterministic model check of the four-wheel vehicle
    //
    // A fixed-seed xorshift corpus drives the prologue car with hostile
    // throttle / brake / handbrake / steer / ground-height / surface values
    // and hostile dt (NaN, infinite, negative, huge, zero). A kinematic
    // reference restates the documented motion contract and is asserted
    // after every step: a non-positive or non-finite frame is a no-op,
    // position integrates the post-step velocity exactly on a single-substep
    // brake-free frame (then the documented ground-floor and kerb clamps
    // apply), the odometer counts settled ground-plane travel, speed stays
    // inside the solver's documented cap, every observable state field stays
    // finite and every grounded wheel stays inside its friction ellipse. The
    // reference integrates its own expected position from the velocity
    // observable instead of adopting the car's output; frames whose
    // integration velocity is unobservable are re-anchored explicitly and
    // the exact-integration count is asserted against a documented minimum.
    // Separate phases pin brake-to-stop, the throttle cap, steering sign,
    // the documented reverse axis and surface recovery; a separate test runs
    // the corpus twice to prove bit-identical replay (determinism only).
    // ------------------------------------------------------------------

    /// Fixed seed of the whole corpus.
    const VEHICLE_MODEL_SEED: u32 = 0x5EED_1E55;
    /// Steps of the hostile corpus.
    const VEHICLE_MODEL_STEPS: usize = 4000;
    /// The solver's documented hard speed bound (360 km/h). `MAX_LINEAR_SPEED`
    /// is private to `ow_gameplay`, so the documented value is restated.
    const DOCUMENTED_SPEED_CAP: f32 = 100.0;
    /// Largest solver substep, restated from `FourWheelVehicle::update`
    /// (private in `ow_gameplay`): longer frames are split into
    /// `ceil(dt / SUBSTEP_DT)` steps.
    const SUBSTEP_DT: f32 = 1.0 / 60.0;
    /// Height the solver keeps the chassis origin above the ground plane
    /// (`GROUND_CLAMP_HEIGHT`, private in `ow_gameplay`).
    const GROUND_FLOOR: f32 = 0.05;
    /// Road bound `Car::settle_step` applies to the reference SUV.
    const ROAD_LIMIT: f32 = ROAD_HALF_WIDTH - SUV_HALF_WIDTH * 0.5;
    /// Far end of the road on the z axis, from `Car::settle_step`.
    const ROAD_FAR_Z: f32 = -372.0;
    /// Minimum exact-integration samples the model check must produce.
    ///
    /// The position identity is the strongest check in the reference, so a
    /// corpus change that stopped producing samples must fail the test
    /// instead of quietly turning it into a no-op.
    const EXACT_INTEGRATION_MIN: usize = 100;

    /// Fixed-seed xorshift32: no dependency, identical corpus every run.
    struct ModelRng(u32);

    impl ModelRng {
        fn new(seed: u32) -> Self {
            assert_ne!(seed, 0, "xorshift never leaves zero");
            Self(seed)
        }

        fn next_u32(&mut self) -> u32 {
            let mut x = self.0;
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            self.0 = x;
            x
        }

        fn below(&mut self, n: u32) -> u32 {
            self.next_u32() % n
        }

        fn unit(&mut self) -> f32 {
            self.next_u32() as f32 / u32::MAX as f32
        }

        fn range(&mut self, lo: f32, hi: f32) -> f32 {
            lo + (hi - lo) * self.unit()
        }

        fn chance(&mut self, percent: u32) -> bool {
            self.below(100) < percent
        }
    }

    /// A hostile pedal or steer value: non-finite, negative, huge or legal.
    fn hostile_axis(rng: &mut ModelRng) -> f32 {
        match rng.below(10) {
            0 => f32::NAN,
            1 => f32::INFINITY,
            2 => f32::NEG_INFINITY,
            3 => -1.0,
            4 => 2.0,
            5 => 1.0e30,
            6 => -1.0e30,
            7 => 0.0,
            _ => rng.range(-0.5, 1.5),
        }
    }

    /// A hostile ground height: non-finite, below the road or far above it.
    fn hostile_ground(rng: &mut ModelRng) -> f32 {
        match rng.below(8) {
            0 => f32::NAN,
            1 => f32::INFINITY,
            2 => f32::NEG_INFINITY,
            3 => -5.0,
            4 => 1.0e6,
            5 => -1.0e6,
            6 => 0.0,
            _ => rng.range(-2.0, 2.0),
        }
    }

    /// A hostile frame time: non-finite, zero, negative, tiny, huge or normal.
    fn hostile_dt(rng: &mut ModelRng) -> f32 {
        match rng.below(10) {
            0 => f32::NAN,
            1 => f32::INFINITY,
            2 => f32::NEG_INFINITY,
            3 => -1.0,
            4 => 0.0,
            5 => 1.0e30,
            6 => 1.0e-6,
            7 => 1.0 / 60.0,
            8 => 1.0,
            _ => rng.range(0.0, 2.0),
        }
    }

    /// The inputs of one hostile corpus frame, as drawn.
    struct CorpusFrame {
        dt: f32,
        ground: f32,
        throttle: f32,
        steer: f32,
    }

    /// Applies one frame of the hostile corpus to every car in `cars`.
    ///
    /// The frame is drawn once so two cars see identical inputs, and the
    /// handling writes are public-field writes applied identically to each.
    /// The corpus is a pure function of the seed and the step index.
    fn hostile_corpus_step(step: usize, rng: &mut ModelRng, cars: &mut [&mut Car]) -> CorpusFrame {
        let throttle = hostile_axis(rng);
        let brake = hostile_axis(rng);
        let steer = hostile_axis(rng);
        let ground = hostile_ground(rng);
        let handbrake = rng.chance(20);
        let dt = hostile_dt(rng);
        let surface = hostile_axis(rng);
        let simulated = effective_frame(dt) > 0.0;
        for car in cars.iter_mut() {
            // The surface is a handling write; like any public handling field
            // it is re-sanitised by the next real step. Writing it on a no-op
            // frame would leave it unsanitised (nothing runs), so the corpus
            // writes it only before frames that simulate.
            if simulated && step.is_multiple_of(5) {
                car.vehicle.handling.tire_grip_longitudinal = surface;
                car.vehicle.handling.tire_grip_lateral = surface;
            }
            if simulated && step.is_multiple_of(7) {
                car.vehicle.handling.mass = surface;
                car.vehicle.handling.drag_coefficient = surface;
            }
            car.drive(dt, throttle, brake, handbrake, steer, ground);
        }
        CorpusFrame {
            dt,
            ground,
            throttle,
            steer,
        }
    }

    /// The documented input policy, restated independently: non-finite pedals
    /// are released, finite ones clamp to 0..1; steering centres when
    /// non-finite and clamps to full lock; a non-finite ground is flat.
    fn sanitized_pedal(value: f32) -> f32 {
        if value.is_finite() {
            value.clamp(0.0, 1.0)
        } else {
            0.0
        }
    }

    fn sanitized_steer(value: f32) -> f32 {
        if value.is_finite() {
            value.clamp(-1.0, 1.0)
        } else {
            0.0
        }
    }

    fn sanitized_ground(value: f32) -> f32 {
        if value.is_finite() {
            value
        } else {
            0.0
        }
    }

    /// The solver's frame policy: non-positive or non-finite frames do
    /// nothing, and longer frames are clamped to one second of catch-up work.
    fn effective_frame(dt: f32) -> f32 {
        if dt.is_finite() && dt > 0.0 {
            dt.min(1.0)
        } else {
            0.0
        }
    }

    /// A car at the spawn pose, settled on flat ground for two seconds.
    fn settled_suv() -> Car {
        let mut car = Car::suv(Vec3::ZERO, 0.0);
        for _ in 0..120 {
            car.drive(1.0 / 60.0, 0.0, 0.0, false, 0.0, 0.0);
        }
        car
    }

    /// Friction-ellipse utilisation of one wheel: its applied tire force
    /// against the per-axis peaks the documented ellipse uses.
    ///
    /// The handbrake only *lowers* the rear lateral peak, so using the full
    /// lateral grip here can only understate the utilisation.
    fn wheel_utilization(car: &Car, wheel: &WheelState) -> f32 {
        let peak_longitudinal =
            (wheel.normal_load * car.vehicle.handling.tire_grip_longitudinal).max(1.0);
        let peak_lateral = (wheel.normal_load * car.vehicle.handling.tire_grip_lateral).max(1.0);
        ((wheel.tire_force.applied.x / peak_longitudinal).powi(2)
            + (wheel.tire_force.applied.y / peak_lateral).powi(2))
        .sqrt()
    }

    /// The documented finiteness policy: hostile inputs are sanitised before
    /// they reach the simulation, and the solver recovers any non-finite field
    /// written directly into its public state on the next step
    /// (`FourWheelVehicle::step`). After every step the observable state is
    /// therefore finite; a NaN or infinity here is a real divergence.
    fn assert_vehicle_state_finite(car: &Car, step: usize) {
        let fields = [
            ("yaw", car.yaw),
            ("throttle", car.throttle),
            ("steer", car.steer),
            ("brake_light", car.brake_light),
            ("smoke_timer", car.smoke_timer),
            ("impact_energy", car.impact_energy),
            ("health", car.health),
            ("ground_y", car.ground_y),
            ("position.x", car.pos().x),
            ("position.y", car.pos().y),
            ("position.z", car.pos().z),
            ("velocity.x", car.vehicle.linear_velocity.x),
            ("velocity.y", car.vehicle.linear_velocity.y),
            ("velocity.z", car.vehicle.linear_velocity.z),
            ("angular.x", car.vehicle.angular_velocity.x),
            ("angular.y", car.vehicle.angular_velocity.y),
            ("angular.z", car.vehicle.angular_velocity.z),
            ("rotation.x", car.vehicle.rotation.x),
            ("rotation.y", car.vehicle.rotation.y),
            ("rotation.z", car.vehicle.rotation.z),
            ("rotation.w", car.vehicle.rotation.w),
            ("engine_rpm", car.vehicle.engine_rpm),
            ("engine_throttle", car.vehicle.throttle),
            ("engine_brake", car.vehicle.brake),
            ("engine_steer", car.vehicle.steer_input),
        ];
        for (name, value) in fields {
            assert!(value.is_finite(), "step {step}: {name} is {value}");
        }
        assert!(
            car.odometer.is_finite(),
            "step {step}: odometer is {}",
            car.odometer
        );
        for (index, wheel) in car.vehicle.wheels.iter().enumerate() {
            let fields = [
                ("steer_angle", wheel.steer_angle),
                ("suspension_length", wheel.current_suspension_length),
                ("suspension_velocity", wheel.suspension_velocity),
                ("contact.x", wheel.contact_point.x),
                ("contact.y", wheel.contact_point.y),
                ("contact.z", wheel.contact_point.z),
                ("normal.x", wheel.contact_normal.x),
                ("normal.y", wheel.contact_normal.y),
                ("normal.z", wheel.contact_normal.z),
                ("angular_velocity", wheel.angular_velocity),
                ("slip_ratio", wheel.slip_ratio),
                ("slip_angle", wheel.slip_angle),
                ("skid_intensity", wheel.skid_intensity),
                ("tire.raw.x", wheel.tire_force.raw.x),
                ("tire.raw.y", wheel.tire_force.raw.y),
                ("tire.applied.x", wheel.tire_force.applied.x),
                ("tire.applied.y", wheel.tire_force.applied.y),
                ("suspension_load", wheel.suspension_load),
                ("normal_load", wheel.normal_load),
                ("load_transfer", wheel.load_transfer),
                ("anti_roll_load", wheel.anti_roll_load),
                ("brake_scale", wheel.brake_scale),
                ("traction_control_scale", wheel.traction_control_scale),
            ];
            for (name, value) in fields {
                assert!(
                    value.is_finite(),
                    "step {step}: wheel {index} {name} is {value}"
                );
            }
        }
    }

    /// Independent kinematic reference for one vehicle run.
    ///
    /// It restates the motion contract the solver documents and keeps its own
    /// expected position: the expectation advances by the documented
    /// semi-implicit Euler rule from the *velocity* observable and the
    /// documented clamps, and a value is only ever adopted after an assertion
    /// - never copied straight from the car's position output.
    ///
    /// The velocity itself is the solver's output: there is no independent
    /// force model here. On frames where the post-step clamps make the
    /// integration velocity unobservable (a frame split into several
    /// substeps, or a held brake that rewrites the forward velocity after
    /// integrating), the reference asserts only invariants - no-op, ground
    /// floor, capped horizontal travel, odometer, speed cap, finiteness,
    /// friction ellipse - and explicitly re-anchors, counting those frames in
    /// [`Self::reanchored`]. The exact-integration count is asserted by the
    /// caller, so this residual circularity cannot grow silently.
    struct KinematicReference {
        /// Expected position, advanced only by the documented rule.
        position: Vec3,
        odometer: f64,
        simulated: usize,
        skipped: usize,
        /// Single-substep, brake-free frames where the full position contract
        /// was asserted (exact integration plus the documented clamps).
        integrated: usize,
        /// Frames whose integration velocity is unobservable: invariants only,
        /// expected position re-anchored.
        reanchored: usize,
        ellipse_samples: usize,
        max_utilization: f32,
        max_speed: f32,
    }

    impl KinematicReference {
        fn new(car: &Car) -> Self {
            Self {
                position: car.pos(),
                odometer: car.odometer,
                simulated: 0,
                skipped: 0,
                integrated: 0,
                reanchored: 0,
                ellipse_samples: 0,
                max_utilization: 0.0,
                max_speed: 0.0,
            }
        }

        /// Asserts the documented contract for one `Car::drive` step.
        fn check(&mut self, car: &Car, dt: f32, ground_y: f32, step: usize) {
            let after = car.pos();
            let ground = sanitized_ground(ground_y);
            let frame = effective_frame(dt);
            let moved = after - self.position;
            if frame <= 0.0 {
                // A hostile frame is a no-op for the sim and the smoothing.
                assert_eq!(
                    after, self.position,
                    "step {step}: a hostile frame moved the car"
                );
                self.skipped += 1;
            } else {
                self.simulated += 1;
                // The documented substep split (`FourWheelVehicle::update`).
                let substeps = (frame / SUBSTEP_DT).ceil().max(1.0) as usize;
                let velocity = car.vehicle.linear_velocity;
                // A held brake (or handbrake) lets the solver rewrite the
                // forward velocity *after* integrating, so the integration
                // velocity is not observable then.
                let brake_held = car.vehicle.brake > 0.0 || car.vehicle.handbrake;
                // Invariants of the documented solver, independent of the
                // internal substep trajectory: the chassis origin never sinks
                // below the ground floor...
                assert!(
                    after.y >= ground + GROUND_FLOOR,
                    "step {step}: y {} is below the ground floor {}",
                    after.y,
                    ground + GROUND_FLOOR
                );
                // ...the kerb bounds in `Car::settle_step` keep the body on
                // the road...
                assert!(
                    after.x.abs() <= ROAD_LIMIT,
                    "step {step}: x {} left the road bound {ROAD_LIMIT}",
                    after.x
                );
                assert!(
                    after.z >= ROAD_FAR_Z,
                    "step {step}: z {} left the road end {ROAD_FAR_Z}",
                    after.z
                );
                // ...and a frame cannot move further horizontally than the
                // documented speed cap allows: every substep integrates a
                // velocity capped at `DOCUMENTED_SPEED_CAP`.
                let horizontal = Vec2::new(moved.x, moved.z).length();
                assert!(
                    horizontal <= DOCUMENTED_SPEED_CAP * frame + 1.0e-2,
                    "step {step}: horizontal travel {horizontal} exceeds the capped bound {}",
                    DOCUMENTED_SPEED_CAP * frame
                );
                if substeps == 1 && !brake_held {
                    // Semi-implicit Euler: one substep integrates exactly the
                    // post-step velocity, then the documented clamps apply in
                    // order: the ground floor on y, then the kerb bounds on
                    // x/z in `Car::settle_step`.
                    let raw = self.position + velocity * frame;
                    // The floor rewrites y (and may zero a downward velocity),
                    // so an axis sitting exactly on it is a clamp, not an
                    // integration sample.
                    if after.y == ground + GROUND_FLOOR {
                        self.position.y = after.y;
                    } else {
                        assert_eq!(
                            after.y, raw.y,
                            "step {step}: y does not integrate velocity"
                        );
                        self.position.y = raw.y;
                    }
                    // The kerb clamps pin an axis at the road bound (and scale
                    // its velocity), so those axes are asserted as bounds.
                    if after.x.abs() == ROAD_LIMIT {
                        self.position.x = after.x;
                    } else {
                        assert_eq!(
                            after.x, raw.x,
                            "step {step}: x does not integrate velocity"
                        );
                        self.position.x = raw.x;
                    }
                    if after.z == ROAD_FAR_Z {
                        self.position.z = after.z;
                    } else {
                        assert_eq!(
                            after.z, raw.z,
                            "step {step}: z does not integrate velocity"
                        );
                        self.position.z = raw.z;
                    }
                    self.integrated += 1;
                } else {
                    // The substep trajectory and the post-clamp velocity are
                    // not observable, so only the invariants above are
                    // asserted and the expectation is re-anchored explicitly.
                    self.position = after;
                    self.reanchored += 1;
                }
            }
            // The odometer counts the settled ground-plane travel of the step,
            // and nothing on a no-op frame.
            if frame > 0.0 {
                self.odometer += f64::from(Vec2::new(moved.x, moved.z).length());
            }
            assert_eq!(
                car.odometer, self.odometer,
                "step {step}: odometer drifted from settled ground travel"
            );
            // The solver's documented hard speed bound.
            let speed = car.speed();
            assert!(
                speed <= DOCUMENTED_SPEED_CAP + 1.0e-3,
                "step {step}: speed {speed} exceeds the cap"
            );
            self.max_speed = self.max_speed.max(speed);
            assert_vehicle_state_finite(car, step);
            // Every grounded wheel stays inside its friction ellipse.
            for wheel in &car.vehicle.wheels {
                if !wheel.is_grounded {
                    continue;
                }
                let utilization = wheel_utilization(car, wheel);
                assert!(
                    utilization <= 1.0 + 1.0e-4,
                    "step {step}: wheel {:?} utilisation {utilization}",
                    wheel.corner
                );
                self.max_utilization = self.max_utilization.max(utilization);
                self.ellipse_samples += 1;
            }
        }
    }

    /// Every observable simulation bit of one vehicle, in a fixed order.
    ///
    /// `render_id` is absent on purpose: it is a global render identity, not
    /// simulation state, so two identical runs get different ids.
    fn state_bits(car: &Car) -> Vec<u32> {
        let mut floats = vec![
            car.yaw,
            car.throttle,
            car.steer,
            car.brake_light,
            car.smoke_timer,
            car.impact_energy,
            car.health,
            car.ground_y,
            car.pos().x,
            car.pos().y,
            car.pos().z,
            car.vehicle.linear_velocity.x,
            car.vehicle.linear_velocity.y,
            car.vehicle.linear_velocity.z,
            car.vehicle.angular_velocity.x,
            car.vehicle.angular_velocity.y,
            car.vehicle.angular_velocity.z,
            car.vehicle.rotation.x,
            car.vehicle.rotation.y,
            car.vehicle.rotation.z,
            car.vehicle.rotation.w,
            car.vehicle.engine_rpm,
            car.vehicle.throttle,
            car.vehicle.brake,
            car.vehicle.steer_input,
        ];
        let handling = &car.vehicle.handling;
        floats.extend_from_slice(&[
            handling.mass,
            handling.drag_coefficient,
            handling.downforce_mult,
            handling.drive_bias_front,
            handling.final_drive_ratio,
            handling.drive_force,
            handling.brake_force,
            handling.handbrake_force,
            handling.steering_lock,
            handling.suspension_stiffness,
            handling.suspension_comp_damping,
            handling.suspension_rebound_damping,
            handling.suspension_travel,
            handling.suspension_rest_length,
            handling.anti_roll_bar_stiffness,
            handling.tire_grip_lateral,
            handling.tire_grip_longitudinal,
            handling.chassis.track,
            handling.chassis.wheelbase,
            handling.chassis.wheel_radius,
            handling.chassis.mount_height,
        ]);
        floats.extend_from_slice(&handling.gear_ratios);
        floats.extend_from_slice(&car.wheel_health);
        for wheel in &car.vehicle.wheels {
            floats.extend_from_slice(&[
                wheel.relative_mount_point.x,
                wheel.relative_mount_point.y,
                wheel.relative_mount_point.z,
                wheel.wheel_radius,
                wheel.steer_angle,
                wheel.current_suspension_length,
                wheel.suspension_velocity,
                wheel.contact_normal.x,
                wheel.contact_normal.y,
                wheel.contact_normal.z,
                wheel.contact_point.x,
                wheel.contact_point.y,
                wheel.contact_point.z,
                wheel.angular_velocity,
                wheel.slip_ratio,
                wheel.slip_angle,
                wheel.skid_intensity,
                wheel.tire_force.raw.x,
                wheel.tire_force.raw.y,
                wheel.tire_force.applied.x,
                wheel.tire_force.applied.y,
                wheel.suspension_load,
                wheel.normal_load,
                wheel.load_transfer,
                wheel.anti_roll_load,
                wheel.brake_scale,
                wheel.traction_control_scale,
            ]);
        }
        let mut bits: Vec<u32> = floats.into_iter().map(f32::to_bits).collect();
        let odometer = car.odometer.to_bits();
        bits.push(odometer as u32);
        bits.push((odometer >> 32) as u32);
        bits.push(car.vehicle.current_gear as u32);
        bits.push(u32::from(car.destroyed));
        bits.push(u32::from(car.vehicle.is_reversing));
        bits.push(u32::from(car.vehicle.handbrake));
        bits.push(u32::from(car.vehicle.is_engine_running));
        bits.push(u32::from(car.vehicle.abs_enabled));
        bits.push(u32::from(car.vehicle.traction_control_enabled));
        bits.push(u32::from(car.vehicle.abs_active));
        bits.push(u32::from(car.vehicle.traction_control_active));
        bits.push(handling.gear_count as u32);
        bits.push(match handling.drivetrain {
            DrivetrainType::RearWheelDrive => 0,
            DrivetrainType::FrontWheelDrive => 1,
            DrivetrainType::AllWheelDrive => 2,
        });
        for wheel in &car.vehicle.wheels {
            bits.push(wheel.corner as u32);
            bits.push(u32::from(wheel.is_grounded));
            bits.push(u32::from(wheel.abs_active));
            bits.push(u32::from(wheel.traction_control_active));
            bits.push(u32::from(wheel.slip_low_speed));
        }
        for segment in car.skids.iter() {
            for value in [
                segment.from.x,
                segment.from.y,
                segment.from.z,
                segment.to.x,
                segment.to.y,
                segment.to.z,
                segment.intensity,
            ] {
                bits.push(value.to_bits());
            }
        }
        bits
    }

    #[test]
    fn vehicle_model_check_matches_the_kinematic_reference() {
        let mut rng = ModelRng::new(VEHICLE_MODEL_SEED);

        // --- brake-to-stop, then the documented reverse axis ---------------
        let mut car = settled_suv();
        car.vehicle.linear_velocity = car.vehicle.forward_vector() * 25.0;
        let mut previous = car
            .vehicle
            .linear_velocity
            .dot(&car.vehicle.forward_vector());
        for step in 0..1200 {
            car.vehicle.set_inputs(0.0, 1.0, false, 0.0);
            car.vehicle.update(1.0 / 60.0, 0.0);
            let speed = car
                .vehicle
                .linear_velocity
                .dot(&car.vehicle.forward_vector());
            assert!(
                speed <= previous + 1.0e-6,
                "brake frame {step}: forward speed rose {previous} -> {speed}"
            );
            previous = speed;
        }
        // The forward component is clamped at the stop; the residue is f32
        // round-off (measured ~1e-12 m/s), not creep.
        assert!(
            previous.abs() <= 1.0e-9,
            "brake-to-stop left {} m/s of forward speed",
            previous
        );
        let stopped = car.vehicle.position;
        for _ in 0..120 {
            car.vehicle.update(1.0 / 60.0, 0.0);
        }
        assert_eq!(
            car.vehicle.position, stopped,
            "a stopped car must stay pinned exactly"
        );

        // The prologue maps its single reverse axis to `brake`, and holding it
        // once stopped must select reverse (documented on `Car::drive`).
        let mut reversed = false;
        for _ in 0..240 {
            car.drive(1.0 / 60.0, 0.0, 1.0, false, 0.0, 0.0);
            reversed |= car.vehicle.is_reversing;
        }
        assert!(reversed, "the reverse axis never selected reverse");
        let forward_speed = car
            .vehicle
            .linear_velocity
            .dot(&car.vehicle.forward_vector());
        assert!(
            forward_speed < -0.5,
            "the reverse axis did not back the car up: {forward_speed}"
        );
        assert_eq!(car.vehicle.current_gear, -1);

        // --- throttle: monotone rise to the documented cap -----------------
        let mut car = settled_suv();
        let mut previous = car.speed();
        for _ in 0..900 {
            car.drive(1.0 / 60.0, 1.0, 0.0, false, 0.0, 0.0);
            let speed = car.speed();
            assert!(
                speed >= previous - 1.0e-5,
                "throttle: speed fell {previous} -> {speed}"
            );
            assert!(
                speed <= DOCUMENTED_SPEED_CAP + 1.0e-3,
                "throttle: speed {speed} over the cap"
            );
            previous = speed;
        }
        assert!(previous > 10.0, "throttle-only barely moved: {previous}");
        // With no aerodynamic drag the solver's hard cap is the only bound;
        // the run must reach it and never exceed it.
        car.vehicle.handling.drag_coefficient = 0.0;
        let mut reached = false;
        for _ in 0..7200 {
            car.drive(1.0 / 60.0, 1.0, 0.0, false, 0.0, 0.0);
            let speed = car.speed();
            assert!(
                speed >= previous - 1.0e-3,
                "cap phase: speed fell {previous} -> {speed}"
            );
            assert!(
                speed <= DOCUMENTED_SPEED_CAP + 1.0e-3,
                "cap phase: speed {speed} over the cap"
            );
            reached |= speed >= DOCUMENTED_SPEED_CAP - 1.0e-3;
            previous = speed;
        }
        assert!(
            reached,
            "throttle-only never reached the documented cap: {previous}"
        );

        // --- steering sign, and none at a standstill -----------------------
        let turn = |steer: f32| -> f32 {
            let mut car = settled_suv();
            car.vehicle.linear_velocity = car.vehicle.forward_vector() * 10.0;
            let start = car.yaw;
            let mut previous = car.yaw;
            let mut deltas = Vec::with_capacity(120);
            for _ in 0..120 {
                car.drive(1.0 / 60.0, 0.3, 0.0, false, steer, 0.0);
                deltas.push(crate::camera::wrap_angle(car.yaw - previous));
                previous = car.yaw;
            }
            // The instantaneous yaw rate has a small opposite transient from
            // the suspension, so the documented sign is a rolling-window
            // property, not a per-step one.
            for (index, window) in deltas.windows(20).enumerate() {
                let sum: f32 = window.iter().sum();
                assert!(
                    sum * steer > 0.0,
                    "steer {steer}: window {index} turned {}",
                    -sum
                );
            }
            crate::camera::wrap_angle(car.yaw - start)
        };
        let right = turn(1.0);
        let left = turn(-1.0);
        assert!(right > 0.02, "positive steer did not turn right: {right}");
        assert!(left < -0.02, "negative steer did not turn left: {left}");

        let mut car = settled_suv();
        let heading = car.yaw;
        for _ in 0..120 {
            car.drive(1.0 / 60.0, 0.0, 0.0, false, 1.0, 0.0);
        }
        assert_eq!(
            car.yaw, heading,
            "steering at a standstill must not turn the car"
        );

        // --- a hostile surface is recovered by the next real step ----------
        let mut car = settled_suv();
        for hostile in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, -1.0, 1.0e30] {
            car.vehicle.handling.tire_grip_longitudinal = hostile;
            car.vehicle.handling.tire_grip_lateral = hostile;
            car.vehicle.handling.mass = hostile;
            car.vehicle.handling.drag_coefficient = hostile;
            car.drive(1.0 / 60.0, 1.0, 0.0, false, 0.2, 0.0);
            let handling = &car.vehicle.handling;
            assert!(
                (0.05..=2.5).contains(&handling.tire_grip_longitudinal),
                "longitudinal grip {} after {hostile}",
                handling.tire_grip_longitudinal
            );
            assert!((0.05..=2.5).contains(&handling.tire_grip_lateral));
            assert!((100.0..=20_000.0).contains(&handling.mass));
            assert!((0.0..=2.0).contains(&handling.drag_coefficient));
        }

        // --- exact position integration on single-substep frames -----------
        // Brake-free frames shorter than one solver substep integrate the
        // post-step velocity verbatim; hostile throttle, steer and ground
        // values must not break that. Checked on the solver itself so no
        // kerb clamp (which rewrites velocity after integrating) interferes.
        // The expected position is integrated here from the velocity, never
        // adopted from the car's output.
        let mut car = settled_suv();
        let mut position = car.vehicle.position;
        for step in 0..2000 {
            let dt = rng.range(1.0e-5, (1.0 / 60.0) * 0.99);
            let throttle = hostile_axis(&mut rng);
            let steer = hostile_axis(&mut rng);
            let ground = sanitized_ground(hostile_ground(&mut rng));
            car.vehicle.set_inputs(throttle, 0.0, false, steer);
            car.vehicle.update(dt, ground);
            let velocity = car.vehicle.linear_velocity;
            let raw = position + velocity * dt;
            // Documented order: integrate, then raise the origin to the ground
            // floor (which also zeroes a downward velocity). An axis already
            // on the floor is a clamp, not an integration sample.
            if car.vehicle.position.y == ground + GROUND_FLOOR {
                position.y = car.vehicle.position.y;
            } else {
                assert_eq!(
                    car.vehicle.position.y,
                    raw.y,
                    "step {step}: y does not integrate velocity"
                );
                position.y = raw.y;
            }
            assert_eq!(
                car.vehicle.position.x,
                raw.x,
                "step {step}: x does not integrate velocity"
            );
            position.x = raw.x;
            assert_eq!(
                car.vehicle.position.z,
                raw.z,
                "step {step}: z does not integrate velocity"
            );
            position.z = raw.z;
            assert_vehicle_state_finite(&car, step);
        }

        // --- seeded hostile corpus: the documented model contract ----------
        //
        // `KinematicReference` integrates its own expected position from the
        // velocity observable and asserts the documented clamps; it never
        // adopts the car's position output without an assertion. The
        // bit-identical replay is a separate test: it proves determinism, not
        // correctness.
        let mut reference_car = settled_suv();
        let mut reference = KinematicReference::new(&reference_car);
        let start = reference_car.pos();
        for step in 0..VEHICLE_MODEL_STEPS {
            let frame = hostile_corpus_step(step, &mut rng, &mut [&mut reference_car]);
            reference.check(&reference_car, frame.dt, frame.ground, step);
            // The public driver fields stay in the documented sanitised
            // domain, and a hostile ground is never stored raw. A wreck
            // deliberately drops its inputs instead.
            assert_eq!(
                reference_car.ground_y,
                sanitized_ground(frame.ground),
                "step {step}: ground height not sanitised"
            );
            if !reference_car.destroyed {
                assert_eq!(
                    reference_car.throttle,
                    sanitized_pedal(frame.throttle),
                    "step {step}: throttle not sanitised"
                );
                assert_eq!(
                    reference_car.steer,
                    sanitized_steer(frame.steer),
                    "step {step}: steer not sanitised"
                );
            }
        }
        assert!(
            reference.simulated > 1000,
            "corpus barely simulated: {}",
            reference.simulated
        );
        assert!(
            reference.skipped > 100,
            "corpus barely skipped: {}",
            reference.skipped
        );
        assert!(
            reference.ellipse_samples > 100,
            "corpus barely loaded a wheel: {}",
            reference.ellipse_samples
        );
        assert!(
            reference.max_speed > 1.0 && dist_xz(start, reference_car.pos()) > 1.0,
            "corpus barely moved: max speed {}, moved {}",
            reference.max_speed,
            dist_xz(start, reference_car.pos())
        );

        // --- exact integration: clean single-substep run --------------------
        // The hostile corpus eventually wrecks the car, and a wreck is held on
        // the brake, where the integration velocity is not observable. This run
        // keeps the strongest identity exercised: every frame is a single
        // substep, brake-free and on flat ground, so each one either integrates
        // its post-step velocity exactly or is pinned at a documented clamp.
        let mut clean_car = settled_suv();
        let mut clean = KinematicReference::new(&clean_car);
        for step in 0..600 {
            let dt = rng.range(1.0e-5, (1.0 / 60.0) * 0.99);
            let throttle = hostile_axis(&mut rng);
            let steer = hostile_axis(&mut rng);
            clean_car.drive(dt, throttle, 0.0, false, steer, 0.0);
            clean.check(&clean_car, dt, 0.0, step);
        }
        // The documented minimum: the identity is the strongest check in the
        // reference, so a corpus change that stopped producing samples fails
        // here instead of silently turning it into a no-op.
        assert!(
            clean.integrated >= EXACT_INTEGRATION_MIN,
            "exact integration ran only {} times, below the documented minimum {EXACT_INTEGRATION_MIN}",
            clean.integrated
        );
        eprintln!(
            "vehicle model check: {VEHICLE_MODEL_STEPS} hostile frames ({} simulated / {} skipped, {} exact / {} re-anchored), {} exact integrations on the clean corpus, {} grounded wheel samples, max ellipse utilisation {:.7}, max speed {:.3} m/s",
            reference.simulated,
            reference.skipped,
            reference.integrated,
            reference.reanchored,
            clean.integrated,
            reference.ellipse_samples,
            reference.max_utilization,
            reference.max_speed,
        );
    }

    /// Determinism, not correctness.
    ///
    /// Two runs of the same seeded corpus must be bit-identical. Comparing two
    /// runs of the same code can only prove reproducibility; the documented
    /// contract is asserted by
    /// [`vehicle_model_check_matches_the_kinematic_reference`].
    #[test]
    fn vehicle_model_replays_bit_identically() {
        let mut first = settled_suv();
        let mut second = settled_suv();
        let start = first.pos();
        let mut rng = ModelRng::new(VEHICLE_MODEL_SEED);
        for step in 0..VEHICLE_MODEL_STEPS {
            hostile_corpus_step(step, &mut rng, &mut [&mut first, &mut second]);
            assert_eq!(
                state_bits(&first),
                state_bits(&second),
                "step {step}: the same seed must replay bit-identically"
            );
        }
        // A replay over a corpus that never moved would prove nothing.
        assert!(
            dist_xz(start, first.pos()) > 1.0,
            "the corpus barely moved: {}",
            dist_xz(start, first.pos())
        );
    }

    #[test]
    fn catalog_bodies_are_cached_per_binding() {
        let sedan = BodyBinding::Sedan.fallback_mesh();
        assert!(!sedan.is_empty());
        assert!(std::ptr::eq(sedan, BodyBinding::Sedan.fallback_mesh()));
        let van = BodyBinding::Van.fallback_mesh();
        let bike = BodyBinding::Bike.fallback_mesh();
        assert!(!van.is_empty() && !bike.is_empty());
        assert!(!std::ptr::eq(sedan, van));
        assert!(!std::ptr::eq(sedan, bike));
        assert!(!std::ptr::eq(van, bike));

        // The cruiser reuses the one SUV silhouette.
        let cruiser = VehicleArchetype::Cruiser
            .spec()
            .expect("cruiser spec")
            .body
            .fallback_mesh();
        assert!(std::ptr::eq(cruiser, fallback_suv_body()));

        // And a built catalog car really emits its binding's body.
        let mut out = MeshBuf::new();
        catalog_car(VehicleArchetype::Sedan).build(&mut out, None);
        assert!(out.verts.len() >= sedan.verts.len());
    }
}
