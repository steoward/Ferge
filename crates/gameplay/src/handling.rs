use ow_math::{Quat, Vec2, Vec3};

/// Vehicle drivetrain layout.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DrivetrainType {
    RearWheelDrive,
    FrontWheelDrive,
    AllWheelDrive,
}

/// Physical chassis geometry the four wheel raycasts are placed with.
///
/// These are per-vehicle lengths: the wheel mounts, the tire contact patches,
/// the suspension rays and the weight-transfer arms are all built from them.
/// [`Self::default`] reproduces the historical fixed chassis (1.70 m track,
/// 2.70 m wheelbase, 0.34 m wheels mounted 0.35 m above the chassis origin),
/// so a vehicle that supplies no geometry behaves exactly as before.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ChassisGeometry {
    /// Distance between the left and right wheel centres, in metres.
    pub track: f32,
    /// Distance between the front and rear axle centres, in metres.
    pub wheelbase: f32,
    /// Wheel (tire) radius in metres: the contact patch is this far below the
    /// wheel centre, and the suspension ray starts this far above the ground.
    pub wheel_radius: f32,
    /// Vertical distance from the chassis origin to the suspension mounts.
    pub mount_height: f32,
}

impl Default for ChassisGeometry {
    fn default() -> Self {
        Self {
            track: DEFAULT_TRACK,
            wheelbase: DEFAULT_WHEELBASE,
            wheel_radius: DEFAULT_WHEEL_RADIUS,
            mount_height: DEFAULT_MOUNT_HEIGHT,
        }
    }
}

impl ChassisGeometry {
    /// Half the track: lateral distance from the chassis centreline to a wheel
    /// mount, i.e. the lateral weight-transfer denominator.
    pub fn half_track(self) -> f32 {
        self.track * 0.5
    }

    /// Half the wheelbase: longitudinal distance from the chassis centre to an
    /// axle, i.e. the pitch weight-transfer denominator.
    pub fn half_wheelbase(self) -> f32 {
        self.wheelbase * 0.5
    }

    /// Estimates the chassis geometry from a parsed vehicle model's
    /// axis-aligned bounds (its min and max corners, in metres).
    ///
    /// A body bounding box is an envelope: it knows the vehicle's overall
    /// width, height and length, not where the wheel wells are. The estimate
    /// therefore scales the box by documented fractions (87% of the width for
    /// the track, 55% of the length for the wheelbase, 23% of the height for
    /// the wheel radius). Explicit geometry from vehicle metadata should
    /// always be preferred when the caller has it.
    ///
    /// Hostile bounds are handled per axis: a non-finite, zero or negative
    /// extent (including inverted corners) leaves that field at its default,
    /// and finite extents are clamped to the legal range. The mount height is
    /// a suspension attachment choice rather than a body dimension, so it
    /// keeps its default.
    pub fn from_model_bounds(bounds_min: Vec3, bounds_max: Vec3) -> Self {
        let default = Self::default();
        let extent = |min: f32, max: f32| {
            let extent = max - min;
            if extent.is_finite() && extent > 0.0 {
                Some(extent)
            } else {
                None
            }
        };
        sanitize_chassis(Self {
            track: extent(bounds_min.x, bounds_max.x)
                .map_or(default.track, |width| width * ESTIMATED_TRACK_FRACTION),
            wheelbase: extent(bounds_min.z, bounds_max.z)
                .map_or(default.wheelbase, |length| length * ESTIMATED_WHEELBASE_FRACTION),
            wheel_radius: extent(bounds_min.y, bounds_max.y)
                .map_or(default.wheel_radius, |height| height * ESTIMATED_WHEEL_RADIUS_FRACTION),
            mount_height: default.mount_height,
        })
    }

    /// Lowest chassis-origin height above the ground the suspension geometry
    /// is planned for: the ground clamp, the mount/wheel-radius offset, and
    /// margin.
    fn min_suspension_origin(self) -> f32 {
        GROUND_CLAMP_HEIGHT + (self.mount_height - self.wheel_radius) + 0.01
    }
}

/// Comprehensive vehicle handling configuration matching RAGE handling.dat parameters.
#[derive(Debug, Clone)]
pub struct HandlingConfig {
    /// Chassis geometry: wheel positions and size. Defaults to the historical
    /// fixed chassis; parsed vehicle data may supply a per-vehicle value.
    ///
    /// Applied when the vehicle is constructed ([`FourWheelVehicle::new`]);
    /// mutating it afterwards does not move the existing wheel mounts.
    pub chassis: ChassisGeometry,
    /// Total vehicle curb mass in kilograms.
    pub mass: f32,
    /// Aerodynamic air resistance drag coefficient.
    pub drag_coefficient: f32,
    /// Aerodynamic downforce multiplier at speed.
    pub downforce_mult: f32,
    /// Drivetrain configuration (RWD, FWD, AWD).
    pub drivetrain: DrivetrainType,
    /// Torque bias sent to front wheels: 0.0 (100% rear) to 1.0 (100% front).
    ///
    /// [`FourWheelVehicle::new`] normalises this to the drivetrain: 1.0 for
    /// FWD, 0.0 for RWD and the configured split for AWD.
    pub drive_bias_front: f32,
    /// Number of forward gear ratios.
    pub gear_count: usize,
    /// Gear transmission ratios [Reverse, 1st, 2nd, 3rd, 4th, 5th, 6th].
    pub gear_ratios: [f32; 7],
    /// Final drive axle differential ratio.
    pub final_drive_ratio: f32,
    /// Peak engine drive force in Newtons.
    pub drive_force: f32,
    /// Peak hydraulic service brake force in Newtons.
    pub brake_force: f32,
    /// Rear axle mechanical handbrake lock force.
    pub handbrake_force: f32,
    /// Maximum front wheel steering lock angle in radians.
    pub steering_lock: f32,
    /// Suspension spring rate stiffness in N/m.
    pub suspension_stiffness: f32,
    /// Suspension bump / compression shock damping.
    pub suspension_comp_damping: f32,
    /// Suspension rebound shock damping.
    pub suspension_rebound_damping: f32,
    /// Maximum vertical suspension suspension travel in meters.
    pub suspension_travel: f32,
    /// Uncompressed suspension spring rest length in meters.
    pub suspension_rest_length: f32,
    /// Anti-roll bar torsional spring rate preventing excessive body roll.
    pub anti_roll_bar_stiffness: f32,
    /// Lateral tire cornering grip friction coefficient.
    pub tire_grip_lateral: f32,
    /// Longitudinal tire drive and braking traction coefficient.
    pub tire_grip_longitudinal: f32,
}

impl Default for HandlingConfig {
    fn default() -> Self {
        Self {
            chassis: ChassisGeometry::default(),
            mass: 1550.0,
            drag_coefficient: 0.32,
            downforce_mult: 1.5,
            drivetrain: DrivetrainType::AllWheelDrive,
            drive_bias_front: 0.4, // 40% front, 60% rear (RAGE sports AWD bias)
            gear_count: 6,
            gear_ratios: [-3.2, 3.8, 2.4, 1.7, 1.3, 1.0, 0.8],
            final_drive_ratio: 3.42,
            drive_force: 5200.0,
            brake_force: 8500.0,
            handbrake_force: 14000.0,
            steering_lock: 0.61, // ~ 35 degrees
            suspension_stiffness: 38000.0,
            suspension_comp_damping: 3400.0,
            suspension_rebound_damping: 4200.0,
            suspension_travel: 0.22,
            suspension_rest_length: 0.45,
            anti_roll_bar_stiffness: 9500.0,
            tire_grip_lateral: 1.30,
            tire_grip_longitudinal: 1.35,
        }
    }
}

// Chassis geometry defaults: the historical fixed chassis (a 1.70 m track,
// 2.70 m wheelbase car with 0.34 m wheels mounted 0.35 m above the origin).
const DEFAULT_TRACK: f32 = 1.70;
const DEFAULT_WHEELBASE: f32 = 2.70;
const DEFAULT_WHEEL_RADIUS: f32 = 0.34;
const DEFAULT_MOUNT_HEIGHT: f32 = 0.35;

// Legal chassis geometry range, in metres. Zero, negative and non-finite
// lengths are meaningless and fall back to the defaults before these clamps;
// finite positive ones are bounded here so a hostile model cannot build a
// kilometres-wide chassis.
const MIN_TRACK: f32 = 0.5;
const MAX_TRACK: f32 = 4.0;
const MIN_WHEELBASE: f32 = 0.5;
const MAX_WHEELBASE: f32 = 8.0;
const MIN_WHEEL_RADIUS: f32 = 0.05;
const MAX_WHEEL_RADIUS: f32 = 1.2;
const MIN_MOUNT_HEIGHT: f32 = 0.05;
const MAX_MOUNT_HEIGHT: f32 = 2.0;

/// Fractions of a parsed model's bounding box used when the geometry has to be
/// estimated: the track takes 87% of the width (a tire half-width plus fender
/// inboard per side), the wheelbase 55% of the length (the rest is front/rear
/// overhang) and the wheel radius 23% of the height (a wheel diameter just
/// under half the body height).
const ESTIMATED_TRACK_FRACTION: f32 = 0.87;
const ESTIMATED_WHEELBASE_FRACTION: f32 = 0.55;
const ESTIMATED_WHEEL_RADIUS_FRACTION: f32 = 0.23;

/// Physical slip ratio at which the tire reaches peak longitudinal grip.
///
/// A locked wheel has a slip ratio of -1.0 and a spinning wheel grows past
/// +1.0, so the peak has to sit well below 1 for lock-up to lose grip.
const OPTIMAL_SLIP: f32 = 0.15;

/// Fraction of peak grip that remains once the tire is fully sliding.
const SLIDE_GRIP_FRACTION: f32 = 0.65;
const SLIDE_FALLOFF: f32 = 1.0 - SLIDE_GRIP_FRACTION;

/// Speed floor used to regularise the slip ratio near standstill.
const SLIP_SPEED_FLOOR: f32 = 2.5;

/// Effective wheel + driveline inertia for the wheel spin integrator.
const WHEEL_INERTIA: f32 = 8.0;
/// Sanity bound for wheel angular velocity (rad/s).
const MAX_WHEEL_SPEED: f32 = 500.0;
/// Bound for the reported slip ratio so consumers see a sane number.
const MAX_REPORTED_SLIP: f32 = 3.0;

/// ABS engages above this normalised slip and releases below it (hysteresis).
const ABS_ENGAGE_SLIP: f32 = 1.15;
const ABS_RELEASE_SLIP: f32 = 0.9;
/// ABS is disabled below walking pace so it cannot hold a stopped car.
const ABS_MIN_SPEED: f32 = 2.2;
/// ABS releases pressure quickly...
const ABS_RELEASE_RATE: f32 = 18.0;
/// ...and reapplies it more gently.
const ABS_APPLY_RATE: f32 = 5.0;
const MIN_BRAKE_SCALE: f32 = 0.05;

/// Traction control engages above this normalised slip and releases below it.
const TC_ENGAGE_SLIP: f32 = 1.15;
const TC_RELEASE_SLIP: f32 = 0.9;
/// Traction control cuts torque quickly and restores it smoothly.
const TC_RELEASE_RATE: f32 = 14.0;
const TC_APPLY_RATE: f32 = 4.0;
const MIN_TRACTION_SCALE: f32 = 0.05;

/// Braking is tapered out below this speed so the pedal cannot propel a
/// stationary car by flipping the force direction every frame.
const BRAKE_TAPER_SPEED: f32 = 0.5;

/// Speed bound in m/s. `drag_coefficient` is legally zero, and with no
/// aerodynamic resistance the power cap alone leaves the speed growing without
/// bound, so the simulation itself caps it (360 km/h, well above every
/// configured vehicle).
const MAX_LINEAR_SPEED: f32 = 100.0;

/// Damper force is capped to this multiple of the static wheel load. A landing
/// or teleport otherwise injects far more energy than the spring can absorb
/// (a light car pogos forever because the damper spike throws it back up).
const DAMPER_LOAD_MULTIPLE: f32 = 10.0;

/// Lowest torque factor a gear can deliver: a zero gear ratio leaves the car
/// crawling instead of making it undriveable.
const MIN_GEAR_TORQUE: f32 = 0.05;

/// Hard ceiling for the suspension spring rate, including the automatic boost.
const MAX_SUSPENSION_STIFFNESS: f32 = 1.0e6;

/// Effective frontal area used by the aerodynamic drag model, in m².
const FRONTAL_AREA: f32 = 2.2;
/// Speed (m/s) at which the engine reaches the power cap implied by
/// `drive_force`. Beyond it, force falls as `drive_force * speed_cap / v`.
const POWER_CAP_SPEED: f32 = 25.0;

/// Largest simulation substep. Longer frames are split so real time is kept.
const SUBSTEP_DT: f32 = 1.0 / 60.0;
/// Pathological frames longer than this are clamped (1 s of catch-up work).
const MAX_FRAME_DT: f32 = 1.0;
/// Damper velocity is clamped so a teleport cannot create a huge force.
const MAX_COMPRESSION_VELOCITY: f32 = 5.0;
/// The chassis origin is kept just above the ground plane.
const GROUND_CLAMP_HEIGHT: f32 = 0.05;

const MIN_MASS: f32 = 100.0;
const MAX_MASS: f32 = 20_000.0;
const MAX_GEARS: usize = 6;

/// Identifiers for each of the 4 independent wheel corners.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WheelCorner {
    FrontLeft = 0,
    FrontRight = 1,
    RearLeft = 2,
    RearRight = 3,
}

/// One wheel's tire force for a step, in wheel-local Newtons: `x` along the
/// wheel's forward direction and `y` along its right direction.
///
/// [`Self::raw`] is the force the slip model asked for; [`Self::applied`] is
/// what acted on the car after the friction-ellipse clamp. They differ only
/// when the combined demand exceeds the tire's peak grip, in which case the
/// pair is scaled uniformly onto the ellipse - never clamped per axis.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TireForce {
    /// Pre-clamp force from the slip curve and the lateral model.
    pub raw: Vec2,
    /// Post-clamp force: `raw` times at most one, lying on the ellipse.
    pub applied: Vec2,
}

impl TireForce {
    pub const ZERO: Self = Self {
        raw: Vec2::ZERO,
        applied: Vec2::ZERO,
    };
}

/// State of an individual wheel including raycast suspension and tire slip dynamics.
#[derive(Debug, Clone)]
pub struct WheelState {
    pub corner: WheelCorner,
    pub relative_mount_point: Vec3,
    pub is_steering: bool,
    pub is_driven: bool,
    /// Wheel (tire) radius in metres. [`WheelState::new`] starts at the
    /// historical default; [`FourWheelVehicle::new`] replaces it with the
    /// configured [`ChassisGeometry::wheel_radius`].
    pub wheel_radius: f32,
    pub steer_angle: f32,
    pub current_suspension_length: f32,
    pub suspension_velocity: f32,
    pub is_grounded: bool,
    pub contact_normal: Vec3,
    pub contact_point: Vec3,
    /// Wheel spin state in rad/s, integrated from drive/brake torque and the
    /// ground reaction. Slip is measured from this against the ground speed.
    pub angular_velocity: f32,
    /// Measured longitudinal slip ratio `(ω·r − v) / max(|v|, floor)`.
    pub slip_ratio: f32,
    /// True when the slip floor is hiding the ratio (ground speed below
    /// [`SLIP_SPEED_FLOOR`]): consumers should not trust `slip_ratio`'s
    /// magnitude, only its sign.
    pub slip_low_speed: bool,
    pub slip_angle: f32,
    pub skid_intensity: f32,
    /// Tire force at the contact patch this step: the raw slip-model demand and
    /// the applied pair after the friction-ellipse clamp, in wheel-local
    /// Newtons. Zero while the wheel is airborne. Exposed for telemetry and
    /// tests; the simulation never reads it back.
    pub tire_force: TireForce,
    /// Spring + damper load before anti-roll, in Newtons.
    pub suspension_load: f32,
    /// Vertical load carried by this wheel after anti-roll, in Newtons.
    pub normal_load: f32,
    /// Load added or removed by the anti-roll bar (zero-sum).
    pub load_transfer: f32,
    /// Anti-roll bar contribution after axle clamping.
    pub anti_roll_load: f32,
    /// ABS brake pressure scale for this wheel: 1.0 = full pressure.
    pub brake_scale: f32,
    /// Whether ABS is currently releasing pressure on this wheel.
    pub abs_active: bool,
    /// Traction-control torque scale for this wheel: 1.0 = full drive torque.
    pub traction_control_scale: f32,
    /// Whether traction control is currently cutting torque on this wheel.
    pub traction_control_active: bool,
}

impl WheelState {
    pub fn new(corner: WheelCorner, mount: Vec3, is_steering: bool, is_driven: bool) -> Self {
        Self {
            corner,
            relative_mount_point: mount,
            is_steering,
            is_driven,
            wheel_radius: DEFAULT_WHEEL_RADIUS,
            steer_angle: 0.0,
            current_suspension_length: 0.45,
            suspension_velocity: 0.0,
            is_grounded: false,
            contact_normal: Vec3::UP,
            contact_point: Vec3::ZERO,
            angular_velocity: 0.0,
            slip_ratio: 0.0,
            slip_low_speed: false,
            slip_angle: 0.0,
            skid_intensity: 0.0,
            tire_force: TireForce::ZERO,
            suspension_load: 0.0,
            normal_load: 0.0,
            load_transfer: 0.0,
            anti_roll_load: 0.0,
            brake_scale: 1.0,
            abs_active: false,
            traction_control_scale: 1.0,
            traction_control_active: false,
        }
    }
}

/// 4-Wheel raycast vehicle physics simulation with RAGE transmission, suspension, and tire grip.
#[derive(Debug, Clone)]
pub struct FourWheelVehicle {
    pub handling: HandlingConfig,
    pub position: Vec3,
    pub rotation: Quat,
    pub linear_velocity: Vec3,
    pub angular_velocity: Vec3, // Pitch, Yaw, Roll rates
    pub wheels: [WheelState; 4],
    pub engine_rpm: f32,
    pub current_gear: i32, // -1 = Reverse, 0 = Neutral, 1..6 = Forward
    pub throttle: f32,
    pub brake: f32,
    pub handbrake: bool,
    pub steer_input: f32,
    /// True while reverse is engaged: brake and throttle held together at a
    /// standstill. Releasing the throttle (or rolling forwards again) clears
    /// it. While set, the brake pedal is the gear selector, not a brake.
    pub is_reversing: bool,
    pub is_engine_running: bool,
    /// Aggregate ABS flag: true while any wheel is releasing brake pressure.
    pub abs_active: bool,
    /// Whether ABS may modulate the brakes.
    pub abs_enabled: bool,
    /// Aggregate traction-control flag: true while any driven wheel is cut.
    pub traction_control_active: bool,
    /// Whether traction control may cut engine torque.
    pub traction_control_enabled: bool,
}

