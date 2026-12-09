use ow_math::{Quat, Vec3};

/// Vehicle drivetrain layout.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DrivetrainType {
    RearWheelDrive,
    FrontWheelDrive,
    AllWheelDrive,
}

/// Comprehensive vehicle handling configuration matching RAGE handling.dat parameters.
#[derive(Debug, Clone)]
pub struct HandlingConfig {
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

// Chassis geometry (a 1.70 m wide, 2.70 m wheelbase car).
const HALF_TRACK: f32 = 0.85;
const HALF_WHEELBASE: f32 = 1.35;
const MOUNT_HEIGHT: f32 = 0.35;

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

/// State of an individual wheel including raycast suspension and tire slip dynamics.
#[derive(Debug, Clone)]
pub struct WheelState {
    pub corner: WheelCorner,
    pub relative_mount_point: Vec3,
    pub is_steering: bool,
    pub is_driven: bool,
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
    pub slip_angle: f32,
    pub skid_intensity: f32,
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
            wheel_radius: 0.34,
            steer_angle: 0.0,
            current_suspension_length: 0.45,
            suspension_velocity: 0.0,
            is_grounded: false,
            contact_normal: Vec3::UP,
            contact_point: Vec3::ZERO,
            angular_velocity: 0.0,
            slip_ratio: 0.0,
            slip_angle: 0.0,
            skid_intensity: 0.0,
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
        let mount_height = MOUNT_HEIGHT;

        let is_fwd = handling.drivetrain == DrivetrainType::FrontWheelDrive || handling.drivetrain == DrivetrainType::AllWheelDrive;
        let is_rwd = handling.drivetrain == DrivetrainType::RearWheelDrive || handling.drivetrain == DrivetrainType::AllWheelDrive;

        let wheels = [
            WheelState::new(WheelCorner::FrontLeft, Vec3::new(-HALF_TRACK, mount_height, HALF_WHEELBASE), true, is_fwd),
            WheelState::new(WheelCorner::FrontRight, Vec3::new(HALF_TRACK, mount_height, HALF_WHEELBASE), true, is_fwd),
            WheelState::new(WheelCorner::RearLeft, Vec3::new(-HALF_TRACK, mount_height, -HALF_WHEELBASE), false, is_rwd),
            WheelState::new(WheelCorner::RearRight, Vec3::new(HALF_TRACK, mount_height, -HALF_WHEELBASE), false, is_rwd),
        ];