impl FourWheelVehicle {
    pub fn new(handling: HandlingConfig) -> Self {
        let handling = sanitize_handling(handling);
        // Spawn at the static equilibrium height instead of a fixed guess: a
        // light or soft car dropped from 0.5 m can bounce forever.
        let equilibrium_height = handling.suspension_rest_height();
        let geometry = handling.chassis;
        let mount_height = geometry.mount_height;
        let half_track = geometry.half_track();
        let half_wheelbase = geometry.half_wheelbase();

        let is_fwd = handling.drivetrain == DrivetrainType::FrontWheelDrive || handling.drivetrain == DrivetrainType::AllWheelDrive;
        let is_rwd = handling.drivetrain == DrivetrainType::RearWheelDrive || handling.drivetrain == DrivetrainType::AllWheelDrive;

        let mut wheels = [
            WheelState::new(WheelCorner::FrontLeft, Vec3::new(-half_track, mount_height, half_wheelbase), true, is_fwd),
            WheelState::new(WheelCorner::FrontRight, Vec3::new(half_track, mount_height, half_wheelbase), true, is_fwd),
            WheelState::new(WheelCorner::RearLeft, Vec3::new(-half_track, mount_height, -half_wheelbase), false, is_rwd),
            WheelState::new(WheelCorner::RearRight, Vec3::new(half_track, mount_height, -half_wheelbase), false, is_rwd),
        ];
        for wheel in &mut wheels {
            wheel.wheel_radius = geometry.wheel_radius;
        }

        Self {
            handling,
            position: Vec3::new(0.0, equilibrium_height, 0.0),
            rotation: Quat::IDENTITY,
            linear_velocity: Vec3::ZERO,
            angular_velocity: Vec3::ZERO,
            wheels,
            engine_rpm: 800.0, // Idle RPM
            current_gear: 1,
            throttle: 0.0,
            brake: 0.0,
            handbrake: false,
            steer_input: 0.0,
            is_reversing: false,
            is_engine_running: true,
            abs_active: false,
            abs_enabled: true,
            traction_control_active: false,
            traction_control_enabled: true,
        }
    }

    pub fn set_inputs(&mut self, throttle: f32, brake: f32, handbrake: bool, steer: f32) {
        self.throttle = sanitize_pedal(throttle);
        self.brake = sanitize_pedal(brake);
        self.handbrake = handbrake;
        self.steer_input = sanitize_steer(steer);
    }

    pub fn forward_vector(&self) -> Vec3 {
        self.rotation.rotate_vector(Vec3::FORWARD)
    }

    pub fn right_vector(&self) -> Vec3 {
        self.rotation.rotate_vector(Vec3::RIGHT)
    }

    pub fn up_vector(&self) -> Vec3 {
        self.rotation.rotate_vector(Vec3::UP)
    }

    pub fn get_speed_kmh(&self) -> f32 {
        self.linear_velocity.dot(&self.forward_vector()) * 3.6
    }

    /// Drive torque multiplier of the current gear, relative to first gear.
    ///
    /// Reverse uses the reverse ratio and every forward gear its own ratio, so
    /// a tall gear pulls less than a short one. The gearbox is always kept
    /// inside its configured range, so this is a bounded positive factor.
    fn gear_torque_factor(&self) -> f32 {
        let ratios = &self.handling.gear_ratios;
        let ratio = if self.is_reversing {
            ratios[0].abs()
        } else {
            let max_gear = self
                .handling
                .gear_count
                .min(ratios.len().saturating_sub(1))
                .max(1);
            let index = (self.current_gear.max(1) as usize).min(max_gear);
            ratios[index].abs()
        };
        let first = ratios[1].abs().max(MIN_GEAR_TORQUE);
        (ratio / first).max(MIN_GEAR_TORQUE)
    }

    /// Sum of the vertical load carried by all four wheels, in Newtons.
    pub fn total_normal_load(&self) -> f32 {
        self.wheels.iter().map(|w| w.normal_load).sum()
    }

    /// Sum of every wheel's anti-roll load transfer (should be zero).
    pub fn total_load_transfer(&self) -> f32 {
        self.wheels.iter().map(|w| w.load_transfer).sum()
    }

    /// Advances the 4-wheel physics simulation by delta time.
    ///
    /// Long frames are split into fixed-size substeps so the simulation keeps
    /// real time instead of silently running slow; frames longer than one
    /// second are clamped to bound the catch-up work. A non-finite `ground_y`
    /// is meaningless (there is no ground plane at NaN or infinity), so it is
    /// treated as the plane at the origin, matching the prologue's documented
    /// ground policy; without that an infinite ground reaches the tire torque
    /// arm (`ground_y - position.y`) and poisons the rotation with NaN.
    pub fn update(&mut self, dt: f32, ground_y: f32) {
        if !dt.is_finite() || dt <= 0.0 {
            return;
        }
        let ground_y = if ground_y.is_finite() { ground_y } else { 0.0 };
        let dt = dt.min(MAX_FRAME_DT);
        let substeps = (dt / SUBSTEP_DT).ceil().max(1.0) as usize;
        let step_dt = dt / substeps as f32;
        for _ in 0..substeps {
            self.step(step_dt, ground_y);
        }
    }

    /// One fixed physics step.
    fn step(&mut self, dt: f32, ground_y: f32) {
        // Recover from any non-finite value written directly into the public
        // fields: a poisoned input must never poison the state. `handling` is
        // public and is routinely written after construction, so it is
        // re-sanitised every step (the function is idempotent).
        self.handling = sanitize_handling(std::mem::take(&mut self.handling));
        self.throttle = sanitize_pedal(self.throttle);
        self.brake = sanitize_pedal(self.brake);
        self.steer_input = sanitize_steer(self.steer_input);

        let forward = self.forward_vector();
        let up = self.up_vector();

        // Reverse: at a standstill the brake acts as the reverse selector, so
        // brake + throttle backs the car up (the brake is suppressed while
        // reversing). A plain brake-to-stop keeps `throttle == 0` and stays
        // pinned, and an AI that never presses both pedals never reverses.
        let forward_speed_now = self.linear_velocity.dot(&forward);
        if self.brake > 0.0 && self.throttle > 0.0 && forward_speed_now.abs() < 1.0 {
            self.is_reversing = true;
        } else if self.throttle == 0.0 || forward_speed_now > 1.0 {
            self.is_reversing = false;
        }
        let drive_direction = if self.is_reversing { -1.0 } else { 1.0 };
        // While reversing the service brake is the gear selector, not a brake.
        let brake_input = if self.is_reversing { 0.0 } else { self.brake };

        // 1. Steering input with speed-sensitive lock reduction (RAGE steering curve)
        let speed_kmh = self.get_speed_kmh().abs();
        let speed_ratio = (speed_kmh / 120.0).min(0.7); // Reduces max lock at high speeds
        let effective_lock = self.handling.steering_lock * (1.0 - speed_ratio);
        let target_steer = self.steer_input * effective_lock;

        for w in &mut self.wheels {
            if w.is_steering {
                w.steer_angle = target_steer;
            } else {
                w.steer_angle = 0.0;
            }
        }

        // 2. Wheel Raycast Suspension & Contact Evaluation
        let mut base_load = [0.0f32; 4];
        let mut compression = [0.0f32; 4];
        let mut arms = [Vec3::ZERO; 4];

        for (index, w) in self.wheels.iter_mut().enumerate() {
            // Spring rest plus this wheel's tire radius.
            let max_ray_len = self.handling.suspension_rest_length + w.wheel_radius;
            let world_mount = self.position + self.rotation.rotate_vector(w.relative_mount_point);
            let ray_origin = world_mount;
            let wheel_bottom = ray_origin.y - max_ray_len;
            arms[index] = world_mount - self.position;

            if wheel_bottom <= ground_y {
                let was_grounded = w.is_grounded;
                w.is_grounded = true;
                w.contact_point = Vec3::new(ray_origin.x, ground_y, ray_origin.z);
                w.contact_normal = Vec3::UP;

                let hit_distance = (ray_origin.y - ground_y).max(0.0);
                let current_length = hit_distance - w.wheel_radius;
                let compression_distance = (self.handling.suspension_rest_length - current_length)
                    .clamp(0.0, self.handling.suspension_travel);

                // Difference over dt is noisy right after a landing or a
                // teleport, so it is clamped and skipped on the first frame.
                let raw_velocity = (w.current_suspension_length - current_length) / dt;
                let comp_velocity = if was_grounded {
                    raw_velocity.clamp(-MAX_COMPRESSION_VELOCITY, MAX_COMPRESSION_VELOCITY)
                } else {
                    0.0
                };
                w.suspension_velocity = comp_velocity;
                w.current_suspension_length = current_length;

                // Hooke's Law + Damper shock force. The damper is capped to a
                // multiple of the static wheel load: a landing or teleport
                // spike must never inject more energy than the spring can
                // absorb, or a light car pogos forever. Its coefficient is
                // also capped by corner mass / dt so the explicit damper term
                // stays stable (`dt·c/m < 2`): at the 100 kg sanitiser floor
                // the uncapped damper alone sustains a limit cycle.
                let spring_force = compression_distance * self.handling.suspension_stiffness;
                let corner_mass = self.handling.mass / 4.0;
                let stability_cap = corner_mass / dt;
                let comp_damping = self.handling.suspension_comp_damping.min(stability_cap);
                let rebound_damping = self.handling.suspension_rebound_damping.min(stability_cap);
                let damper_force = if comp_velocity >= 0.0 {
                    comp_velocity * comp_damping
                } else {
                    comp_velocity * rebound_damping
                };
                let static_wheel_load = self.handling.mass * 9.81 / 4.0;
                let damper_cap = static_wheel_load * DAMPER_LOAD_MULTIPLE;
                let damper_force = damper_force.clamp(-damper_cap, damper_cap);

                base_load[index] = (spring_force + damper_force).max(0.0);
                compression[index] = compression_distance;
            } else {
                w.is_grounded = false;
                w.current_suspension_length = self.handling.suspension_rest_length;
                w.skid_intensity = 0.0;
                base_load[index] = 0.0;
                compression[index] = 0.0;
            }

            w.suspension_load = base_load[index];
        }

        // 3. Anti-Roll Bars
        //
        // Each bar is a torsion spring across one axle: the compression
        // difference moves load from the extended wheel to the compressed one.
        // The transfer is clamped to the unloading wheel's available load, so a
        // saturated bar stays inside its own axle instead of leaking into the
        // other one through a global redistribution pass.
        let mut transfer = [0.0f32; 4];
        for axle in 0..2 {
            let left = axle * 2;
            let right_wheel = left + 1;
            let delta = if self.wheels[left].is_grounded && self.wheels[right_wheel].is_grounded {
                anti_roll_delta(
                    self.handling.anti_roll_bar_stiffness,
                    compression[left],
                    compression[right_wheel],
                    base_load[left],
                    base_load[right_wheel],
                )
            } else {
                0.0
            };

            transfer[left] += delta;
            transfer[right_wheel] -= delta;
        }

        let mut loads = distribute_loads(base_load, transfer);

        // An airborne wheel cannot carry load: hand its share to the wheels
        // that are still on the ground, keeping the total unchanged.
        let mut spill = 0.0f32;
        for (index, w) in self.wheels.iter().enumerate() {
            if !w.is_grounded {
                spill += loads[index];
                loads[index] = 0.0;
            }
        }
        if spill > 0.0 {
            let grounded_total: f32 = (0..4)
                .filter(|&index| self.wheels[index].is_grounded)
                .map(|index| loads[index])
                .sum();
            if grounded_total > 1.0e-6 {
                for (load, wheel) in loads.iter_mut().zip(self.wheels.iter()) {
                    if wheel.is_grounded {
                        *load += spill * *load / grounded_total;
                    }
                }
            }
        }

        for (index, w) in self.wheels.iter_mut().enumerate() {
            if w.is_grounded {
                w.normal_load = loads[index];
                w.load_transfer = loads[index] - base_load[index];
                w.anti_roll_load = w.load_transfer;
            } else {
                w.normal_load = 0.0;
                w.load_transfer = 0.0;
                w.anti_roll_load = 0.0;
            }
        }

        // Support and grip now read the same distributed load, so a wheel that
        // cannot carry force also cannot make grip.
        let mut total_suspension_force = Vec3::ZERO;
        let mut total_torque = Vec3::ZERO;
        for (index, w) in self.wheels.iter().enumerate() {
            if w.is_grounded {
                let force = up * w.normal_load;
                total_suspension_force += force;
                total_torque += arms[index].cross(force);
            }
        }

        // 4. Tire Forces, Wheel Spin, ABS and Traction Control
        let mut total_tire_force = Vec3::ZERO;
        self.abs_active = false;
        self.traction_control_active = false;
        let gear_torque_factor = self.gear_torque_factor();

        for (index, w) in self.wheels.iter_mut().enumerate() {
            if !w.is_grounded {
                w.slip_ratio = 0.0;
                w.slip_low_speed = false;
                w.slip_angle = 0.0;
                w.skid_intensity = 0.0;
                w.tire_force = TireForce::ZERO;
                w.abs_active = false;
                w.traction_control_active = false;
                w.brake_scale = approach(w.brake_scale, 1.0, ABS_APPLY_RATE, dt);
                w.traction_control_scale =
                    approach(w.traction_control_scale, 1.0, TC_APPLY_RATE, dt);
                continue;
            }

            let arm = arms[index];
            let radius = w.wheel_radius.max(0.05);
            let wheel_rot = Quat::from_axis_angle(up, w.steer_angle);
            let wheel_forward = (wheel_rot * self.rotation).rotate_vector(Vec3::FORWARD);
            let wheel_right = (wheel_rot * self.rotation).rotate_vector(Vec3::RIGHT);

            // Linear velocity at the wheel contact patch
            let wheel_velocity = self.linear_velocity + self.angular_velocity.cross(arm);
            let forward_speed = wheel_velocity.dot(&wheel_forward);
            let lateral_speed = wheel_velocity.dot(&wheel_right);

            w.slip_angle = if forward_speed.abs() > 0.5 {
                (-lateral_speed / forward_speed.abs()).atan()
            } else {
                0.0
            };

            // Measured slip from the integrated wheel spin, not from demanded force.
            let v_ref = forward_speed.abs().max(SLIP_SPEED_FLOOR);
            let omega0 = if w.angular_velocity.is_finite() {
                w.angular_velocity.clamp(-MAX_WHEEL_SPEED, MAX_WHEEL_SPEED)
            } else {
                0.0
            };
            let kappa0 = (omega0 * radius - forward_speed) / v_ref;
            let normalized0 = kappa0 / OPTIMAL_SLIP;
            let normal_load = w.normal_load;
            let grip_limit = normal_load * self.handling.tire_grip_longitudinal;
            let peak_torque = (grip_limit * radius).max(1.0);
            let mu0 = longitudinal_grip_curve(kappa0);
            let tire_force0 = grip_limit * mu0;

            // Engine drive demand for this wheel, capped by engine power so
            // top speed is bounded instead of growing with the gear ratio.
            let mut drive_force = 0.0;
            if self.is_engine_running && w.is_driven && self.throttle > 0.0 {
                let axle_fraction = if index < 2 {
                    self.handling.drive_bias_front
                } else {
                    1.0 - self.handling.drive_bias_front
                };
                let speed_for_power = forward_speed.abs().max(1.0);
                let power_scale = (POWER_CAP_SPEED / speed_for_power).min(1.0);
                // The engine power cap does not depend on the gear (F = P/v),
                // while the torque below it does: a tall gear pulls less.
                let torque_scale = gear_torque_factor.min(power_scale);
                drive_force = self.handling.drive_force
                    * self.throttle
                    * axle_fraction
                    * 0.5
                    * torque_scale
                    * drive_direction;
            }

            // Traction control: when a driven wheel's *measured* slip is over
            // the optimum, cut torque; hysteresis stops the flag chattering.
            // The magnitude is used so reverse wheelspin (negative slip) is
            // controlled as well, while plain reverse rolling (slip ~0) is not.
            let drive_normalized = normalized0.abs();
            let drive_torque_target =
                (peak_torque / (drive_force * radius).max(1.0)).clamp(MIN_TRACTION_SCALE, 1.0);
            let drive_force_target =
                (tire_force0 * radius * 0.8 / (drive_force * radius).max(1.0))
                    .clamp(MIN_TRACTION_SCALE, 1.0);
            // If the engine cannot even exceed the tire's peak torque there is
            // nothing to control, so a transient spin spike must not latch TC.
            let tc_available = self.traction_control_enabled
                && drive_force.abs() > 0.0
                && drive_force.abs() * radius > peak_torque;
            let engaged = if w.traction_control_active {
                tc_available && drive_normalized > TC_RELEASE_SLIP
            } else {
                tc_available && drive_normalized > TC_ENGAGE_SLIP
            };
            if engaged {
                let target = drive_torque_target.min(drive_force_target);
                let rate = if target < w.traction_control_scale {
                    TC_RELEASE_RATE
                } else {
                    TC_APPLY_RATE
                };
                w.traction_control_scale = approach(w.traction_control_scale, target, rate, dt);
            } else {
                // Never restore more torque than the tire can transmit, but
                // do not limit torque at all when traction control is off.
                let target = if self.traction_control_enabled && drive_force.abs() > 0.0 {
                    drive_torque_target
                } else {
                    1.0
                };
                w.traction_control_scale =
                    approach(w.traction_control_scale, target, TC_APPLY_RATE, dt);
            }
            // Availability is part of the flag: disabling TC must drop the
            // active flag immediately instead of waiting for the scale to
            // recover (the flag mirrors the ABS condition).
            w.traction_control_active = tc_available
                && (engaged || w.traction_control_scale < 0.99);
            if w.traction_control_active {
                self.traction_control_active = true;
            }
            drive_force *= w.traction_control_scale;

            // Brakes: service brake plus mechanical handbrake. ABS only
            // modulates the hydraulic service brake; the handbrake is a
            // mechanical lock, so it stays at full force even while ABS is
            // release-modulating the service brake (otherwise ABS spins a
            // handbrake-locked rear wheel back up and defeats the drift the
            // handbrake exists to initiate). Every ABS target below is
            // therefore computed against the service brake alone.
            let service_brake = self.handling.brake_force * brake_input * 0.25;
            let handbrake_force = if self.handbrake && !w.is_steering {
                self.handling.handbrake_force * 0.5
            } else {
                0.0
            };
            let service_torque = service_brake * radius;
            let brake_taper = (forward_speed.abs() / BRAKE_TAPER_SPEED).min(1.0);

            // ABS with hysteresis and a low-speed cut-out. It is a no-op when
            // the wheel is not actually beyond the optimal slip.
            let abs_available = self.abs_enabled
                && service_brake > 0.0
                && forward_speed.abs() > ABS_MIN_SPEED
                && service_brake * radius > peak_torque;
            let brake_torque_target =
                (peak_torque / service_torque.max(1.0)).clamp(MIN_BRAKE_SCALE, 1.0);
            let brake_force_target = (tire_force0.abs() * radius * 0.8 / service_torque.max(1.0))
                .clamp(MIN_BRAKE_SCALE, 1.0);
            let engaged = if w.abs_active {
                abs_available && normalized0.abs() > ABS_RELEASE_SLIP
            } else {
                abs_available && normalized0.abs() > ABS_ENGAGE_SLIP
            };
            if engaged {
                let target = brake_torque_target.min(brake_force_target);
                let rate = if target < w.brake_scale {
                    ABS_RELEASE_RATE
                } else {
                    ABS_APPLY_RATE
                };
                w.brake_scale = approach(w.brake_scale, target, rate, dt);
            } else {
                // Never restore more brake torque than the tire can take.
                let target = if abs_available {
                    brake_torque_target
                } else {
                    1.0
                };
                w.brake_scale = approach(w.brake_scale, target, ABS_APPLY_RATE, dt);
            }
            w.abs_active = engaged || (abs_available && w.brake_scale < 0.99);
            if w.abs_active {
                self.abs_active = true;
            }
            let brake_force =
                (service_brake * w.brake_scale + handbrake_force) * brake_taper;

            // Wheel spin integration: I·ω̇ = T_drive − T_brake − Fx(ω)·r, solved
            // implicitly (see `solve_wheel_spin`).
            let drive_torque = drive_force * radius;
            let brake_torque = brake_force * radius;
            let brake_direction = if omega0.abs() > 1.0e-4 {
                omega0.signum()
            } else if forward_speed.abs() > 1.0e-4 {
                forward_speed.signum()
            } else {
                0.0
            };
            let brake_load = brake_torque * brake_direction;

            let mut omega1 = solve_wheel_spin(
                WheelSpin {
                    omega0,
                    forward_speed,
                    radius,
                    grip_limit,
                    v_ref,
                    brake_load,
                    drive_torque,
                    dt,
                },
                3,
            );
            // Brakes can stop a wheel but never spin it backwards. A wheel that
            // was turning and would cross zero is held at zero, and a wheel
            // already at zero may not be driven against the ground direction
            // either (`omega0 == 0` is not exempt: the brake would otherwise
            // spin a locked wheel backwards). It may still spin *up* with the
            // ground, which is what the ABS release phase relies on.
            if brake_load.abs() > drive_torque.abs()
                && (omega0 * omega1 < 0.0 || (omega0 == 0.0 && brake_direction * omega1 < 0.0))
            {
                omega1 = 0.0;
            }
            w.angular_velocity = omega1;

            let kappa = (omega1 * radius - forward_speed) / v_ref;
            w.slip_low_speed = forward_speed.abs() < SLIP_SPEED_FLOOR;
            w.slip_ratio = kappa.clamp(-MAX_REPORTED_SLIP, MAX_REPORTED_SLIP);
            let longitudinal_force = grip_limit * longitudinal_grip_curve(kappa);

            // Lateral cornering friction (Pacejka approximation), reduced once
            // the tire is sliding so a locked wheel cannot steer.
            let lateral_friction = if self.handbrake && !w.is_steering {
                // Handbrake causes rear tire lateral slip break (drift initiated)
                self.handling.tire_grip_lateral * 0.35
            } else {
                self.handling.tire_grip_lateral
            };
            let lateral_scale = lateral_grip_scale(kappa);
            let lateral_limit = normal_load * lateral_friction * 1.2;

            let lateral_force = (-lateral_speed * normal_load * lateral_friction * 0.08
                * lateral_scale)
                .clamp(-lateral_limit, lateral_limit);

            // Friction ellipse: combined longitudinal + lateral force cannot
            // exceed the tire's peak grip.
            let ellipse = ((longitudinal_force / grip_limit.max(1.0)).powi(2)
                + (lateral_force / (normal_load * lateral_friction).max(1.0)).powi(2))
            .sqrt();
            let combination_scale = if ellipse > 1.0 { 1.0 / ellipse } else { 1.0 };

            let tire_force_vec = (wheel_forward * longitudinal_force
                + wheel_right * lateral_force)
                * combination_scale;
            // Report the force actually applied, projected back on the wheel
            // axes, so the observable cannot drift from the physics.
            w.tire_force = TireForce {
                raw: Vec2::new(longitudinal_force, lateral_force),
                applied: Vec2::new(
                    tire_force_vec.dot(&wheel_forward),
                    tire_force_vec.dot(&wheel_right),
                ),
            };
            total_tire_force += tire_force_vec;
            // Tire forces act at the contact patch (below the CG), not at the
            // suspension mount, so they pitch/roll the body the right way.
            let tire_arm = Vec3::new(arm.x, ground_y - self.position.y, arm.z);
            total_torque += tire_arm.cross(tire_force_vec);

            // Skid / smoke intensity
            let excess_slip = (kappa.abs() / OPTIMAL_SLIP - 1.0).max(0.0);
            let total_slip = (w.slip_angle.abs() * 2.0
                + (lateral_speed.abs() / 15.0)
                + excess_slip * 0.5)
                .min(1.0);
            w.skid_intensity = if self.handbrake && !w.is_steering {
                1.0
            } else if total_slip > 0.35 {
                total_slip
            } else {
                0.0
            };
        }

        // 5. Aerodynamic Drag and Downforce
        let current_speed = self.linear_velocity.length();
        let drag_force = -self.linear_velocity
            * (0.5 * 1.225 * self.handling.drag_coefficient * FRONTAL_AREA * current_speed);
        let downforce = -up * (self.handling.downforce_mult * current_speed * current_speed * 0.5);

        // 6. Gravity
        let gravity_force = Vec3::new(0.0, -9.81 * self.handling.mass, 0.0);

        // Net Forces and Acceleration
        let mass = self.handling.mass.max(1.0);
        let forward_speed_before = self.linear_velocity.dot(&forward);
        let net_force = total_suspension_force + total_tire_force + drag_force + downforce + gravity_force;
        let linear_accel = net_force / mass;

        self.linear_velocity += linear_accel * dt;
        let speed = self.linear_velocity.length();
        if speed > MAX_LINEAR_SPEED {
            self.linear_velocity *= MAX_LINEAR_SPEED / speed;
        }
        self.position += self.linear_velocity * dt;

        // Braking must never carry the car through zero and keep pushing:
        // clamp the forward component when a stop is reached this step. Inside
        // the brake taper zone a held brake (or handbrake) pins the car there
        // instead of letting it creep at the wheel-cycle speed.
        if (brake_input > 0.0 || self.handbrake) && self.throttle == 0.0 {
            let forward_speed_after = self.linear_velocity.dot(&forward);
            if forward_speed_before * forward_speed_after < 0.0
                || (forward_speed_after.abs() < BRAKE_TAPER_SPEED
                    && forward_speed_before.abs() < BRAKE_TAPER_SPEED)
            {
                self.linear_velocity -= forward * forward_speed_after;
            }
        }

        // Ground clamping prevention from falling through floor.
        if self.position.y < ground_y + GROUND_CLAMP_HEIGHT {
            self.position.y = ground_y + GROUND_CLAMP_HEIGHT;
            if self.linear_velocity.y < 0.0 {
                self.linear_velocity.y = 0.0;
            }
        }

        // 7. Rotational Dynamics (Yaw, Pitch, Roll)
        let inertia = mass * 2.5; // Simplified box inertia
        let angular_accel = total_torque / inertia;
        self.angular_velocity += angular_accel * dt;

        // Rotational damping
        self.angular_velocity *= 1.0 - (4.0 * dt).min(0.95);

        let angle_delta = self.angular_velocity.length() * dt;
        if angle_delta > 1e-5 {
            let rot_axis = self.angular_velocity.normalize();
            let delta_q = Quat::from_axis_angle(rot_axis, angle_delta);
            self.rotation = (delta_q * self.rotation).normalize();
        }

        // 8. Engine RPM & Automatic Transmission Shifting
        self.update_transmission(dt);
    }

    /// Simulates automatic transmission gear shifts and engine RPM tachometer.
    fn update_transmission(&mut self, _dt: f32) {
        let forward_speed = self.get_speed_kmh();

        if self.is_reversing || forward_speed < -1.0 {
            self.current_gear = -1; // Reverse
            let gear_ratio = self.handling.gear_ratios[0].abs();
            self.engine_rpm = (800.0 + forward_speed.abs() * gear_ratio * self.handling.final_drive_ratio * 40.0).clamp(800.0, 7500.0);
            return;
        }

        if self.current_gear <= 0 {
            self.current_gear = 1;
        }

        let max_gear = self
            .handling
            .gear_count
            .min(self.handling.gear_ratios.len() - 1)
            .max(1);
        let gear_idx = (self.current_gear as usize).min(max_gear);
        self.current_gear = gear_idx as i32;
        let gear_ratio = self.handling.gear_ratios[gear_idx];
        let theoretical_rpm = 800.0 + forward_speed.max(0.0) * gear_ratio * self.handling.final_drive_ratio * 25.0;

        self.engine_rpm = theoretical_rpm.clamp(800.0, 7500.0);

        // Automatic shift up at 6200 RPM
        if self.engine_rpm > 6200.0 && self.current_gear < max_gear as i32 {
            self.current_gear += 1;
        }
        // Automatic shift down below 2200 RPM
        else if self.engine_rpm < 2200.0 && self.current_gear > 1 {
            self.current_gear -= 1;
        }
    }
}

/// Inputs of one wheel's implicit wheel-spin solve.
#[derive(Clone, Copy)]
struct WheelSpin {
    /// Wheel speed at the start of the step, rad/s.
    omega0: f32,
    /// Contact-patch forward speed, m/s.
    forward_speed: f32,
    /// Wheel (tire) radius, m.
    radius: f32,
    /// Peak longitudinal tire force, N.
    grip_limit: f32,
    /// Speed floor used to regularise the slip ratio.
    v_ref: f32,
    /// Brake torque in the wheel's rotation direction, N·m.
    brake_load: f32,
    /// Drive torque, N·m.
    drive_torque: f32,
    /// Substep length, s.
    dt: f32,
}

/// Solves `I·ω̇ = T_drive − T_brake − Fx(ω)·r` for the end-of-step wheel speed.
///
/// Explicit Euler is only stable while `dt·λ < 2` with
/// `λ = r²·grip/(I·OPT·v_ref)`, i.e. above a grip-dependent critical speed of
/// several m/s: every launch, parking manoeuvre and stop sits in the divergent
/// regime and pumps a child limit cycle through the brakes. Newton steps on the
/// bounded grip curve converge in the linear region and never diverge in the
/// sliding one (there the slope is ~0 and the update is a plain bounded Euler
/// step, which has no positive feedback to amplify).
///
/// `iterations` is a parameter so the model check can prove that iteration
/// counts drive the residual down monotonically instead of trusting a fixed 3.
fn solve_wheel_spin(spin: WheelSpin, iterations: usize) -> f32 {
    let WheelSpin {
        omega0,
        forward_speed,
        radius,
        grip_limit,
        v_ref,
        brake_load,
        drive_torque,
        dt,
    } = spin;
    let mut omega1 = omega0;
    for _ in 0..iterations {
        let kappa = (omega1 * radius - forward_speed) / v_ref;
        let residual = WHEEL_INERTIA * (omega1 - omega0) / dt
            + radius * grip_limit * longitudinal_grip_curve(kappa)
            + brake_load
            - drive_torque;
        // d(mu)/d(omega) of the grip curve, by a bounded central difference so
        // the piecewise curve needs no hand-written derivative.
        let probe = 1.0e-3;
        let slope = (longitudinal_grip_curve(kappa + probe)
            - longitudinal_grip_curve(kappa - probe))
            / (2.0 * probe);
        // Only the rising (positive-feedback) part of the curve needs the
        // implicit solve; past the peak the slope is negative and a plain step
        // is already stable, so it is not fed to Newton (a negative Jacobian
        // could jump to the other branch).
        let jacobian =
            WHEEL_INERTIA / dt + radius * radius * grip_limit * slope.max(0.0) / v_ref;
        if !jacobian.is_finite() || jacobian.abs() < 1.0e-3 {
            break;
        }
        omega1 = (omega1 - residual / jacobian).clamp(-MAX_WHEEL_SPEED, MAX_WHEEL_SPEED);
    }
    omega1
}

/// Sanitises a pedal input; non-finite values are treated as released.
fn sanitize_pedal(value: f32) -> f32 {
    if value.is_finite() {
        value.clamp(0.0, 1.0)
    } else {
        0.0
    }
}

/// Sanitises a steering input; non-finite values are treated as centred.
fn sanitize_steer(value: f32) -> f32 {
    if value.is_finite() {
        value.clamp(-1.0, 1.0)
    } else {
        0.0
    }
}

/// Returns `value` when finite, otherwise `fallback`.
fn finite_or(value: f32, fallback: f32) -> f32 {
    if value.is_finite() {
        value
    } else {
        fallback
    }
}

/// Validates chassis geometry so malformed public fields cannot poison or
/// collapse the simulation.
///
/// A non-finite or non-positive length is meaningless, so it falls back to the
/// historical default; a finite positive one is clamped to the legal range.
fn sanitize_chassis(chassis: ChassisGeometry) -> ChassisGeometry {
    let defaults = ChassisGeometry::default();
    let sanitize = |value: f32, default: f32, min: f32, max: f32| {
        if value.is_finite() && value > 0.0 {
            value.clamp(min, max)
        } else {
            default
        }
    };
    ChassisGeometry {
        track: sanitize(chassis.track, defaults.track, MIN_TRACK, MAX_TRACK),
        wheelbase: sanitize(chassis.wheelbase, defaults.wheelbase, MIN_WHEELBASE, MAX_WHEELBASE),
        wheel_radius: sanitize(
            chassis.wheel_radius,
            defaults.wheel_radius,
            MIN_WHEEL_RADIUS,
            MAX_WHEEL_RADIUS,
        ),
        mount_height: sanitize(
            chassis.mount_height,
            defaults.mount_height,
            MIN_MOUNT_HEIGHT,
            MAX_MOUNT_HEIGHT,
        ),
    }
}

/// Validates a handling configuration so malformed public fields cannot
/// poison or panic the simulation.
fn sanitize_handling(mut handling: HandlingConfig) -> HandlingConfig {
    let defaults = HandlingConfig::default();

    handling.chassis = sanitize_chassis(handling.chassis);
    handling.mass = finite_or(handling.mass, defaults.mass).clamp(MIN_MASS, MAX_MASS);
    handling.drag_coefficient =
        finite_or(handling.drag_coefficient, defaults.drag_coefficient).clamp(0.0, 2.0);
    handling.downforce_mult =
        finite_or(handling.downforce_mult, defaults.downforce_mult).clamp(0.0, 20.0);
    handling.drive_bias_front = finite_or(handling.drive_bias_front, 0.0).clamp(0.0, 1.0);
    handling.gear_count = handling.gear_count.clamp(1, MAX_GEARS);
    for ratio in &mut handling.gear_ratios {
        *ratio = finite_or(*ratio, 1.0);
    }
    handling.final_drive_ratio =
        finite_or(handling.final_drive_ratio, defaults.final_drive_ratio).clamp(0.1, 20.0);
    // Non-finite values fall back to the defaults uniformly: a single NaN
    // brake column must not silently delete all braking.
    handling.drive_force =
        finite_or(handling.drive_force, defaults.drive_force).clamp(0.0, 1.0e6);
    handling.brake_force =
        finite_or(handling.brake_force, defaults.brake_force).clamp(0.0, 1.0e6);
    handling.handbrake_force =
        finite_or(handling.handbrake_force, defaults.handbrake_force).clamp(0.0, 1.0e6);
    handling.steering_lock =
        finite_or(handling.steering_lock, defaults.steering_lock).clamp(0.05, 1.2);
    handling.suspension_stiffness =
        finite_or(handling.suspension_stiffness, defaults.suspension_stiffness)
            .clamp(1000.0, MAX_SUSPENSION_STIFFNESS);
    handling.suspension_comp_damping =
        finite_or(handling.suspension_comp_damping, defaults.suspension_comp_damping)
            .clamp(0.0, 1.0e6);
    handling.suspension_rebound_damping = finite_or(
        handling.suspension_rebound_damping,
        defaults.suspension_rebound_damping,
    )
    .clamp(0.0, 1.0e6);
    handling.suspension_travel =
        finite_or(handling.suspension_travel, defaults.suspension_travel).clamp(0.05, 0.5);
    handling.suspension_rest_length =
        finite_or(handling.suspension_rest_length, defaults.suspension_rest_length)
            .clamp(0.1, 1.0);
    handling.anti_roll_bar_stiffness =
        finite_or(handling.anti_roll_bar_stiffness, defaults.anti_roll_bar_stiffness)
            .clamp(0.0, 1.0e6);
    handling.tire_grip_lateral =
        finite_or(handling.tire_grip_lateral, defaults.tire_grip_lateral).clamp(0.05, 2.5);
    handling.tire_grip_longitudinal =
        finite_or(handling.tire_grip_longitudinal, defaults.tire_grip_longitudinal)
            .clamp(0.05, 2.5);

    // Cross-validate rest length and travel against the geometry: the spring
    // boost below targets 80% of the travel, and the chassis origin cannot go
    // below the ground clamp, so a rest length shorter than that would leave
    // the car resting on the clamp at a fraction of its weight. Both fields
    // are individually legal; the combination is what has to be checked.
    // Rest length is raised rather than travel cut, so the requested travel
    // (the useful part) is preserved.
    let min_rest_length = handling.suspension_travel * 0.8 + handling.chassis.min_suspension_origin();
    handling.suspension_rest_length = handling
        .suspension_rest_length
        .max(min_rest_length)
        .min(1.0);

    // Support the curb weight inside 80% of the available travel so a heavy
    // car does not rest on the ground clamp at a fraction of its weight.
    // The boost is part of the cap, not an exemption from it.
    let required_stiffness =
        handling.mass * 9.81 / (4.0 * handling.suspension_travel * 0.8);
    handling.suspension_stiffness = handling
        .suspension_stiffness
        .max(required_stiffness)
        .min(MAX_SUSPENSION_STIFFNESS);

    // Make the drive split coherent with the drivetrain: a RWD car must send
    // all of its torque to the rear axle, not 60% of it.
    handling.drive_bias_front = match handling.drivetrain {
        DrivetrainType::FrontWheelDrive => 1.0,
        DrivetrainType::RearWheelDrive => 0.0,
        DrivetrainType::AllWheelDrive => handling.drive_bias_front,
    };

    handling
}

impl HandlingConfig {
    /// Chassis-origin height at which the springs exactly carry the curb
    /// weight, i.e. the static equilibrium the simulation settles to.
    ///
    /// Used as the spawn height so a light or soft car does not start airborne
    /// and pogo on its landing. Sanitises itself, so it is safe on any input.
    fn suspension_rest_height(&self) -> f32 {
        let handling = sanitize_handling(self.clone());
        let geometry = handling.chassis;
        let static_compression =
            (handling.mass * 9.81 / (4.0 * handling.suspension_stiffness))
                .clamp(0.0, handling.suspension_travel);
        // Mirrors the raycast: current_length = origin.y + mount_height
        // − ground − wheel_radius at equilibrium equals rest − compression.
        (handling.suspension_rest_length - static_compression + geometry.wheel_radius
            - geometry.mount_height)
            .max(GROUND_CLAMP_HEIGHT)
    }
}

/// Anti-roll load moved across one axle, clamped to the load available on the
/// wheel that is being unloaded.
fn anti_roll_delta(
    stiffness: f32,
    left_compression: f32,
    right_compression: f32,
    left_load: f32,
    right_load: f32,
) -> f32 {
    let raw = stiffness * (left_compression - right_compression);
    raw.clamp(-left_load.max(0.0), right_load.max(0.0))
}

/// Applies a zero-sum load transfer to the per-wheel base loads.
///
/// The returned loads always sum to the same total as `base`, even when a
/// wheel would be pushed below zero: the clamped wheel stays at zero and the
/// remaining wheels absorb (or give back) the difference proportionally.
fn distribute_loads(base: [f32; 4], transfer: [f32; 4]) -> [f32; 4] {
    let target: f32 = base.iter().sum();
    let tolerance = 1.0e-3_f32.max(target * 1.0e-6);
    let mut load = [0.0f32; 4];

    for ((slot, &base_load), &offset) in load.iter_mut().zip(base.iter()).zip(transfer.iter()) {
        *slot = (base_load + offset).max(0.0);
    }

    // A few fixed-point passes are enough to remove clamping error; the loop is
    // bounded so this stays deterministic and cheap.
    for _ in 0..4 {
        let sum: f32 = load.iter().sum();
        let residual = target - sum;
        if residual.abs() <= tolerance {
            break;
        }
        let available: f32 = load.iter().sum();
        if available <= 1.0e-6 {
            break;
        }
        for slot in &mut load {
            *slot = (*slot + *slot / available * residual).max(0.0);
        }
    }

    load
}