        Self {
            handling,
            position: Vec3::new(0.0, 0.5, 0.0),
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
    /// second are clamped to bound the catch-up work.
    pub fn update(&mut self, dt: f32, ground_y: f32) {
        if !dt.is_finite() || dt <= 0.0 {
            return;
        }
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
        // input fields: a poisoned input must never poison the state.
        self.throttle = sanitize_pedal(self.throttle);
        self.brake = sanitize_pedal(self.brake);
        self.steer_input = sanitize_steer(self.steer_input);

        let forward = self.forward_vector();
        let up = self.up_vector();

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

        let max_ray_len = self.handling.suspension_rest_length + 0.34; // Spring rest + tire radius

        for (index, w) in self.wheels.iter_mut().enumerate() {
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

                // Hooke's Law + Damper shock force
                let spring_force = compression_distance * self.handling.suspension_stiffness;
                let damper_force = if comp_velocity >= 0.0 {
                    comp_velocity * self.handling.suspension_comp_damping
                } else {
                    comp_velocity * self.handling.suspension_rebound_damping
                };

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

        for (index, w) in self.wheels.iter_mut().enumerate() {
            if !w.is_grounded {
                w.slip_ratio = 0.0;
                w.slip_angle = 0.0;
                w.skid_intensity = 0.0;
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
                drive_force = self.handling.drive_force * self.throttle * axle_fraction * 0.5 * power_scale;
            }

            // Traction control: when a driven wheel's *measured* slip is over
            // the optimum, cut torque; hysteresis stops the flag chattering.
            let drive_normalized = normalized0.max(0.0);
            let drive_torque_target =
                (peak_torque / (drive_force * radius).max(1.0)).clamp(MIN_TRACTION_SCALE, 1.0);
            let drive_force_target =
                (tire_force0 * radius * 0.8 / (drive_force * radius).max(1.0))
                    .clamp(MIN_TRACTION_SCALE, 1.0);
            // If the engine cannot even exceed the tire's peak torque there is
            // nothing to control, so a transient spin spike must not latch TC.
            let tc_available = self.traction_control_enabled
                && drive_force > 0.0
                && drive_force * radius > peak_torque;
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
                let target = if self.traction_control_enabled && drive_force > 0.0 {
                    drive_torque_target
                } else {
                    1.0
                };
                w.traction_control_scale =
                    approach(w.traction_control_scale, target, TC_APPLY_RATE, dt);
            }
            w.traction_control_active =
                engaged || (drive_force > 0.0 && w.traction_control_scale < 0.99);
            if w.traction_control_active {
                self.traction_control_active = true;
            }
            drive_force *= w.traction_control_scale;

            // Brakes: service brake plus mechanical handbrake. The handbrake is
            // included in the ABS estimate so a locked rear wheel is reported.
            let service_brake = self.handling.brake_force * self.brake * 0.25;
            let handbrake_force = if self.handbrake && !w.is_steering {
                self.handling.handbrake_force * 0.5
            } else {
                0.0
            };
            let total_brake = service_brake + handbrake_force;
            let brake_taper = (forward_speed.abs() / BRAKE_TAPER_SPEED).min(1.0);

            // ABS with hysteresis and a low-speed cut-out. It is a no-op when
            // the wheel is not actually beyond the optimal slip.
            let abs_available = self.abs_enabled
                && total_brake > 0.0
                && forward_speed.abs() > ABS_MIN_SPEED
                && total_brake * radius > peak_torque;
            let brake_torque_target =
                (peak_torque / (total_brake * radius).max(1.0)).clamp(MIN_BRAKE_SCALE, 1.0);
            let brake_force_target =
                (tire_force0.abs() * radius * 0.8 / (total_brake * radius).max(1.0))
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
            let brake_force = total_brake * w.brake_scale * brake_taper;

            // Wheel spin integration: I·ω̇ = T_drive − T_brake − Fx·r. The tire
            // force is bounded by the grip curve, so explicit integration with
            // the driveline inertia is stable at the fixed substep size.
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

            let mut omega1 = omega0
                + dt / WHEEL_INERTIA * (drive_torque - brake_load - radius * tire_force0);
            omega1 = omega1.clamp(-MAX_WHEEL_SPEED, MAX_WHEEL_SPEED);
            // Brakes can stop a wheel but never spin it backwards.
            if brake_load.abs() > drive_torque.abs() && omega0 * omega1 < 0.0 {
                omega1 = 0.0;
            }
            w.angular_velocity = omega1;

            let kappa = (omega1 * radius - forward_speed) / v_ref;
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
        self.position += self.linear_velocity * dt;

        // Braking must never carry the car through zero and keep pushing:
        // clamp the forward component when a stop is reached this step.
        if self.brake > 0.0 && self.throttle == 0.0 {
            let forward_speed_after = self.linear_velocity.dot(&forward);
            if forward_speed_before * forward_speed_after < 0.0
                || (forward_speed_after.abs() < 0.02 && forward_speed_before.abs() < BRAKE_TAPER_SPEED)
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

        if forward_speed < -1.0 {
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

/// Validates a handling configuration so malformed public fields cannot
/// poison or panic the simulation.
fn sanitize_handling(mut handling: HandlingConfig) -> HandlingConfig {
    let defaults = HandlingConfig::default();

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
    handling.drive_force = finite_or(handling.drive_force, 0.0).clamp(0.0, 1.0e6);
    handling.brake_force = finite_or(handling.brake_force, 0.0).clamp(0.0, 1.0e6);
    handling.handbrake_force = finite_or(handling.handbrake_force, 0.0).clamp(0.0, 1.0e6);
    handling.steering_lock =
        finite_or(handling.steering_lock, defaults.steering_lock).clamp(0.05, 1.2);
    handling.suspension_stiffness =
        finite_or(handling.suspension_stiffness, defaults.suspension_stiffness)
            .clamp(1000.0, 1.0e6);
    handling.suspension_comp_damping =
        finite_or(handling.suspension_comp_damping, 0.0).clamp(0.0, 1.0e6);
    handling.suspension_rebound_damping =
        finite_or(handling.suspension_rebound_damping, 0.0).clamp(0.0, 1.0e6);
    handling.suspension_travel =
        finite_or(handling.suspension_travel, defaults.suspension_travel).clamp(0.05, 0.5);
    handling.suspension_rest_length =
        finite_or(handling.suspension_rest_length, defaults.suspension_rest_length)
            .clamp(0.1, 1.0);
    handling.anti_roll_bar_stiffness =
        finite_or(handling.anti_roll_bar_stiffness, 0.0).clamp(0.0, 1.0e6);
    handling.tire_grip_lateral =
        finite_or(handling.tire_grip_lateral, defaults.tire_grip_lateral).clamp(0.05, 2.5);
    handling.tire_grip_longitudinal =
        finite_or(handling.tire_grip_longitudinal, defaults.tire_grip_longitudinal)
            .clamp(0.05, 2.5);

    // Support the curb weight inside 80% of the available travel so a heavy
    // car does not rest on the ground clamp at a fraction of its weight.
    let required_stiffness =
        handling.mass * 9.81 / (4.0 * handling.suspension_travel * 0.8);
    handling.suspension_stiffness = handling.suspension_stiffness.max(required_stiffness);

    // Make the drive split coherent with the drivetrain: a RWD car must send
    // all of its torque to the rear axle, not 60% of it.
    handling.drive_bias_front = match handling.drivetrain {
        DrivetrainType::FrontWheelDrive => 1.0,
        DrivetrainType::RearWheelDrive => 0.0,
        DrivetrainType::AllWheelDrive => handling.drive_bias_front,
    };

    handling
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
            / (2.0 * HALF_WHEELBASE);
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
        let mut car = FourWheelVehicle::new(HandlingConfig {
            mass: 0.0,
            gear_count: 10,
            drive_bias_front: 5.0,
            ..Default::default()
        });
        assert!(car.handling.mass >= MIN_MASS);
        assert!(car.handling.gear_count <= MAX_GEARS);
        assert!((0.0..=1.0).contains(&car.handling.drive_bias_front));

        car.set_inputs(1.0, 0.0, false, 0.0);
        for _ in 0..600 {
            car.update(1.0 / 60.0, 0.0);
        }
        assert!(all_finite(&car), "invalid config produced non-finite state");
        assert!(car.current_gear <= MAX_GEARS as i32);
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
}