/// Normalised grip multiplier: linear to the peak, then falling to the
/// sliding-friction asymptote.
fn normalized_grip(magnitude: f32) -> f32 {
    if magnitude.is_finite() {
        if magnitude <= 1.0 {
            magnitude
        } else {
            (1.0 - SLIDE_FALLOFF * (magnitude - 1.0).min(1.0)).max(SLIDE_GRIP_FRACTION)
        }
    } else {
        0.0
    }
}

/// Signed longitudinal friction coefficient for a physical slip ratio.
///
/// The curve peaks at [`OPTIMAL_SLIP`], is linear below it (so a tire below the
/// limit delivers exactly the demanded force) and slides above it.
fn longitudinal_grip_curve(slip_ratio: f32) -> f32 {
    if !slip_ratio.is_finite() {
        return 0.0;
    }
    let magnitude = normalized_grip((slip_ratio / OPTIMAL_SLIP).abs());
    if slip_ratio < 0.0 {
        -magnitude
    } else {
        magnitude
    }
}

/// Fraction of lateral grip left at a given longitudinal slip ratio.
///
/// A tire past its optimal slip is sliding, so it cannot generate much
/// cornering force. This is what makes a locked-wheel stop unsteerable while
/// ABS keeps the car controllable.
fn lateral_grip_scale(slip_ratio: f32) -> f32 {
    if !slip_ratio.is_finite() {
        return 0.0;
    }
    let excess = ((slip_ratio / OPTIMAL_SLIP).abs() - 1.0).clamp(0.0, 1.0);
    (1.0 - excess * 0.7).max(0.2)
}

/// Moves `current` towards `target` by an exponential fraction of the gap.
fn approach(current: f32, target: f32, rate: f32, dt: f32) -> f32 {
    let blend = (rate * dt).clamp(0.0, 1.0);
    current + (target - current) * blend
}

#[cfg(test)]
mod tests {
    use super::*;

    fn settled_car(handling: HandlingConfig) -> FourWheelVehicle {
        let mut car = FourWheelVehicle::new(handling);
        car.position = Vec3::new(0.0, 0.5, 0.0);
        for _ in 0..120 {
            car.update(1.0 / 60.0, 0.0);
        }
        car
    }

    fn speed_up(car: &mut FourWheelVehicle, steps: usize) {
        car.set_inputs(1.0, 0.0, false, 0.0);
        for _ in 0..steps {
            car.update(1.0 / 60.0, 0.0);
        }
    }

    fn max_wheel_slip(car: &FourWheelVehicle) -> f32 {
        car.wheels
            .iter()
            .map(|w| w.slip_ratio.abs())
            .fold(0.0, f32::max)
    }

    fn all_finite(car: &FourWheelVehicle) -> bool {
        car.position.x.is_finite()
            && car.position.y.is_finite()
            && car.position.z.is_finite()
            && car.linear_velocity.length().is_finite()
            && car.angular_velocity.length().is_finite()
            && car.wheels.iter().all(|w| {
                w.normal_load.is_finite()
                    && w.slip_ratio.is_finite()
                    && w.angular_velocity.is_finite()
                    && w.brake_scale.is_finite()
                    && w.traction_control_scale.is_finite()
            })
    }

    // ---- load distribution -------------------------------------------------

    #[test]
    fn distribute_loads_conserves_total_when_clamped() {
        let base = [3000.0, 3000.0, 3000.0, 3000.0];
        let transfer = [-5000.0, 1000.0, 2000.0, 2000.0]; // zero-sum
        let loads = distribute_loads(base, transfer);
        let total: f32 = loads.iter().sum();
        assert!((total - 12000.0).abs() < 0.5, "total load changed: {total}");
        assert!(loads.iter().all(|&load| load >= 0.0));
        assert!(loads[0] < 1.0, "clamped wheel should stay at zero");
        assert!(loads[1] > 3000.0, "other wheels should absorb the share");
    }

    #[test]
    fn anti_roll_transfer_is_clamped_to_axle_loads() {
        // A very stiff bar wants to move 15 kN, but only 3.8 kN is available.
        let delta = anti_roll_delta(150_000.0, 0.1, 0.0, 3800.0, 3800.0);
        assert!((delta - 3800.0).abs() < 1.0e-3, "delta={delta}");
        assert!(3800.0 + delta >= 0.0);
        assert!(3800.0 - delta >= 0.0);

        // The same clamp works in the other direction.
        let delta = anti_roll_delta(150_000.0, 0.0, 0.1, 3800.0, 3800.0);
        assert!((delta + 3800.0).abs() < 1.0e-3, "delta={delta}");
    }

    // ---- grip curves -------------------------------------------------------

    #[test]
    fn grip_curve_peaks_at_optimal_slip_then_falls() {
        assert!((longitudinal_grip_curve(OPTIMAL_SLIP) - 1.0).abs() < 1.0e-6);
        assert!((longitudinal_grip_curve(-OPTIMAL_SLIP) + 1.0).abs() < 1.0e-6);
        assert_eq!(longitudinal_grip_curve(0.0), 0.0);
        assert_eq!(longitudinal_grip_curve(f32::NAN), 0.0);
        assert!(longitudinal_grip_curve(OPTIMAL_SLIP * 0.5) < 1.0);
        assert!(longitudinal_grip_curve(OPTIMAL_SLIP * 3.0) < longitudinal_grip_curve(OPTIMAL_SLIP));
        assert!(longitudinal_grip_curve(-OPTIMAL_SLIP * 3.0) < 0.0);
    }

    #[test]
    fn lateral_grip_falls_off_past_optimal_slip() {
        assert_eq!(lateral_grip_scale(OPTIMAL_SLIP * 0.5), 1.0);
        assert!(lateral_grip_scale(OPTIMAL_SLIP * 3.0) < lateral_grip_scale(OPTIMAL_SLIP));
        assert_eq!(lateral_grip_scale(f32::NAN), 0.0);
    }

    // ---- anti-roll ---------------------------------------------------------

    #[test]
    fn anti_roll_is_zero_on_flat_symmetric_load() {
        let car = settled_car(HandlingConfig::default());
        for w in &car.wheels {
            assert!(w.is_grounded, "{:?} should be grounded", w.corner);
            assert!(
                w.anti_roll_load.abs() < 1.0e-3,
                "{:?} anti-roll load on flat ground: {}",
                w.corner,
                w.anti_roll_load
            );
        }
    }

    #[test]
    fn anti_roll_reduces_body_roll() {
        fn roll_indicator(stiffness: f32) -> f32 {
            let mut car = settled_car(HandlingConfig {
                anti_roll_bar_stiffness: stiffness,
                ..Default::default()
            });
            car.set_inputs(1.0, 0.0, false, 1.0);
            for _ in 0..90 {
                car.update(1.0 / 60.0, 0.0);
            }
            // The right vector only tilts out of the horizontal plane when the
            // body rolls (yaw keeps it level and pitch barely moves it).
            car.rotation.rotate_vector(Vec3::RIGHT).y.abs()
        }

        let soft = roll_indicator(0.0);
        let stiff = roll_indicator(150_000.0);
        assert!(soft > 1.0e-4, "the test maneuver should roll the body: {soft}");
        assert!(
            stiff < soft,
            "anti-roll bar should reduce body roll: soft={soft}, stiff={stiff}"
        );
    }

    // ---- static load and weight transfer -----------------------------------

    #[test]
    fn static_load_matches_weight_for_every_mass() {
        for mass in [1000.0, 1550.0, 2100.0, 2600.0] {
            let car = settled_car(HandlingConfig {
                mass,
                ..Default::default()
            });
            let total = car.total_normal_load();
            let weight = mass * 9.81;
            assert!(
                (total - weight).abs() < weight * 0.02,
                "mass {mass}: wheels carry {total} N of {weight} N"
            );
            assert!(
                car.position.y > GROUND_CLAMP_HEIGHT + 0.05,
                "mass {mass} rests on the ground clamp at y={}",
                car.position.y
            );
        }
    }

    #[test]
    fn load_distribution_conserves_total_load() {
        let mut car = settled_car(HandlingConfig::default());
        car.set_inputs(1.0, 0.0, false, 0.6);
        for _ in 0..180 {
            car.update(1.0 / 60.0, 0.0);

            let base: f32 = car.wheels.iter().map(|w| w.suspension_load).sum();
            let total = car.total_normal_load();
            assert!(
                (base - total).abs() < 1.0,
                "load must be conserved: suspension={base}, normal={total}"
            );
            assert!(
                car.total_load_transfer().abs() < 1.0,
                "load transfer must be zero-sum: {}",
                car.total_load_transfer()
            );
            assert!(car.wheels.iter().all(|w| w.normal_load >= 0.0));
        }
    }

    #[test]
    fn braking_transfers_load_forward_with_physical_magnitude() {
        let mut car = settled_car(HandlingConfig::default());
        car.linear_velocity = car.forward_vector() * 20.0;
        car.set_inputs(0.0, 1.0, false, 0.0);

        // Let the pitch transient settle, then average the last stretch.
        for _ in 0..90 {
            car.update(1.0 / 60.0, 0.0);
        }

        let speed_before = car.linear_velocity.length();
        let mut differential_sum = 0.0;
        let samples = 20;
        for _ in 0..samples {
            car.update(1.0 / 60.0, 0.0);
            let front = car.wheels[0].normal_load + car.wheels[1].normal_load;
            let rear = car.wheels[2].normal_load + car.wheels[3].normal_load;
            differential_sum += front - rear;
        }
        let speed_after = car.linear_velocity.length();
        let elapsed = samples as f32 / 60.0;
        let deceleration = (speed_before - speed_after) / elapsed;
        let cg_height = car.position.y.max(0.2);
        let physical = 2.0 * car.handling.mass * deceleration * cg_height
            / (2.0 * car.handling.chassis.half_wheelbase());
        let measured = differential_sum / samples as f32;

        assert!(measured > 0.0, "braking should load the front axle: {measured}");
        assert!(
            (measured - physical).abs() < physical * 0.2,
            "front-rear differential {measured} N vs physical {physical} N"
        );
    }

    #[test]
    fn lateral_weight_transfer_loads_the_outside_wheels() {
        let mut car = settled_car(HandlingConfig::default());
        car.linear_velocity = car.forward_vector() * 15.0;
        car.set_inputs(0.3, 0.0, false, 1.0);
        for _ in 0..60 {
            car.update(1.0 / 60.0, 0.0);
        }

        let left = car.wheels[0].normal_load + car.wheels[2].normal_load;
        let right = car.wheels[1].normal_load + car.wheels[3].normal_load;
        assert!(
            left > right,
            "a right turn should load the left wheels: left={left}, right={right}"
        );
    }

    // ---- chassis geometry --------------------------------------------------

    /// Parsed body bounds of the prologue SUV (2.3047 m wide, 1.8022 m tall,
    /// 5.2773 m long), centred in X/Z with its tire bottoms at y = 0.
    fn suv_model_bounds() -> (Vec3, Vec3) {
        (
            Vec3::new(-1.15235, 0.0, -2.63865),
            Vec3::new(1.15235, 1.8022, 2.63865),
        )
    }

    #[test]
    fn default_chassis_is_the_historical_chassis() {
        let geometry = ChassisGeometry::default();
        assert_eq!(geometry.track, 1.70);
        assert_eq!(geometry.wheelbase, 2.70);
        assert_eq!(geometry.wheel_radius, 0.34);
        assert_eq!(geometry.mount_height, 0.35);
        assert_eq!(geometry.half_track(), 0.85);
        assert_eq!(geometry.half_wheelbase(), 1.35);

        let car = FourWheelVehicle::new(HandlingConfig::default());
        let expected = [
            Vec3::new(-0.85, 0.35, 1.35),
            Vec3::new(0.85, 0.35, 1.35),
            Vec3::new(-0.85, 0.35, -1.35),
            Vec3::new(0.85, 0.35, -1.35),
        ];
        for (wheel, mount) in car.wheels.iter().zip(expected) {
            assert_eq!(wheel.relative_mount_point, mount);
            assert_eq!(wheel.wheel_radius, 0.34);
        }
    }

    #[test]
    fn parsed_model_bounds_scale_mounts_and_transfer_arms() {
        let (min, max) = suv_model_bounds();
        let geometry = ChassisGeometry::from_model_bounds(min, max);
        let car = FourWheelVehicle::new(HandlingConfig {
            chassis: geometry,
            ..Default::default()
        });
        let stock = FourWheelVehicle::new(HandlingConfig::default());

        // The wheel mounts *are* the weight-transfer arms: the lateral arm is
        // half the track and the longitudinal arm half the wheelbase, and the
        // contact patch radius is the wheel radius.
        assert!((car.wheels[1].relative_mount_point.x - geometry.half_track()).abs() < 1.0e-6);
        assert!((car.wheels[0].relative_mount_point.z - geometry.half_wheelbase()).abs() < 1.0e-6);
        assert_eq!(car.wheels[0].wheel_radius, geometry.wheel_radius);

        let lateral_ratio =
            car.wheels[1].relative_mount_point.x / stock.wheels[1].relative_mount_point.x;
        let pitch_ratio =
            car.wheels[0].relative_mount_point.z / stock.wheels[0].relative_mount_point.z;
        assert!((lateral_ratio - geometry.track / 1.70).abs() < 1.0e-5);
        assert!((pitch_ratio - geometry.wheelbase / 2.70).abs() < 1.0e-5);

        // The drawn SUV mesh measures a 2.00 m track, 2.90 m wheelbase and
        // 0.42 m wheels: the bounds estimate lands within 1% of it, i.e. it
        // corrects the historical 1.176x lateral / 1.074x pitch mismatch.
        assert!((lateral_ratio - 2.00 / 1.70).abs() < 0.01, "lateral {lateral_ratio}");
        assert!((pitch_ratio - 2.90 / 2.70).abs() < 0.01, "pitch {pitch_ratio}");
        assert!(
            (geometry.wheel_radius - 0.42).abs() < 0.01,
            "radius {}",
            geometry.wheel_radius
        );
    }

    #[test]
    fn hostile_model_bounds_fall_back_to_default_geometry() {
        let default = ChassisGeometry::default();
        let hostile = [
            // Zero extents.
            (Vec3::ZERO, Vec3::ZERO),
            // Inverted corners: negative extents.
            (Vec3::new(2.0, 2.0, 2.0), Vec3::new(1.0, 1.0, 1.0)),
            // NaN corners.
            (Vec3::splat(f32::NAN), Vec3::splat(f32::NAN)),
            // Infinite extent.
            (Vec3::splat(f32::NEG_INFINITY), Vec3::splat(f32::INFINITY)),
        ];
        for (min, max) in hostile {
            assert_eq!(ChassisGeometry::from_model_bounds(min, max), default);
        }

        // The fallback is per axis: a hostile width keeps the default track
        // while valid length and height still derive.
        let mixed = ChassisGeometry::from_model_bounds(
            Vec3::new(f32::NAN, 0.0, -2.63865),
            Vec3::new(1.0, 1.8022, 2.63865),
        );
        assert_eq!(mixed.track, default.track);
        assert!((mixed.wheelbase - 5.2773 * ESTIMATED_WHEELBASE_FRACTION).abs() < 1.0e-4);
        assert!((mixed.wheel_radius - 1.8022 * ESTIMATED_WHEEL_RADIUS_FRACTION).abs() < 1.0e-4);

        // A finite but absurd extent is clamped, never infinite.
        let huge = ChassisGeometry::from_model_bounds(Vec3::ZERO, Vec3::splat(f32::MAX));
        assert_eq!(huge.track, MAX_TRACK);
        assert_eq!(huge.wheelbase, MAX_WHEELBASE);
        assert_eq!(huge.wheel_radius, MAX_WHEEL_RADIUS);
        assert_eq!(huge.mount_height, default.mount_height);
    }

    #[test]
    fn hostile_chassis_fields_are_sanitized() {
        let defaults = ChassisGeometry::default();
        let hostile = [
            ChassisGeometry {
                track: f32::NAN,
                wheelbase: -1.0,
                wheel_radius: 0.0,
                mount_height: f32::INFINITY,
            },
            ChassisGeometry {
                track: f32::INFINITY,
                wheelbase: f32::NAN,
                wheel_radius: -0.5,
                mount_height: -0.1,
            },
        ];
        for chassis in hostile {
            let car = FourWheelVehicle::new(HandlingConfig {
                chassis,
                ..Default::default()
            });
            assert_eq!(car.handling.chassis, defaults);
            assert_eq!(car.wheels[1].relative_mount_point, Vec3::new(0.85, 0.35, 1.35));
            assert_eq!(car.wheels[0].wheel_radius, defaults.wheel_radius);
        }

        // Finite out-of-range values clamp instead of falling back.
        let car = FourWheelVehicle::new(HandlingConfig {
            chassis: ChassisGeometry {
                track: 1.0e9,
                wheelbase: 1.0e9,
                wheel_radius: 1.0e9,
                mount_height: 1.0e9,
            },
            ..Default::default()
        });
        assert_eq!(car.handling.chassis.track, MAX_TRACK);
        assert_eq!(car.handling.chassis.wheelbase, MAX_WHEELBASE);
        assert_eq!(car.handling.chassis.wheel_radius, MAX_WHEEL_RADIUS);
        assert_eq!(car.handling.chassis.mount_height, MAX_MOUNT_HEIGHT);
    }

    #[test]
    fn wheel_radius_lifts_the_spawn_height_by_its_difference() {
        let small = FourWheelVehicle::new(HandlingConfig::default());
        let large = FourWheelVehicle::new(HandlingConfig {
            chassis: ChassisGeometry {
                wheel_radius: 0.42,
                ..Default::default()
            },
            ..Default::default()
        });
        // Equilibrium origin = rest − compression + radius − mount, so a
        // bigger wheel lifts the chassis by exactly the radius difference.
        assert!((large.position.y - small.position.y - 0.08).abs() < 1.0e-5);
    }

    // ---- standstill --------------------------------------------------------

    #[test]
    fn braking_at_standstill_does_not_creep() {
        let mut car = settled_car(HandlingConfig {
            brake_force: 40_000.0,
            ..Default::default()
        });
        let start = car.position;
        car.set_inputs(0.0, 1.0, true, 0.0);

        let mut max_speed = 0.0f32;
        for _ in 0..600 {
            car.update(1.0 / 60.0, 0.0);
            max_speed = max_speed.max(car.linear_velocity.length());
        }

        let moved = Vec3::new(car.position.x - start.x, 0.0, car.position.z - start.z).length();
        assert!(moved < 0.01, "braking at standstill crept {moved} m");
        assert!(max_speed < 0.05, "braking at standstill reached {max_speed} m/s");
        assert!(!car.abs_active, "ABS must cut out at standstill");
    }

    // ---- wheel spin and top speed -----------------------------------------

    #[test]
    fn wheel_spin_tracks_ground_speed_and_locks_under_braking() {
        let mut car = settled_car(HandlingConfig::default());
        car.linear_velocity = car.forward_vector() * 10.0;
        for _ in 0..60 {
            car.update(1.0 / 60.0, 0.0);
        }

        let speed = car.linear_velocity.dot(&car.forward_vector());
        for w in car.wheels.iter().filter(|w| w.is_grounded) {
            let surface_speed = w.angular_velocity * w.wheel_radius;
            assert!(
                (surface_speed - speed).abs() < 1.5,
                "{:?} wheel surface speed {surface_speed} vs ground {speed}",
                w.corner
            );
        }

        car.set_inputs(0.0, 1.0, false, 0.0);
        car.handling.brake_force = 30_000.0;
        car.abs_enabled = false;
        for _ in 0..30 {
            car.update(1.0 / 60.0, 0.0);
        }
        assert!(
            car.wheels.iter().any(|w| w.slip_ratio < -0.3),
            "hard braking should measure a negative slip on some wheel"
        );
    }

    #[test]
    fn top_speed_is_bounded_and_realistic() {
        fn terminal_speed(handling: HandlingConfig) -> f32 {
            let mut car = settled_car(handling);
            car.set_inputs(1.0, 0.0, false, 0.0);
            for _ in 0..(120 * 60) {
                car.update(1.0 / 60.0, 0.0);
            }
            car.get_speed_kmh()
        }

        let default_speed = terminal_speed(HandlingConfig::default());
        let suv_speed = terminal_speed(HandlingConfig {
            mass: 2100.0,
            drive_force: 8200.0,
            brake_force: 12000.0,
            tire_grip_lateral: 1.15,
            ..Default::default()
        });

        assert!(
            (150.0..320.0).contains(&default_speed),
            "default top speed {default_speed} km/h"
        );
        assert!(
            (150.0..320.0).contains(&suv_speed),
            "SUV top speed {suv_speed} km/h"
        );
    }

    // ---- ABS ---------------------------------------------------------------

    /// Brakes from speed and reports (distance, average slip, max slip after
    /// the controller transient, whether ABS engaged, whether a wheel's brake
    /// scale was modulated).
    fn brake_from_speed(abs_enabled: bool, steer: f32) -> (f32, f32, f32, bool, bool) {
        let handling = HandlingConfig {
            brake_force: 40_000.0,
            ..Default::default()
        };
        let mut car = settled_car(handling);
        car.abs_enabled = abs_enabled;
        speed_up(&mut car, 180);

        let start = car.position;
        car.set_inputs(0.0, 1.0, false, steer);

        let mut slip_sum = 0.0;
        let mut samples = 0u32;
        let mut max_slip_after_transient = 0.0f32;
        let mut saw_abs = false;
        let mut saw_brake_scale = false;

        for step in 0..600 {
            car.update(1.0 / 60.0, 0.0);
            saw_abs |= car.abs_active;
            saw_brake_scale |= car
                .wheels
                .iter()
                .any(|w| w.abs_active && w.brake_scale < 0.99);
            let slip = max_wheel_slip(&car);
            if step >= 30 {
                max_slip_after_transient = max_slip_after_transient.max(slip);
            }
            let speed = car.linear_velocity.dot(&car.forward_vector());
            if speed > 2.0 {
                slip_sum += slip;
                samples += 1;
            }
            if speed <= 0.5 {
                break;
            }
        }

        let distance = (car.position - start).length();
        let average_slip = if samples > 0 {
            slip_sum / samples as f32
        } else {
            0.0
        };
        (distance, average_slip, max_slip_after_transient, saw_abs, saw_brake_scale)
    }

    #[test]
    fn abs_bounds_slip_and_stops_shorter_than_locked_wheels() {
        let (locked_distance, locked_slip, _, _, _) = brake_from_speed(false, 0.0);
        let (abs_distance, abs_slip, abs_max, saw_abs, saw_brake_scale) =
            brake_from_speed(true, 0.0);

        assert!(saw_abs, "ABS never engaged under hard braking");
        assert!(saw_brake_scale, "ABS should modulate the per-wheel brake scale");
        assert!(
            abs_slip < locked_slip * 0.8,
            "ABS should bound slip: abs={abs_slip}, locked={locked_slip}"
        );
        assert!(
            abs_max < OPTIMAL_SLIP * 8.0,
            "ABS slip transient too high: {abs_max}"
        );
        assert!(
            abs_slip < OPTIMAL_SLIP * 3.0,
            "ABS average slip too high: {abs_slip}"
        );
        assert!(
            abs_distance < locked_distance,
            "ABS should stop shorter: abs={abs_distance}, locked={locked_distance}"
        );
    }

    #[test]
    fn abs_keeps_the_car_steerable_while_braking() {
        // Lateral velocity acquired per unit of remaining speed measures how
        // much the car can still redirect itself while braking.
        fn steer_response(abs_enabled: bool) -> f32 {
            let handling = HandlingConfig {
                brake_force: 40_000.0,
                ..Default::default()
            };
            let mut car = settled_car(handling);
            car.abs_enabled = abs_enabled;
            speed_up(&mut car, 180);

            car.set_inputs(0.0, 1.0, false, 1.0);
            for _ in 0..45 {
                car.update(1.0 / 60.0, 0.0);
            }
            let speed = car.linear_velocity.dot(&car.forward_vector()).abs().max(0.1);
            let lateral = car.linear_velocity.dot(&car.right_vector()).abs();
            lateral / speed
        }

        let locked = steer_response(false);
        let abs = steer_response(true);
        assert!(
            abs > locked * 1.1,
            "ABS should preserve steering: abs={abs}, locked={locked}"
        );
    }

    #[test]
    fn abs_engages_with_parser_max_brake() {
        // 30 kN is the highest brake force the handling.dat parser produces.
        let mut car = settled_car(HandlingConfig {
            brake_force: 30_000.0,
            ..Default::default()
        });
        car.linear_velocity = car.forward_vector() * 25.0;
        car.set_inputs(0.0, 1.0, false, 0.0);

        let mut saw_abs = false;
        let mut toggles = 0;
        let mut was_active = false;
        for _ in 0..240 {
            car.update(1.0 / 60.0, 0.0);
            saw_abs |= car.abs_active;
            if car.abs_active != was_active {
                toggles += 1;
                was_active = car.abs_active;
            }
        }

        assert!(saw_abs, "ABS should engage at the parser's maximum brake force");
        assert!(toggles <= 20, "ABS flag chattered {toggles} times");
    }

    #[test]
    fn abs_is_not_needed_for_the_suv_baseline() {
        // The shipped SUV brakes below its tire limit, so ABS correctly stays
        // off; the flag becoming true here would mean a false positive.
        let mut car = settled_car(HandlingConfig {
            mass: 2100.0,
            brake_force: 12_000.0,
            tire_grip_lateral: 1.15,
            ..Default::default()
        });
        car.linear_velocity = car.forward_vector() * 20.0;
        car.set_inputs(0.0, 1.0, false, 0.0);
        for _ in 0..180 {
            car.update(1.0 / 60.0, 0.0);
        }
        assert!(!car.abs_active, "SUV baseline should not trigger ABS");
    }

    // ---- traction control --------------------------------------------------

    #[test]
    fn traction_control_reduces_wheelspin_and_still_accelerates() {
        fn launch(tc_enabled: bool) -> (f32, f32, f32, bool) {
            let handling = HandlingConfig {
                drive_force: 40_000.0,
                ..Default::default()
            };
            let mut car = settled_car(handling);
            car.traction_control_enabled = tc_enabled;
            car.set_inputs(1.0, 0.0, false, 0.0);

            let mut max_spin_speed = 0.0f32;
            let mut saw_tc = false;
            for step in 0..120 {
                car.update(1.0 / 60.0, 0.0);
                saw_tc |= car.traction_control_active;
                let speed = car.linear_velocity.dot(&car.forward_vector());
                let spin_speed = car
                    .wheels
                    .iter()
                    .filter(|w| w.is_driven)
                    .map(|w| (w.angular_velocity * w.wheel_radius - speed).abs())
                    .fold(0.0, f32::max);
                if step >= 15 {
                    max_spin_speed = max_spin_speed.max(spin_speed);
                }
            }
            let final_slip = car
                .wheels
                .iter()
                .filter(|w| w.is_driven)
                .map(|w| w.slip_ratio.max(0.0))
                .fold(0.0, f32::max);
            (car.get_speed_kmh(), max_spin_speed, final_slip, saw_tc)
        }

        let (no_tc_speed, no_tc_spin, _, _) = launch(false);
        let (tc_speed, tc_spin, tc_final_slip, saw_tc) = launch(true);

        assert!(saw_tc, "traction control never engaged during the launch");
        assert!(
            tc_spin < no_tc_spin * 0.8,
            "TC should reduce wheelspin: tc={tc_spin}, no_tc={no_tc_spin}"
        );
        assert!(
            tc_final_slip < OPTIMAL_SLIP * 2.0,
            "TC should settle near the optimal slip: {tc_final_slip}"
        );
        assert!(tc_speed > 5.0, "TC car should still accelerate: {tc_speed} km/h");
        assert!(no_tc_speed > 5.0);
    }

    #[test]
    fn traction_control_engages_at_parser_min_traction() {
        // 0.2 is the lowest traction the handling.dat parser produces.
        let mut car = settled_car(HandlingConfig {
            tire_grip_longitudinal: 0.2,
            ..Default::default()
        });
        car.set_inputs(1.0, 0.0, false, 0.0);
        let mut saw_tc = false;
        for _ in 0..120 {
            car.update(1.0 / 60.0, 0.0);
            saw_tc |= car.traction_control_active;
        }
        assert!(saw_tc, "TC should engage at the parser's minimum traction");
    }

    #[test]
    fn traction_control_stays_idle_within_grip() {
        let mut car = settled_car(HandlingConfig::default());
        speed_up(&mut car, 60);
        assert!(!car.traction_control_active);
        assert!(car.wheels.iter().all(|w| !w.traction_control_active));
    }

    // ---- drivetrain --------------------------------------------------------

    #[test]
    fn drive_demand_sums_to_drive_force_for_every_layout() {
        for drivetrain in [
            DrivetrainType::RearWheelDrive,
            DrivetrainType::FrontWheelDrive,
            DrivetrainType::AllWheelDrive,
        ] {
            let car = FourWheelVehicle::new(HandlingConfig {
                drivetrain,
                drive_bias_front: 0.4,
                ..Default::default()
            });
            let front_fraction = car.handling.drive_bias_front;
            let total: f32 = car
                .wheels
                .iter()
                .enumerate()
                .filter(|(_, w)| w.is_driven)
                .map(|(index, _)| {
                    let fraction = if index < 2 {
                        front_fraction
                    } else {
                        1.0 - front_fraction
                    };
                    car.handling.drive_force * fraction * 0.5
                })
                .sum();
            assert!(
                (total - car.handling.drive_force).abs() < 1.0e-3,
                "{drivetrain:?} delivers {total} N of {} N",
                car.handling.drive_force
            );
        }
    }

    // ---- robustness --------------------------------------------------------

    #[test]
    fn non_finite_inputs_are_sanitized() {
        let mut car = settled_car(HandlingConfig::default());
        car.set_inputs(f32::NAN, f32::NAN, false, f32::NAN);
        assert_eq!(car.throttle, 0.0);
        assert_eq!(car.brake, 0.0);
        assert_eq!(car.steer_input, 0.0);

        // Directly writing NaN into the public fields must also recover.
        car.throttle = f32::NAN;
        car.brake = f32::NAN;
        car.steer_input = f32::NAN;
        for _ in 0..10 {
            car.update(1.0 / 60.0, 0.0);
        }
        assert!(all_finite(&car), "NaN inputs poisoned the state");
    }

    #[test]
    fn invalid_config_is_sanitized_and_gear_index_is_guarded() {
        // Hostile config: a zero mass, more gears than the ratio array can
        // hold, and a drive split outside its documented fraction.
        let hostile = HandlingConfig {
            mass: 0.0,
            gear_count: 10,
            drive_bias_front: 5.0,
            ..Default::default()
        };
        let mut car = FourWheelVehicle::new(hostile.clone());

        // The documented contract, restated without the private clamp
        // constants so a future constant change cannot move this pin: a curb
        // mass is finite and positive, the gear count fits the ratio array
        // ([Reverse, 1st..n]), and the drive split is a fraction.
        assert!(
            car.handling.mass.is_finite() && car.handling.mass > 0.0,
            "mass {} is not a positive finite curb mass",
            car.handling.mass
        );
        assert!(
            (1..car.handling.gear_ratios.len()).contains(&car.handling.gear_count),
            "gear count {} does not fit the {} ratio entries",
            car.handling.gear_count,
            car.handling.gear_ratios.len()
        );
        assert!(
            (0.0..=1.0).contains(&car.handling.drive_bias_front),
            "drive bias {} is not a fraction",
            car.handling.drive_bias_front
        );

        // Sanitising a sanitised config is a no-op: `step` relies on it when
        // it re-sanitises the public handling field every frame. The struct
        // has no `PartialEq`, so every field is compared; scalars by bit.
        let once = sanitize_handling(hostile);
        let twice = sanitize_handling(once.clone());
        let scalars = |h: &HandlingConfig| {
            [
                h.mass,
                h.drag_coefficient,
                h.downforce_mult,
                h.drive_bias_front,
                h.final_drive_ratio,
                h.drive_force,
                h.brake_force,
                h.handbrake_force,
                h.steering_lock,
                h.suspension_stiffness,
                h.suspension_comp_damping,
                h.suspension_rebound_damping,
                h.suspension_travel,
                h.suspension_rest_length,
                h.anti_roll_bar_stiffness,
                h.tire_grip_lateral,
                h.tire_grip_longitudinal,
            ]
            .map(f32::to_bits)
        };
        assert_eq!(
            scalars(&twice),
            scalars(&once),
            "a second pass moved a scalar"
        );
        assert_eq!(
            twice.gear_ratios, once.gear_ratios,
            "a second pass moved a gear ratio"
        );
        assert_eq!(
            twice.gear_count, once.gear_count,
            "a second pass moved the gear count"
        );
        assert_eq!(
            twice.drivetrain, once.drivetrain,
            "a second pass moved the drivetrain"
        );
        assert_eq!(
            twice.chassis, once.chassis,
            "a second pass moved the chassis"
        );

        // A gear index past the ratio array is the hostile path the guard
        // exists for: indexing before clamping would panic.
        car.handling.gear_count = 10;
        car.current_gear = 10;
        car.set_inputs(1.0, 0.0, false, 0.0);
        for _ in 0..600 {
            car.update(1.0 / 60.0, 0.0);
        }
        assert!(all_finite(&car), "invalid config produced non-finite state");
        assert!(
            (-1..car.handling.gear_ratios.len() as i32).contains(&car.current_gear),
            "gear index {} outside the ratio array",
            car.current_gear
        );
    }

    #[test]
    fn non_finite_dt_is_ignored() {
        let mut car = settled_car(HandlingConfig::default());
        let before = car.position;
        car.update(f32::NAN, 0.0);
        car.update(0.0, 0.0);
        car.update(-1.0, 0.0);
        assert_eq!(car.position, before);
    }

    // ---- time accounting ---------------------------------------------------

    #[test]
    fn dt_substeps_preserve_real_time() {
        fn run(steps: usize, dt: f32) -> (Vec3, f32) {
            let mut car = settled_car(HandlingConfig::default());
            car.set_inputs(1.0, 0.0, false, 0.2);
            for _ in 0..steps {
                car.update(dt, 0.0);
            }
            (car.position, car.get_speed_kmh())
        }

        let (frame_position, frame_speed) = run(6, 1.0 / 60.0);
        let (batch_position, batch_speed) = run(1, 6.0 / 60.0);
        assert!(
            (frame_position - batch_position).length() < 1.0e-3,
            "one 0.1 s frame must match six 1/60 s frames"
        );
        assert!((frame_speed - batch_speed).abs() < 1.0e-2);

        // Tiny frames must not be upcast to a faster clock: 6000 steps of
        // 1e-5 s and 600 steps of 1e-4 s both simulate 60 ms.
        let (tiny_position, _) = run(6000, 1.0e-5);
        let (medium_position, _) = run(600, 1.0e-4);
        let tiny_forward = tiny_position.z;
        let medium_forward = medium_position.z;
        assert!(
            (tiny_forward - medium_forward).abs() < medium_forward.abs() * 0.1 + 1.0e-4,
            "tiny dt ran at the wrong rate: {tiny_forward} vs {medium_forward} m"
        );
    }

    #[test]
    fn huge_dt_is_finite_and_keeps_time() {
        let mut car = settled_car(HandlingConfig::default());
        car.set_inputs(1.0, 0.0, false, 0.5);

        let mut one_second = settled_car(HandlingConfig::default());
        one_second.set_inputs(1.0, 0.0, false, 0.5);

        car.update(1.0, 0.0);
        for _ in 0..60 {
            one_second.update(1.0 / 60.0, 0.0);
        }

        assert!(all_finite(&car));
        let diff = (car.position - one_second.position).length();
        assert!(diff < 0.5, "1 s frame vs 60 frames diverged by {diff} m");
    }

    // ---- QA2-V01: wheel integrator stability --------------------------------

    #[test]
    fn wheel_perturbation_decays_below_the_old_critical_speed() {
        // 2.5 m/s is deep in the region where explicit Euler used to diverge
        // (v_crit ~4 m/s for the default car): the surface error against the
        // *current* ground speed must decay, not oscillate forever.
        let mut car = settled_car(HandlingConfig::default());
        car.linear_velocity = car.forward_vector() * 2.5;
        let radius = car.wheels[0].wheel_radius;
        for w in &mut car.wheels {
            // +1 m/s of wheel surface speed on top of pure rolling.
            w.angular_velocity = (2.5 + 1.0) / radius;
        }

        let surface_error = |car: &FourWheelVehicle| {
            let speed = car.linear_velocity.dot(&car.forward_vector());
            car.wheels
                .iter()
                .map(|w| (w.angular_velocity * w.wheel_radius - speed).abs())
                .fold(0.0, f32::max)
        };

        let mut previous = surface_error(&car);
        assert!(previous > 0.9, "the perturbation must start large: {previous}");
        for window in 0..4 {
            // Peak error inside each 0.1 s window.
            let mut peak = 0.0f32;
            for _ in 0..6 {
                car.update(1.0 / 60.0, 0.0);
                peak = peak.max(surface_error(&car));
            }
            // The old 2-cycle sat at 0.3-1.4 m/s forever; once the error is
            // negligible a tiny contact ripple is allowed to remain.
            assert!(
                peak < previous || peak < 0.01,
                "wheel error must decay every window: {peak} in window {window}, was {previous}"
            );
            previous = peak;
        }
        assert!(previous < 0.05, "wheel error did not decay: {previous}");
    }

    #[test]
    fn launch_slip_does_not_flip_sign_every_step() {
        let mut car = settled_car(HandlingConfig {
            drive_force: 20_000.0,
            ..Default::default()
        });
        car.set_inputs(1.0, 0.0, false, 0.0);

        let mut flips = 0;
        let mut last_sign = 0.0f32;
        for _ in 0..60 {
            car.update(1.0 / 60.0, 0.0);
            let sign = car
                .wheels
                .iter()
                .map(|w| w.slip_ratio)
                .fold(0.0f32, |acc, slip| if slip.abs() > acc.abs() { slip } else { acc })
                .signum();
            if last_sign != 0.0 && sign != 0.0 && sign != last_sign {
                flips += 1;
            }
            if sign != 0.0 {
                last_sign = sign;
            }
        }
        assert!(flips <= 2, "dominant slip flipped sign {flips} times in one launch");
    }

    #[test]
    fn locked_wheel_never_spins_backwards() {
        let mut car = settled_car(HandlingConfig {
            brake_force: 40_000.0,
            ..Default::default()
        });
        car.abs_enabled = false;
        car.linear_velocity = car.forward_vector() * 10.0;
        car.set_inputs(0.0, 1.0, false, 0.0);
        for _ in 0..120 {
            car.update(1.0 / 60.0, 0.0);
            for w in &car.wheels {
                assert!(
                    w.angular_velocity >= -1.0e-3,
                    "{:?} spun backwards at {} rad/s while driving forwards",
                    w.corner,
                    w.angular_velocity
                );
            }
        }
    }

    #[test]
    fn launch_is_partition_independent() {
        fn launch(steps: usize, dt: f32) -> (f32, f32) {
            let mut car = settled_car(HandlingConfig::default());
            car.set_inputs(1.0, 0.0, false, 0.0);
            for _ in 0..steps {
                car.update(dt, 0.0);
            }
            (car.position.z, car.linear_velocity.dot(&car.forward_vector()))
        }
        let (z_frame, v_frame) = launch(30, 1.0 / 60.0);
        let (z_fine, v_fine) = launch(300, 1.0 / 600.0);
        assert!(
            (z_frame - z_fine).abs() < z_fine.abs().max(0.05) * 0.2,
            "0.5 s launch partition spread: {z_frame} vs {z_fine} m"
        );
        assert!(
            (v_frame - v_fine).abs() < v_fine.abs().max(0.1) * 0.2,
            "0.5 s launch speed spread: {v_frame} vs {v_fine} m/s"
        );
    }

    // ---- QA2-V02: brake-to-stop ---------------------------------------------

    fn brake_hold(handling: HandlingConfig, start_speed: f32, handbrake: bool) -> FourWheelVehicle {
        let mut car = settled_car(handling);
        car.linear_velocity = car.forward_vector() * start_speed;
        if handbrake {
            car.set_inputs(0.0, 0.0, true, 0.0);
        } else {
            car.set_inputs(0.0, 1.0, false, 0.0);
        }
        for _ in 0..(20 * 60) {
            car.update(1.0 / 60.0, 0.0);
        }
        car
    }

    fn suv_config() -> HandlingConfig {
        HandlingConfig {
            mass: 2100.0,
            drive_force: 8200.0,
            brake_force: 12000.0,
            tire_grip_lateral: 1.15,
            ..Default::default()
        }
    }

    #[test]
    fn brake_to_stop_pins_the_car_instead_of_creeping() {
        for (name, handling) in [("default", HandlingConfig::default()), ("suv", suv_config())] {
            for start_speed in [10.0, 25.0, -10.0] {
                let car = brake_hold(handling.clone(), start_speed, false);
                let speed = car.linear_velocity.dot(&car.forward_vector()).abs();
                assert!(
                    speed < 0.02,
                    "{name} from {start_speed} m/s still creeping at {speed} m/s after 20 s"
                );
            }
        }
    }

    #[test]
    fn handbrake_only_stop_settles_without_jitter() {
        let mut car = settled_car(HandlingConfig::default());
        car.linear_velocity = car.forward_vector() * 10.0;
        car.set_inputs(0.0, 0.0, true, 0.0);
        for _ in 0..(20 * 60) {
            car.update(1.0 / 60.0, 0.0);
        }
        let speed = car.linear_velocity.dot(&car.forward_vector()).abs();
        assert!(speed < 0.02, "handbrake-only stop jitters at {speed} m/s");
    }

    // ---- QA2-V03: static load on sanitiser-legal configs --------------------

    #[test]
    fn static_load_holds_at_the_sanitiser_corners() {
        // 100 kg is the sanitiser floor, 20000 kg its ceiling.
        for mass in [100.0, 20_000.0] {
            let mut car = FourWheelVehicle::new(HandlingConfig {
                mass,
                ..Default::default()
            });
            for _ in 0..(60 * 60) {
                car.update(1.0 / 60.0, 0.0);
            }
            // Average one second so residual ripple does not mask the mean.
            let mut total = 0.0;
            for _ in 0..60 {
                car.update(1.0 / 60.0, 0.0);
                total += car.total_normal_load();
            }
            let total = total / 60.0;
            let weight = car.handling.mass * 9.81;
            assert!(
                (total - weight).abs() < weight * 0.05,
                "mass {mass}: wheels carry {total} N of {weight} N"
            );
            assert!(
                car.position.y < 3.0,
                "mass {mass} is still bouncing at y={}",
                car.position.y
            );
            assert!(
                car.position.y > GROUND_CLAMP_HEIGHT + 0.01,
                "mass {mass} rests on the ground clamp"
            );
        }
    }

    #[test]
    fn short_rest_length_is_cross_validated_with_travel() {
        for (travel, rest) in [(0.5, 0.1), (0.22, 0.1)] {
            let mut car = FourWheelVehicle::new(HandlingConfig {
                suspension_travel: travel,
                suspension_rest_length: rest,
                ..Default::default()
            });
            assert!(
                car.handling.suspension_rest_length
                    >= travel * 0.8 + car.handling.chassis.min_suspension_origin(),
                "rest length {} was not raised for travel {travel}",
                car.handling.suspension_rest_length
            );
            for _ in 0..(30 * 60) {
                car.update(1.0 / 60.0, 0.0);
            }
            let total = car.total_normal_load();
            let weight = car.handling.mass * 9.81;
            assert!(
                (total - weight).abs() < weight * 0.05,
                "travel {travel}/rest {rest}: wheels carry {total} N of {weight} N"
            );
            assert!(
                car.position.y > GROUND_CLAMP_HEIGHT,
                "travel {travel}/rest {rest} rests on the clamp at y={}",
                car.position.y
            );
        }
    }

    // ---- QA2-V04: reverse drive ---------------------------------------------

    #[test]
    fn brake_at_standstill_then_throttle_drives_in_reverse() {
        let mut car = settled_car(HandlingConfig::default());
        car.set_inputs(0.0, 1.0, false, 0.0);
        let start = car.position;
        for _ in 0..30 {
            car.update(1.0 / 60.0, 0.0);
        }
        assert!(
            (car.position - start).length() < 0.01,
            "brake alone at rest must pin the car"
        );
        assert!(!car.is_reversing, "brake alone is a stop, not yet a reverse selection");

        car.set_inputs(1.0, 1.0, false, 0.0);
        for _ in 0..90 {
            car.update(1.0 / 60.0, 0.0);
        }
        assert!(car.is_reversing, "brake+throttle at rest should select reverse");
        let forward_speed = car.linear_velocity.dot(&car.forward_vector());
        assert!(
            forward_speed < -0.5,
            "brake+throttle should back the car up, forward speed {forward_speed}"
        );
        assert_eq!(car.current_gear, -1);

        // Releasing the pedals clears reverse; a forward throttle then drives
        // forwards again instead of being latched backwards.
        car.set_inputs(0.0, 0.0, false, 0.0);
        car.update(1.0 / 60.0, 0.0);
        assert!(!car.is_reversing);
    }

    // ---- QA2-V05: post-construction sanitisation ---------------------------

    #[test]
    fn post_construction_field_mutation_is_sanitized() {
        for mutation in 0..4 {
            let mut car = settled_car(HandlingConfig::default());
            match mutation {
                0 => car.handling.mass = f32::NAN,
                1 => car.handling.tire_grip_longitudinal = f32::NAN,
                2 => car.handling.drag_coefficient = f32::NAN,
                _ => {
                    car.handling.drive_force = f32::NAN;
                    car.handling.brake_force = f32::INFINITY;
                }
            }
            car.set_inputs(1.0, 0.0, false, 0.3);
            for _ in 0..120 {
                car.update(1.0 / 60.0, 0.0);
            }
            assert!(all_finite(&car), "mutation {mutation} poisoned the state");
            assert!(
                car.linear_velocity.length() > 0.1,
                "mutation {mutation} froze the car"
            );
        }
    }

    // ---- QA2-V06: ABS must not modulate the handbrake -----------------------

    #[test]
    fn abs_does_not_modulate_the_handbrake() {
        fn handbrake_stop(abs_enabled: bool) -> (f32, f32) {
            let mut car = settled_car(HandlingConfig::default());
            car.abs_enabled = abs_enabled;
            car.linear_velocity = car.forward_vector() * 15.0;
            let start = car.position;
            let mut max_rear_slip = 0.0f32;
            car.set_inputs(0.0, 0.0, true, 0.0);
            for _ in 0..180 {
                car.update(1.0 / 60.0, 0.0);
                for w in &car.wheels[2..] {
                    max_rear_slip = max_rear_slip.max(w.slip_ratio.abs());
                }
            }
            ((car.position - start).length(), max_rear_slip)
        }
        let (abs_distance, abs_rear_slip) = handbrake_stop(true);
        let (locked_distance, locked_rear_slip) = handbrake_stop(false);
        assert!(
            (abs_distance - locked_distance).abs() < locked_distance * 0.1,
            "ABS changed the handbrake stop distance: {abs_distance} vs {locked_distance}"
        );
        assert!(
            (abs_rear_slip - locked_rear_slip).abs() < locked_rear_slip * 0.2,
            "ABS changed the handbrake rear slip: {abs_rear_slip} vs {locked_rear_slip}"
        );
    }

    #[test]
    fn abs_leaves_the_handbrake_locked_when_the_service_brake_is_modulating() {
        // Braking and yanking the handbrake at once is the drift entry the
        // handbrake exists for, and the prologue's destroyed-car path holds
        // both pedals forever (prologue/src/vehicles.rs:478). ABS may release
        // hydraulic pressure, but the handbrake is a mechanical rear lock: with
        // it held the rear wheels cannot roll while the car is still moving.
        fn peak_rear_spin_while_moving(abs_enabled: bool) -> f32 {
            let mut car = settled_car(HandlingConfig {
                // Strong enough that the service brake alone exceeds the tire's
                // peak torque, i.e. the regime where ABS actually regulates.
                brake_force: 40_000.0,
                ..Default::default()
            });
            car.abs_enabled = abs_enabled;
            car.linear_velocity = car.forward_vector() * 15.0;
            car.set_inputs(0.0, 1.0, true, 0.0);
            let mut peak = 0.0f32;
            for _ in 0..45 {
                car.update(1.0 / 60.0, 0.0);
                if car.linear_velocity.length() > 3.0 {
                    for w in &car.wheels[2..] {
                        peak = peak.max(w.angular_velocity.abs());
                    }
                }
            }
            peak
        }

        // Control: with ABS off the mechanical lock behaves as specified.
        let locked = peak_rear_spin_while_moving(false);
        assert!(
            locked < 0.5,
            "the handbrake alone should hold the rear wheels still: {locked} rad/s"
        );
        let regulated = peak_rear_spin_while_moving(true);
        assert!(
            regulated < 0.5,
            "ABS spun the handbrake-locked rear wheels back up to {regulated} rad/s"
        );
    }

    // ---- QA2-V07: zero drag is still bounded --------------------------------

    #[test]
    fn zero_drag_top_speed_is_still_bounded() {
        let mut car = settled_car(HandlingConfig {
            drag_coefficient: 0.0,
            ..Default::default()
        });
        car.set_inputs(1.0, 0.0, false, 0.0);
        for _ in 0..(120 * 60) {
            car.update(1.0 / 60.0, 0.0);
        }
        let speed = car.linear_velocity.length();
        assert!(
            speed <= MAX_LINEAR_SPEED + 1.0e-3,
            "zero drag let the car reach {speed} m/s"
        );
        assert!(car.get_speed_kmh() < 365.0);
    }

    // ---- QA2-V08: TC flag latch and uniform NaN fallbacks -------------------

    #[test]
    fn traction_control_flag_drops_when_disabled() {
        let mut car = settled_car(HandlingConfig {
            drive_force: 40_000.0,
            ..Default::default()
        });
        car.set_inputs(1.0, 0.0, false, 0.0);
        let mut saw_tc = false;
        for _ in 0..30 {
            car.update(1.0 / 60.0, 0.0);
            saw_tc |= car.traction_control_active;
        }
        assert!(saw_tc, "TC should engage on a hard launch");
        car.traction_control_enabled = false;
        car.update(1.0 / 60.0, 0.0);
        assert!(
            !car.traction_control_active,
            "TC flag must drop in the step where it is disabled"
        );
        assert!(car.wheels.iter().all(|w| !w.traction_control_active));
    }

    #[test]
    fn non_finite_fallback_is_uniform_across_handling_fields() {
        let car = FourWheelVehicle::new(HandlingConfig {
            drive_force: f32::NAN,
            brake_force: f32::NAN,
            handbrake_force: f32::NAN,
            suspension_comp_damping: f32::NAN,
            suspension_rebound_damping: f32::NAN,
            anti_roll_bar_stiffness: f32::NAN,
            ..Default::default()
        });
        let defaults = HandlingConfig::default();
        assert_eq!(car.handling.drive_force, defaults.drive_force);
        assert_eq!(car.handling.brake_force, defaults.brake_force);
        assert_eq!(car.handling.handbrake_force, defaults.handbrake_force);
        assert_eq!(car.handling.suspension_comp_damping, defaults.suspension_comp_damping);
        assert_eq!(
            car.handling.suspension_rebound_damping,
            defaults.suspension_rebound_damping
        );
        assert_eq!(
            car.handling.anti_roll_bar_stiffness,
            defaults.anti_roll_bar_stiffness
        );
    }

    #[test]
    fn stiffness_boost_never_exceeds_its_cap() {
        let car = FourWheelVehicle::new(HandlingConfig {
            mass: 20_000.0,
            suspension_travel: 0.05,
            suspension_stiffness: 1.0e6,
            ..Default::default()
        });
        assert!(
            car.handling.suspension_stiffness <= MAX_SUSPENSION_STIFFNESS,
            "boosted stiffness {} exceeds the cap",
            car.handling.suspension_stiffness
        );
    }

    // ---- QA2-V09: gear ratios affect force ---------------------------------

    #[test]
    fn gear_ratios_change_drive_force() {
        fn car_in_gear(second_ratio: f32) -> FourWheelVehicle {
            let mut car = settled_car(HandlingConfig {
                gear_ratios: [-3.2, 3.8, second_ratio, 1.7, 1.3, 1.0, 0.8],
                ..Default::default()
            });
            car.current_gear = 2;
            car
        }
        // Same vehicle speed, same gear index: only the ratio differs.
        let short = car_in_gear(2.4).gear_torque_factor();
        let tall = car_in_gear(1.2).gear_torque_factor();
        assert!(
            short > tall * 1.5,
            "a shorter gear must deliver more torque: short={short}, tall={tall}"
        );

        // A degenerate zero ratio still leaves the car driveable.
        assert!(car_in_gear(0.0).gear_torque_factor() >= MIN_GEAR_TORQUE);

        // Reverse uses the reverse ratio, not first gear's.
        let mut car = settled_car(HandlingConfig {
            gear_ratios: [-3.2, 3.8, 2.4, 1.7, 1.3, 1.0, 0.8],
            ..Default::default()
        });
        car.is_reversing = true;
        let reverse = car.gear_torque_factor();
        car.is_reversing = false;
        car.current_gear = 1;
        let first = car.gear_torque_factor();
        assert!((reverse - 3.2 / 3.8).abs() < 1.0e-5, "reverse={reverse}");
        assert!((first - 1.0).abs() < 1.0e-5, "first={first}");

        // ...and the force really reaches the car: cruising at 20 km/h in
        // second gear (RPM stays in the shift deadband), a short ratio pulls
        // harder than a tall one.
        fn speed_gain(second_ratio: f32) -> f32 {
            let mut car = settled_car(HandlingConfig {
                gear_ratios: [-3.2, 3.8, second_ratio, 1.7, 1.3, 1.0, 0.8],
                ..Default::default()
            });
            car.linear_velocity = car.forward_vector() * (20.0 / 3.6);
            car.current_gear = 2;
            car.set_inputs(1.0, 0.0, false, 0.0);
            let start = car.linear_velocity.dot(&car.forward_vector());
            for _ in 0..60 {
                car.update(1.0 / 60.0, 0.0);
            }
            assert_eq!(car.current_gear, 2, "the test must stay in second gear");
            car.linear_velocity.dot(&car.forward_vector()) - start
        }
        assert!(
            speed_gain(2.4) > speed_gain(1.2) * 1.3,
            "gear ratio did not change the delivered force"
        );
    }

    // ---- QA2-V10: low-speed slip reporting ---------------------------------

    #[test]
    fn slip_reports_low_speed_validity_and_keeps_burnout_visible() {
        // Locked wheel at a crawl: the floored ratio stays finite and the
        // low-speed flag tells consumers not to trust its magnitude.
        let mut car = settled_car(HandlingConfig::default());
        car.linear_velocity = car.forward_vector() * 0.5;
        car.set_inputs(0.0, 1.0, false, 0.0);
        car.update(1.0 / 60.0, 0.0);
        let wheel = &car.wheels[0];
        assert!(wheel.slip_low_speed, "0.5 m/s is below the slip floor");
        assert!(wheel.slip_ratio.is_finite());
        assert!(wheel.slip_ratio <= 0.0, "locked forward wheel must not report positive slip");

        // A sustained burnout is clamped for consumers, but skid intensity
        // (which uses the unclamped slip) still saturates.
        let mut car = settled_car(HandlingConfig {
            drive_force: 40_000.0,
            ..Default::default()
        });
        car.traction_control_enabled = false;
        car.set_inputs(1.0, 0.0, false, 0.0);
        for _ in 0..60 {
            car.update(1.0 / 60.0, 0.0);
        }
        let max_slip = car.wheels.iter().map(|w| w.slip_ratio).fold(0.0, f32::max);
        assert_eq!(max_slip, MAX_REPORTED_SLIP, "burnout should pin the report cap");
        assert!(car.wheels.iter().any(|w| w.skid_intensity > 0.9));
    }

    // ---- QA-V12: combined slip is a friction ellipse ------------------------

    #[test]
    fn combined_slip_trades_longitudinal_force_for_lateral_force() {
        // Proxy pin: per-wheel tire force is not exposed, so the ellipse is read
        // off the chassis. Both runs start from the same settled pose and the
        // same wheel spin, held exactly at the grip peak (slip -OPTIMAL_SLIP),
        // and take a single 1e-4 s step, so neither the spin, the loads nor the
        // slip can drift between the two runs. The second carries a large
        // lateral contact-patch velocity, which is the only way this model can
        // push the ellipse past 1 -- the lateral term is viscous
        // (`v_lat * N * grip * 0.08`, saturated at `1.2 * N * grip`), so a
        // sustained lock-up (|slip| ~ 1, where `lateral_grip_scale` is 0.3)
        // keeps the combined demand below 1 and QA-V12 rates the finding Low for
        // exactly that reason.
        //
        // If the ellipse combines the axes, the longitudinal share of the tire
        // force is divided by the ellipse magnitude, so the forward loss must
        // drop sharply. Capping each axis independently would leave it unchanged.
        //
        // What this would miss: an ellipse applied only to the reported/HUD
        // force. A refactor that dropped `combination_scale` from the applied
        // force vector fails this pin (verified by reverting it to 1.0).
        fn one_step(lateral: f32) -> (f32, f32) {
            let mut car = settled_car(HandlingConfig {
                // No brake: the tire force is the only longitudinal actor, so the
                // step measures grip rather than brake demand.
                brake_force: 0.0,
                ..Default::default()
            });
            let forward = car.forward_vector();
            let right = car.right_vector();
            car.linear_velocity = forward * 12.0 + right * lateral;
            let radius = car.wheels[0].wheel_radius;
            for w in &mut car.wheels {
                w.angular_velocity = (12.0 - OPTIMAL_SLIP * 12.0) / radius;
            }
            let forward_before = car.linear_velocity.dot(&forward);
            let lateral_before = car.linear_velocity.dot(&right);
            car.update(1.0e-4, 0.0);
            (
                forward_before - car.linear_velocity.dot(&forward),
                (lateral_before - car.linear_velocity.dot(&right)).abs(),
            )
        }

        let (straight_loss, straight_lateral) = one_step(0.0);
        let (sliding_loss, sliding_lateral) = one_step(30.0);

        assert!(
            straight_loss > 1.0e-4,
            "the straight run must feel longitudinal grip: {straight_loss} m/s"
        );
        assert!(
            straight_lateral < 1.0e-6,
            "the straight run must have no lateral force: {straight_lateral} m/s"
        );
        // Guard against a vacuous sliding run: the lateral velocity must be
        // acted on by the tires, not merely carried.
        assert!(
            sliding_lateral > 1.0e-4,
            "the sliding run generated no lateral force: {sliding_lateral} m/s"
        );
        assert!(
            sliding_loss < straight_loss * 0.85,
            "combined slip did not trade longitudinal force for lateral force: \
             {sliding_loss} m/s lost while sliding vs {straight_loss} m/s straight"
        );
    }

    #[test]
    fn a_wheel_past_the_friction_limit_is_clamped_along_the_ellipse() {
        // One 1e-4 s step from the same settled pose and grip-peak wheel spin
        // as the proxy pin: with a large lateral contact velocity the viscous
        // lateral term saturates, pushing the raw combined demand past 1.
        fn after_one_step(lateral: f32) -> FourWheelVehicle {
            let mut car = settled_car(HandlingConfig {
                brake_force: 0.0,
                ..Default::default()
            });
            let forward = car.forward_vector();
            let right = car.right_vector();
            car.linear_velocity = forward * 12.0 + right * lateral;
            let radius = car.wheels[0].wheel_radius;
            for w in &mut car.wheels {
                w.angular_velocity = (12.0 - OPTIMAL_SLIP * 12.0) / radius;
            }
            car.update(1.0e-4, 0.0);
            car
        }

        // Utilisation of a wheel-local force pair against the same per-axis
        // peaks the friction ellipse uses.
        fn utilisation(car: &FourWheelVehicle, w: &WheelState, force: Vec2) -> f32 {
            let peak_longitudinal =
                (w.normal_load * car.handling.tire_grip_longitudinal).max(1.0);
            let peak_lateral = (w.normal_load * car.handling.tire_grip_lateral).max(1.0);
            ((force.x / peak_longitudinal).powi(2) + (force.y / peak_lateral).powi(2)).sqrt()
        }

        // Straight running stays inside the ellipse: nothing is clamped and
        // the applied force is the raw one (up to the projection round-off).
        let straight = after_one_step(0.0);
        for w in &straight.wheels {
            assert!(w.is_grounded);
            let raw = utilisation(&straight, w, w.tire_force.raw);
            assert!(raw <= 1.0 + 1.0e-4, "straight wheel past the limit: {raw}");
            assert!((w.tire_force.applied.x - w.tire_force.raw.x).abs() < 1.0e-2);
            assert!((w.tire_force.applied.y - w.tire_force.raw.y).abs() < 1.0e-2);
        }

        let sliding = after_one_step(30.0);
        let mut clamped = 0;
        for w in &sliding.wheels {
            assert!(w.is_grounded);
            let raw = utilisation(&sliding, w, w.tire_force.raw);
            let applied = utilisation(&sliding, w, w.tire_force.applied);
            assert!(
                applied <= 1.0 + 1.0e-4,
                "{:?}: applied force is outside the ellipse: {applied}",
                w.corner
            );
            if raw > 1.0 {
                clamped += 1;
                // Both components shrink by the same factor, so the applied
                // pair sits exactly on the ellipse along the raw direction. A
                // per-axis cap would leave the other axis below its limit and
                // the applied sum inside the ellipse.
                assert!(
                    (applied - 1.0).abs() < 1.0e-3,
                    "{:?}: clamped force must lie on the ellipse: {applied}",
                    w.corner
                );
                let scale = 1.0 / raw;
                assert!(
                    (w.tire_force.applied.x - w.tire_force.raw.x * scale).abs()
                        < 1.0e-2 + w.tire_force.raw.x.abs() * 1.0e-3
                );
                assert!(
                    (w.tire_force.applied.y - w.tire_force.raw.y * scale).abs()
                        < 1.0e-2 + w.tire_force.raw.y.abs() * 1.0e-3
                );
            }
        }
        assert_eq!(
            clamped,
            sliding.wheels.len(),
            "every grounded wheel should be clamped in the sliding run"
        );
    }

    // ---- handling-model: deterministic solver model check -------------------
    //
    // The solver has item pins for each subsystem but no whole-model check
    // over hostile random input. This corpus drives `FourWheelVehicle` with a
    // fixed-seed xorshift stream (hostile throttle / brake / handbrake / steer,
    // hostile dt, hostile handling loadings and hostile ground heights) and
    // asserts an independent reference of the documented expectations after
    // every step: inputs are sanitised, every state field stays finite, the
    // speed cap holds, grounded wheels touch the plane with a non-negative,
    // bounded suspension load, the applied tire force never leaves the
    // friction ellipse (and lies on it when the raw demand is clamped), ABS
    // only acts on the hydraulic service brake, traction control only cuts
    // torque on driven wheels, and the same seed replays bit-for-bit.

    /// Fixed seed of the solver model corpus.
    const MODEL_SEED: u32 = 0x5EED_5011;
    /// Hostile frames in the corpus.
    const MODEL_STEPS: usize = 8000;
    /// The solver's documented hard speed bound in m/s (360 km/h).
    const DOCUMENTED_SPEED_CAP: f32 = 100.0;
    /// The solver's fixed simulation tick in seconds: `update` splits long
    /// frames into fixed-size substeps, and a frame no longer than one 60 Hz
    /// tick is simulated in a single substep.
    const DOCUMENTED_SUBSTEP: f32 = 1.0 / 60.0;
    /// The wheel-spin sanity bound the solver publishes to consumers, rad/s.
    /// Restated instead of importing the private implementation constant so a
    /// change to that bound fails this reference rather than moving with it.
    const DOCUMENTED_WHEEL_SPIN_CAP: f32 = 500.0;
    /// The bound the solver publishes for the reported slip ratio. Restated
    /// for the same reason as the wheel-spin cap.
    const DOCUMENTED_SLIP_REPORT_CAP: f32 = 3.0;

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

    /// One frame of the hostile corpus.
    #[derive(Clone, Copy)]
    struct Frame {
        throttle: f32,
        brake: f32,
        steer: f32,
        handbrake: bool,
        dt: f32,
        ground: f32,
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

    /// Every observable bit of one vehicle, in a fixed order.
    ///
    /// `include_inputs` adds the caller-set pedal and handbrake fields, which
    /// a no-op frame deliberately leaves untouched.
    fn state_bits(car: &FourWheelVehicle, include_inputs: bool) -> Vec<u32> {
        let mut floats = vec![
            car.position.x,
            car.position.y,
            car.position.z,
            car.rotation.x,
            car.rotation.y,
            car.rotation.z,
            car.rotation.w,
            car.linear_velocity.x,
            car.linear_velocity.y,
            car.linear_velocity.z,
            car.angular_velocity.x,
            car.angular_velocity.y,
            car.angular_velocity.z,
            car.engine_rpm,
        ];
        if include_inputs {
            floats.extend_from_slice(&[car.throttle, car.brake, car.steer_input]);
        }
        let handling = &car.handling;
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
        for wheel in &car.wheels {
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
        bits.push(car.current_gear as u32);
        if include_inputs {
            bits.push(u32::from(car.handbrake));
        }
        bits.push(u32::from(car.is_reversing));
        bits.push(u32::from(car.is_engine_running));
        bits.push(u32::from(car.abs_active));
        bits.push(u32::from(car.abs_enabled));
        bits.push(u32::from(car.traction_control_active));
        bits.push(u32::from(car.traction_control_enabled));
        bits.push(handling.gear_count as u32);
        bits.push(match handling.drivetrain {
            DrivetrainType::RearWheelDrive => 0,
            DrivetrainType::FrontWheelDrive => 1,
            DrivetrainType::AllWheelDrive => 2,
        });
        for wheel in &car.wheels {
            bits.push(wheel.corner as u32);
            bits.push(u32::from(wheel.is_grounded));
            bits.push(u32::from(wheel.abs_active));
            bits.push(u32::from(wheel.traction_control_active));
            bits.push(u32::from(wheel.slip_low_speed));
            bits.push(u32::from(wheel.is_steering));
            bits.push(u32::from(wheel.is_driven));
        }
        bits
    }

    /// The documented finiteness policy: hostile inputs are sanitised before
    /// they reach the simulation, and every observable state field is finite
    /// after a real step. A NaN or infinity here is a real divergence.
    fn assert_state_finite(car: &FourWheelVehicle, step: usize) {
        let fields = [
            ("position.x", car.position.x),
            ("position.y", car.position.y),
            ("position.z", car.position.z),
            ("rotation.x", car.rotation.x),
            ("rotation.y", car.rotation.y),
            ("rotation.z", car.rotation.z),
            ("rotation.w", car.rotation.w),
            ("velocity.x", car.linear_velocity.x),
            ("velocity.y", car.linear_velocity.y),
            ("velocity.z", car.linear_velocity.z),
            ("angular.x", car.angular_velocity.x),
            ("angular.y", car.angular_velocity.y),
            ("angular.z", car.angular_velocity.z),
            ("engine_rpm", car.engine_rpm),
        ];
        for (name, value) in fields {
            assert!(value.is_finite(), "step {step}: {name} is {value}");
        }
        for (index, wheel) in car.wheels.iter().enumerate() {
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

    /// The documented sanitiser contract, restated independently of the
    /// implementation's clamp constants: after a step every public handling
    /// field is finite and physically meaningful. The exact legal ranges are
    /// an implementation choice, so the reference does not mirror them (that
    /// would move with any clamp change): it asserts the domain the public docs
    /// promise - a positive mass, length, stiffness and grip; non-negative
    /// forces, damping and coefficients; a front drive split that is a
    /// fraction; and a gear count the ratio array can hold.
    fn assert_handling_sanitized(handling: &HandlingConfig, step: usize) {
        let positive = [
            ("mass", handling.mass),
            ("final_drive_ratio", handling.final_drive_ratio),
            ("steering_lock", handling.steering_lock),
            ("suspension_stiffness", handling.suspension_stiffness),
            ("suspension_travel", handling.suspension_travel),
            ("suspension_rest_length", handling.suspension_rest_length),
            ("tire_grip_lateral", handling.tire_grip_lateral),
            ("tire_grip_longitudinal", handling.tire_grip_longitudinal),
            ("chassis.track", handling.chassis.track),
            ("chassis.wheelbase", handling.chassis.wheelbase),
            ("chassis.wheel_radius", handling.chassis.wheel_radius),
            ("chassis.mount_height", handling.chassis.mount_height),
        ];
        for (name, value) in positive {
            assert!(
                value.is_finite() && value > 0.0,
                "step {step}: handling.{name} is {value}, expected a positive finite value"
            );
        }
        let non_negative = [
            ("drag_coefficient", handling.drag_coefficient),
            ("downforce_mult", handling.downforce_mult),
            ("drive_force", handling.drive_force),
            ("brake_force", handling.brake_force),
            ("handbrake_force", handling.handbrake_force),
            ("suspension_comp_damping", handling.suspension_comp_damping),
            (
                "suspension_rebound_damping",
                handling.suspension_rebound_damping,
            ),
            ("anti_roll_bar_stiffness", handling.anti_roll_bar_stiffness),
        ];
        for (name, value) in non_negative {
            assert!(
                value.is_finite() && value >= 0.0,
                "step {step}: handling.{name} is {value}, expected a non-negative finite value"
            );
        }
        // Documented on the field: 0.0 is 100% rear torque, 1.0 is 100% front.
        assert!(
            (0.0..=1.0).contains(&handling.drive_bias_front),
            "step {step}: handling.drive_bias_front is {} outside 0..=1",
            handling.drive_bias_front
        );
        // The ratio array is [Reverse, 1st..6th]: at least one forward gear,
        // and never more entries than the array holds.
        assert!(
            (1..=(handling.gear_ratios.len() - 1)).contains(&handling.gear_count),
            "step {step}: handling.gear_count is {}",
            handling.gear_count
        );
        assert!(
            handling.gear_ratios.iter().all(|ratio| ratio.is_finite()),
            "step {step}: a gear ratio is not finite"
        );
    }

    /// Independent reference of the solver's documented per-step
    /// expectations. It keeps only the bookkeeping the docs promise (counts,
    /// maxima, travelled distance) and asserts the contract after every step.
    struct SolverReference {
        simulated: usize,
        skipped: usize,
        grounded_samples: usize,
        ellipse_samples: usize,
        clamped_samples: usize,
        abs_samples: usize,
        tc_samples: usize,
        max_utilization: f32,
        max_speed: f32,
        max_load: f32,
        travelled: f32,
        position: Vec3,
    }

    impl SolverReference {
        fn new(car: &FourWheelVehicle) -> Self {
            Self {
                simulated: 0,
                skipped: 0,
                grounded_samples: 0,
                ellipse_samples: 0,
                clamped_samples: 0,
                abs_samples: 0,
                tc_samples: 0,
                max_utilization: 0.0,
                max_speed: 0.0,
                max_load: 0.0,
                travelled: 0.0,
                position: car.position,
            }
        }

        /// Asserts the documented contract for one `FourWheelVehicle::update`.
        fn check(
            &mut self,
            car: &FourWheelVehicle,
            frame: &Frame,
            step: usize,
            before_no_op: &[u32],
            before_pose: (Vec3, Quat),
        ) {
            let ground = sanitized_ground(frame.ground);
            let effective = effective_frame(frame.dt);
            if effective <= 0.0 {
                // A hostile frame is a no-op for the simulation (the caller-set
                // pedals are inputs, not simulation state, so they are not in
                // this comparison).
                assert_eq!(
                    state_bits(car, false),
                    before_no_op,
                    "step {step}: a hostile frame changed the simulation"
                );
                self.skipped += 1;
                return;
            }
            // The same partition `update` uses; the raycast geometry below is
            // only readable on a single-substep frame (multi-substep frames
            // leave the wheels from their last substep, whose starting pose is
            // intermediate state).
            let substeps = (effective / DOCUMENTED_SUBSTEP).ceil().max(1.0) as usize;
            self.simulated += 1;
            self.travelled += (car.position - self.position).length();
            self.position = car.position;

            // Inputs land in their documented domains.
            assert_eq!(
                car.throttle,
                sanitized_pedal(frame.throttle),
                "step {step}: throttle"
            );
            assert_eq!(car.brake, sanitized_pedal(frame.brake), "step {step}: brake");
            assert_eq!(
                car.steer_input,
                sanitized_steer(frame.steer),
                "step {step}: steer"
            );

            assert_handling_sanitized(&car.handling, step);
            assert_state_finite(car, step);

            let handling = &car.handling;
            // The chassis stays off the ground plane and inside the cap.
            assert!(
                car.position.y >= ground + 0.05 - 1.0e-5,
                "step {step}: chassis at {} below ground {ground} + clamp",
                car.position.y
            );
            let speed = car.linear_velocity.length();
            assert!(
                speed <= DOCUMENTED_SPEED_CAP + 1.0e-3,
                "step {step}: speed {speed} exceeds the cap"
            );
            self.max_speed = self.max_speed.max(speed);
            assert!(
                (car.rotation.length() - 1.0).abs() < 1.0e-4,
                "step {step}: rotation is not normalised: {}",
                car.rotation.length()
            );
            assert!(
                (800.0..=7500.0).contains(&car.engine_rpm),
                "step {step}: engine rpm {} out of range",
                car.engine_rpm
            );
            assert!(
                (-1..=6).contains(&car.current_gear),
                "step {step}: gear {} out of range",
                car.current_gear
            );

            let mut total_load = 0.0f32;
            let mut total_transfer = 0.0f32;
            // One wheel's spring + capped damper bound: the distributed load
            // can never exceed the sum of every wheel's base load.
            let per_wheel_bound = handling.suspension_travel * handling.suspension_stiffness
                + handling.mass * 9.81 / 4.0 * 10.0;

            for (index, wheel) in car.wheels.iter().enumerate() {
                assert!(
                    (0.05..=1.0).contains(&wheel.brake_scale),
                    "step {step}: wheel {index} brake scale {}",
                    wheel.brake_scale
                );
                assert!(
                    (0.05..=1.0).contains(&wheel.traction_control_scale),
                    "step {step}: wheel {index} TC scale {}",
                    wheel.traction_control_scale
                );
                assert!(
                    wheel.angular_velocity.abs() <= DOCUMENTED_WHEEL_SPIN_CAP + 1.0e-3,
                    "step {step}: wheel {index} spin {}",
                    wheel.angular_velocity
                );
                assert!(
                    wheel.slip_ratio.abs() <= DOCUMENTED_SLIP_REPORT_CAP + 1.0e-5,
                    "step {step}: wheel {index} reported slip {}",
                    wheel.slip_ratio
                );
                assert!(
                    wheel.slip_angle.abs() <= std::f32::consts::FRAC_PI_2 + 1.0e-4,
                    "step {step}: wheel {index} slip angle {}",
                    wheel.slip_angle
                );
                assert!(
                    (0.0..=1.0).contains(&wheel.skid_intensity),
                    "step {step}: wheel {index} skid {}",
                    wheel.skid_intensity
                );
                if wheel.is_steering {
                    assert!(
                        wheel.steer_angle.abs() <= handling.steering_lock + 1.0e-5,
                        "step {step}: wheel {index} steer angle {} past lock {}",
                        wheel.steer_angle,
                        handling.steering_lock
                    );
                } else {
                    assert_eq!(wheel.steer_angle, 0.0, "step {step}: rear wheel steered");
                }

                if wheel.is_grounded {
                    self.grounded_samples += 1;
                    if substeps == 1 {
                        // The raycast is restated independently: the contact
                        // is the wheel mount (at the pose the step started
                        // from) projected onto the plane.
                        let (before_position, before_rotation) = before_pose;
                        let mount = before_position
                            + before_rotation.rotate_vector(wheel.relative_mount_point);
                        let hit = (mount.y - ground).max(0.0);
                        assert!(
                            (wheel.current_suspension_length - (hit - wheel.wheel_radius)).abs()
                                < 1.0e-4,
                            "step {step}: wheel {index} length {} vs ray {hit} - radius {}",
                            wheel.current_suspension_length,
                            wheel.wheel_radius
                        );
                    }
                    // The raycast compares `mount.y - (rest + radius)` with the
                    // ground while the stored length is `(mount.y - ground) -
                    // radius`: at kilometre-scale ground heights those two f32
                    // expressions differ by an ulp of the coordinate, so the
                    // extension bound carries that precision.
                    let magnitude = car
                        .position
                        .y
                        .abs()
                        .max(ground.abs())
                        .max(handling.suspension_rest_length);
                    assert!(
                        wheel.current_suspension_length
                            <= handling.suspension_rest_length
                                + magnitude * f32::EPSILON
                                + 1.0e-3,
                        "step {step}: wheel {index} extended past rest: {} > {} (ground {ground}, y {}, dt {}, radius {})",
                        wheel.current_suspension_length,
                        handling.suspension_rest_length,
                        car.position.y,
                        frame.dt,
                        wheel.wheel_radius
                    );
                    assert_eq!(wheel.contact_normal, Vec3::UP);
                    assert!(
                        (wheel.contact_point.y - ground).abs() < 1.0e-4,
                        "step {step}: wheel {index} contact at {} not on ground {ground}",
                        wheel.contact_point.y
                    );
                    // Compression is clamped to [0, travel], so the spring
                    // load is non-negative and the capped damper bounds it.
                    assert!(
                        wheel.suspension_load >= 0.0,
                        "step {step}: wheel {index} negative suspension load {}",
                        wheel.suspension_load
                    );
                    assert!(
                        wheel.suspension_load <= per_wheel_bound + 1.0,
                        "step {step}: wheel {index} suspension load {} unbounded",
                        wheel.suspension_load
                    );
                    assert!(
                        wheel.suspension_velocity.abs() <= 5.0 + 1.0e-3,
                        "step {step}: wheel {index} damper velocity {}",
                        wheel.suspension_velocity
                    );
                    assert!(
                        wheel.normal_load >= 0.0,
                        "step {step}: wheel {index} negative normal load {}",
                        wheel.normal_load
                    );
                    assert!(
                        wheel.normal_load <= 4.0 * per_wheel_bound + 1.0,
                        "step {step}: wheel {index} normal load {} unbounded",
                        wheel.normal_load
                    );
                    self.check_ellipse(car, wheel, step);
                } else {
                    assert_eq!(wheel.normal_load, 0.0, "step {step}: airborne load");
                    assert_eq!(wheel.suspension_load, 0.0, "step {step}: airborne spring");
                    assert_eq!(wheel.tire_force, TireForce::ZERO);
                    assert_eq!(wheel.slip_ratio, 0.0, "step {step}: airborne slip");
                    assert_eq!(wheel.slip_angle, 0.0, "step {step}: airborne angle");
                    assert_eq!(wheel.skid_intensity, 0.0, "step {step}: airborne skid");
                    assert_eq!(wheel.load_transfer, 0.0);
                    assert_eq!(wheel.anti_roll_load, 0.0);
                }
                total_load += wheel.normal_load;
                total_transfer += wheel.load_transfer;
            }
            assert!(
                total_load <= 4.0 * per_wheel_bound + 1.0,
                "step {step}: total normal load {total_load} unbounded"
            );
            self.max_load = self.max_load.max(total_load);
            assert!(
                total_transfer.abs() <= 1.0 + total_load * 1.0e-5,
                "step {step}: load transfer {total_transfer} is not zero-sum"
            );

            // ABS acts only on the hydraulic service brake: with the pedal
            // released (or ABS disabled, or reverse engaged, where the pedal
            // is the gear selector) it can never be active. The handbrake is a
            // mechanical lock, so a handbrake-only stop gives ABS nothing to
            // modulate; the full scaling pin is
            // abs_leaves_the_handbrake_locked_when_the_service_brake_is_modulating.
            let service_brake = car.brake > 0.0 && !car.is_reversing;
            if !service_brake || !car.abs_enabled {
                assert!(
                    !car.abs_active,
                    "step {step}: ABS active without a service brake"
                );
                assert!(
                    car.wheels.iter().all(|wheel| !wheel.abs_active),
                    "step {step}: a wheel reports ABS without a service brake"
                );
            }
            assert_eq!(
                car.abs_active,
                car.wheels.iter().any(|wheel| wheel.abs_active),
                "step {step}: aggregate ABS flag disagrees with the wheels"
            );
            assert_eq!(
                car.traction_control_active,
                car.wheels
                    .iter()
                    .any(|wheel| wheel.traction_control_active),
                "step {step}: aggregate TC flag disagrees with the wheels"
            );
            for wheel in &car.wheels {
                if wheel.abs_active {
                    self.abs_samples += 1;
                    assert!(
                        service_brake && car.abs_enabled,
                        "step {step}: ABS on a wheel without a service brake"
                    );
                }
                if wheel.traction_control_active {
                    self.tc_samples += 1;
                    // Traction control only ever cuts torque that exists.
                    assert!(
                        car.throttle > 0.0
                            && wheel.is_driven
                            && car.traction_control_enabled
                            && car.is_engine_running,
                        "step {step}: TC active without drive torque to cut"
                    );
                }
            }
        }

        /// One grounded wheel's tire force: the applied pair stays inside the
        /// friction ellipse, is never larger than the raw demand, keeps its
        /// direction, and lies on the ellipse whenever the demand is clamped.
        fn check_ellipse(&mut self, car: &FourWheelVehicle, wheel: &WheelState, step: usize) {
            let handling = &car.handling;
            let peak_longitudinal =
                (wheel.normal_load * handling.tire_grip_longitudinal).max(1.0);
            let peak_lateral = (wheel.normal_load * handling.tire_grip_lateral).max(1.0);
            let utilisation = |force: Vec2| {
                ((force.x / peak_longitudinal).powi(2)
                    + (force.y / peak_lateral).powi(2))
                .sqrt()
            };
            let raw = utilisation(wheel.tire_force.raw);
            let applied = utilisation(wheel.tire_force.applied);
            assert!(
                applied <= 1.0 + 1.0e-4,
                "step {step}: wheel {:?} applied utilisation {applied} > 1",
                wheel.corner
            );
            assert!(
                applied <= raw + 1.0e-3,
                "step {step}: wheel {:?} clamp added force: raw {raw}, applied {applied}",
                wheel.corner
            );
            // The applied pair is the world force projected back onto the
            // wheel axes, so the projection round-off scales with the force.
            let magnitude = wheel.tire_force.raw.x.abs() + wheel.tire_force.raw.y.abs();
            assert!(
                wheel.tire_force.applied.x.abs()
                    <= wheel.tire_force.raw.x.abs() + magnitude * 1.0e-5 + 1.0e-3,
                "step {step}: wheel {:?} longitudinal force grew",
                wheel.corner
            );
            assert!(
                wheel.tire_force.applied.y.abs()
                    <= wheel.tire_force.raw.y.abs() + magnitude * 1.0e-5 + 1.0e-3,
                "step {step}: wheel {:?} lateral force grew",
                wheel.corner
            );
            let cross = wheel.tire_force.applied.x * wheel.tire_force.raw.y
                - wheel.tire_force.applied.y * wheel.tire_force.raw.x;
            assert!(
                cross.abs() <= 1.0e-2 + magnitude * magnitude * 1.0e-6,
                "step {step}: wheel {:?} clamp changed the force direction",
                wheel.corner
            );
            // The handbrake lowers the rear lateral peak, so the full-grip
            // utilisation used here can understate the solver's ellipse on
            // those wheels: the upper bound still holds, but "on the ellipse"
            // is only exact where both peaks agree.
            if raw > 1.0 + 1.0e-4 && !(car.handbrake && !wheel.is_steering) {
                self.clamped_samples += 1;
                assert!(
                    (applied - 1.0).abs() < 1.0e-3,
                    "step {step}: wheel {:?} clamped force off the ellipse: {applied}",
                    wheel.corner
                );
            }
            self.ellipse_samples += 1;
            self.max_utilization = self.max_utilization.max(applied);
        }
    }

    /// A hostile write to public handling fields: (field index, value),
    /// generated once per frame so both replay cars receive the same write.
    fn hostile_loading(rng: &mut ModelRng) -> Vec<(u8, f32)> {
        let count = rng.below(4) + 1;
        (0..count)
            .map(|_| (rng.below(22) as u8, hostile_axis(rng)))
            .collect()
    }

    /// Applies a hostile loading, like a corrupt save or a debugger write.
    fn apply_loading(car: &mut FourWheelVehicle, loading: &[(u8, f32)]) {
        for &(field, value) in loading {
            let handling = &mut car.handling;
            match field {
                0 => handling.mass = value,
                1 => handling.drag_coefficient = value,
                2 => handling.downforce_mult = value,
                3 => handling.drive_force = value,
                4 => handling.brake_force = value,
                5 => handling.handbrake_force = value,
                6 => handling.suspension_stiffness = value,
                7 => handling.suspension_comp_damping = value,
                8 => handling.suspension_rebound_damping = value,
                9 => handling.tire_grip_longitudinal = value,
                10 => handling.tire_grip_lateral = value,
                11 => handling.anti_roll_bar_stiffness = value,
                12 => handling.steering_lock = value,
                13 => handling.chassis.track = value,
                14 => handling.suspension_travel = value,
                15 => handling.suspension_rest_length = value,
                16 => handling.drive_bias_front = value,
                17 => handling.final_drive_ratio = value,
                18 => handling.gear_ratios[1] = value,
                19 => handling.gear_count = value as usize,
                20 => handling.chassis.mount_height = value,
                _ => handling.chassis.wheel_radius = value,
            }
        }
    }

    #[test]
    fn hostile_ground_height_is_recovered_as_flat_ground() {
        // `update` receives the ground plane height, a raw public parameter:
        // a non-finite height is meaningless and is treated as the plane at
        // the origin, matching the prologue's documented ground policy. Before
        // the fix an infinite ground reached the tire torque arm
        // (`ground_y - position.y`) and turned the rotation into NaN.
        for hostile in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            let mut car = settled_car(HandlingConfig::default());
            let mut twin = car.clone();
            car.set_inputs(0.4, 0.2, false, 0.3);
            twin.set_inputs(0.4, 0.2, false, 0.3);
            car.update(1.0 / 60.0, hostile);
            twin.update(1.0 / 60.0, 0.0);
            assert_eq!(
                state_bits(&car, true),
                state_bits(&twin, true),
                "ground {hostile} must behave as the flat plane"
            );
        }
    }

    #[test]
    fn solver_model_check_over_hostile_random_inputs() {
        let mut rng = ModelRng::new(MODEL_SEED);
        let mut reference_car = settled_car(HandlingConfig::default());
        let mut replay_car = reference_car.clone();
        let mut reference = SolverReference::new(&reference_car);

        for step in 0..MODEL_STEPS {
            let frame = Frame {
                throttle: hostile_axis(&mut rng),
                brake: hostile_axis(&mut rng),
                steer: hostile_axis(&mut rng),
                handbrake: rng.chance(20),
                dt: hostile_dt(&mut rng),
                ground: hostile_ground(&mut rng),
            };
            let simulated = effective_frame(frame.dt) > 0.0;
            // Hostile handling loadings, like a corrupt save or a debugger
            // write: only before a frame that actually steps, because a no-op
            // frame does not re-sanitise them.
            let loading = if simulated && step % 5 == 0 {
                Some(hostile_loading(&mut rng))
            } else {
                None
            };
            let toggles = if simulated {
                Some((rng.chance(75), rng.chance(75)))
            } else {
                None
            };

            let before = state_bits(&reference_car, false);
            let before_pose = (reference_car.position, reference_car.rotation);
            for car in [&mut reference_car, &mut replay_car] {
                if let Some(loading) = &loading {
                    apply_loading(car, loading);
                }
                if simulated && step % 11 == 0 {
                    car.handling.drivetrain = match (step / 11) % 3 {
                        0 => DrivetrainType::RearWheelDrive,
                        1 => DrivetrainType::FrontWheelDrive,
                        _ => DrivetrainType::AllWheelDrive,
                    };
                }
                if let Some((abs_enabled, tc_enabled)) = toggles {
                    car.abs_enabled = abs_enabled;
                    car.traction_control_enabled = tc_enabled;
                }
                // Direct writes, not `set_inputs`: the solver itself must
                // sanitise a poisoned public field.
                car.throttle = frame.throttle;
                car.brake = frame.brake;
                car.steer_input = frame.steer;
                car.handbrake = frame.handbrake;
                car.update(frame.dt, frame.ground);
            }
            reference.check(&reference_car, &frame, step, &before, before_pose);
            assert_eq!(
                state_bits(&reference_car, true),
                state_bits(&replay_car, true),
                "step {step}: the same seed must replay bit-identically"
            );
        }

        eprintln!(
            "solver model check: {MODEL_STEPS} hostile frames ({} simulated / {} skipped), \
             {} grounded wheel samples, {} ellipse samples ({} clamped), \
             {} ABS wheel frames, {} TC wheel frames, max utilisation {:.7}, \
             max load {:.1} N, max speed {:.3} m/s, travelled {:.2} m",
            reference.simulated,
            reference.skipped,
            reference.grounded_samples,
            reference.ellipse_samples,
            reference.clamped_samples,
            reference.abs_samples,
            reference.tc_samples,
            reference.max_utilization,
            reference.max_load,
            reference.max_speed,
            reference.travelled,
        );
        assert!(
            reference.simulated > 2000,
            "corpus barely simulated: {}",
            reference.simulated
        );
        assert!(
            reference.skipped > 200,
            "corpus barely skipped: {}",
            reference.skipped
        );
        assert!(
            reference.grounded_samples > 500,
            "corpus barely loaded a wheel: {}",
            reference.grounded_samples
        );
        assert!(
            reference.clamped_samples > 20,
            "corpus barely clamped a tire: {}",
            reference.clamped_samples
        );
        assert!(
            reference.abs_samples > 10,
            "corpus barely exercised ABS: {}",
            reference.abs_samples
        );
        assert!(
            reference.tc_samples > 10,
            "corpus barely exercised traction control: {}",
            reference.tc_samples
        );
        assert!(
            reference.max_speed > 1.0 && reference.travelled > 1.0,
            "corpus barely moved: max speed {}, travelled {}",
            reference.max_speed,
            reference.travelled
        );
        assert!(reference.max_load > 1000.0);
    }

    #[test]
    fn wheel_spin_newton_iterations_converge_monotonically_without_overshoot() {
        // The solver has no position/impulse iteration pair; its only
        // iterative solve is the implicit wheel-spin Newton update in
        // `solve_wheel_spin` (three iterations per substep). In the linear part
        // of the grip curve the residual is affine in the wheel speed, so the
        // exact root is closed-form: iteration counts must reduce |residual|
        // monotonically and never cross the exact solution. This is the
        // solver's box-on-plane case - one wheel, a constant normal load and a
        // linear tire.
        let mut rng = ModelRng::new(MODEL_SEED ^ 0x517A_5011);
        let mut cases = 0;
        while cases < 200 {
            let radius = rng.range(0.05, 1.2);
            let forward_speed = rng.range(1.0, 50.0);
            let v_ref = forward_speed.abs().max(SLIP_SPEED_FLOOR);
            let grip_limit = rng.range(200.0, 40_000.0);
            let dt = rng.range(1.0e-5, 1.0 / 60.0);
            let drive_torque = rng.range(0.0, 10_000.0);
            let brake_load = rng.range(0.0, 10_000.0);
            let kappa0 = rng.range(-0.8, 0.8) * OPTIMAL_SLIP;
            let omega0 = (forward_speed + kappa0 * v_ref) / radius;
            let spin = WheelSpin {
                omega0,
                forward_speed,
                radius,
                grip_limit,
                v_ref,
                brake_load,
                drive_torque,
                dt,
            };
            // Exact root of the affine residual in the linear region:
            // I(ω-ω0)/dt + r·G·(ω·r - v)/(v_ref·OPT) + brake - drive = 0.
            let root = (WHEEL_INERTIA * omega0 / dt
                + radius * grip_limit * forward_speed / (v_ref * OPTIMAL_SLIP)
                - brake_load
                + drive_torque)
                / (WHEEL_INERTIA / dt
                    + radius * radius * grip_limit / (v_ref * OPTIMAL_SLIP));
            let kappa_root = (root * radius - forward_speed) / v_ref;
            if kappa_root.abs() > OPTIMAL_SLIP * 0.9 || omega0.abs() > MAX_WHEEL_SPEED {
                continue;
            }
            let residual = |omega: f32| {
                let kappa = (omega * radius - forward_speed) / v_ref;
                (WHEEL_INERTIA * (omega - omega0) / dt
                    + radius * grip_limit * (kappa / OPTIMAL_SLIP)
                    + brake_load
                    - drive_torque)
                    .abs()
            };
            let scale = root.abs().max(1.0);
            let side = (omega0 - root).signum();
            let mut previous_residual = residual(omega0);
            let mut previous_error = (omega0 - root).abs();
            for iterations in 1..=4 {
                let omega = solve_wheel_spin(spin, iterations);
                let current_residual = residual(omega);
                let current_error = (omega - root).abs();
                assert!(
                    current_residual <= previous_residual * 1.001 + 0.05,
                    "iteration {iterations} raised the residual: {} -> {}",
                    previous_residual,
                    current_residual
                );
                assert!(
                    current_error <= previous_error * 1.001 + 1.0e-4,
                    "iteration {iterations} raised the error: {} -> {}",
                    previous_error,
                    current_error
                );
                assert!(
                    (omega - root) * side >= -1.0e-3 * scale,
                    "iteration {iterations} overshot the exact solution: {} vs {}",
                    omega,
                    root
                );
                previous_residual = current_residual;
                previous_error = current_error;
                if iterations == 1 {
                    // On a linear residual one Newton step is exact.
                    assert!(
                        current_error <= 1.0e-3 * scale,
                        "one Newton step left error {current_error} on a linear residual"
                    );
                }
            }
            cases += 1;
        }

        // A non-degenerate case where one Newton step provably cannot be
        // exact: the wheel starts on the sliding branch (kappa = 0.3, twice
        // the 0.15 grip peak), where the solver deliberately degrades to a
        // bounded Euler step. Iteration counts must then strictly reduce the
        // residual: equality means the solver ignored the count.
        let spin = WheelSpin {
            // kappa0 = (omega0 * radius - forward_speed) / v_ref = 0.3.
            omega0: (15.0 + 0.3 * 15.0) / 0.25,
            forward_speed: 15.0,
            radius: 0.25,
            grip_limit: 12_000.0,
            v_ref: 15.0,
            brake_load: 0.0,
            drive_torque: 0.0,
            dt: 1.0 / 240.0,
        };
        let residual = |omega: f32| {
            let kappa = (omega * spin.radius - spin.forward_speed) / spin.v_ref;
            (WHEEL_INERTIA * (omega - spin.omega0) / spin.dt
                + spin.radius * spin.grip_limit * longitudinal_grip_curve(kappa)
                + spin.brake_load
                - spin.drive_torque)
                .abs()
        };
        let first = residual(solve_wheel_spin(spin, 1));
        let second = residual(solve_wheel_spin(spin, 2));
        let third = residual(solve_wheel_spin(spin, 3));
        let fourth = residual(solve_wheel_spin(spin, 4));
        // The case must start far from converged, otherwise "strict" would be
        // meaningless: one step leaves ~118 N·m here.
        assert!(
            first > 10.0,
            "the non-degenerate case is already converged after one step: {first}"
        );
        // Measured ratios are ~0.06 per step; the 0.5 factor leaves an order
        // of magnitude of slack for f32 round-off while still failing on any
        // equality (a solver stuck at one iteration keeps every residual).
        assert!(
            second < first * 0.5,
            "iteration 2 did not improve on 1: {first} -> {second}"
        );
        assert!(
            third < second * 0.5,
            "iteration 3 did not improve on 2: {second} -> {third}"
        );
        assert!(
            fourth < third * 0.5,
            "iteration 4 did not improve on 3: {third} -> {fourth}"
        );
        // `step` runs the solver with three iterations. The measured r3/r1 is
        // ~0.004, so 0.05 is a threshold a one-iteration solver (which returns
        // `first` by construction) cannot reach.
        assert!(
            third < first * 0.05,
            "three iterations left {third}, one iteration leaves {first}"
        );

        // Past the grip peak the curve falls and Newton deliberately degrades
        // to a bounded Euler step: the iteration must stay finite and inside
        // the wheel-speed bound instead of diverging.
        for _ in 0..200 {
            let radius = rng.range(0.05, 1.2);
            let forward_speed = rng.range(0.0, 30.0);
            let v_ref = forward_speed.abs().max(SLIP_SPEED_FLOOR);
            let spin = WheelSpin {
                omega0: rng.range(-MAX_WHEEL_SPEED * 0.9, MAX_WHEEL_SPEED * 0.9),
                forward_speed,
                radius,
                grip_limit: rng.range(200.0, 40_000.0),
                v_ref,
                brake_load: rng.range(-10_000.0, 10_000.0),
                drive_torque: rng.range(-10_000.0, 10_000.0),
                dt: rng.range(1.0e-5, 1.0 / 60.0),
            };
            for iterations in [0, 1, 3, 8] {
                let omega = solve_wheel_spin(spin, iterations);
                assert!(
                    omega.is_finite() && omega.abs() <= MAX_WHEEL_SPEED,
                    "{iterations} iterations diverged to {omega}"
                );
            }
        }
    }
}
