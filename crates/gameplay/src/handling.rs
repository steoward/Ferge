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

/// Normalised slip ratio at which the tire reaches peak longitudinal grip.
///
/// A value of 1.0 means the force demanded by the wheel equals the available
/// friction, so the friction curve is linear below it and falls off above it.
const OPTIMAL_SLIP: f32 = 1.0;

/// Fraction of peak grip that remains once the tire is fully sliding.
const SLIDE_GRIP_FRACTION: f32 = 0.65;
const SLIDE_FALLOFF: f32 = 1.0 - SLIDE_GRIP_FRACTION;

/// ABS releases pressure quickly...
const ABS_RELEASE_RATE: f32 = 18.0;
/// ...and reapplies it more gently.
const ABS_APPLY_RATE: f32 = 5.0;
const MIN_BRAKE_SCALE: f32 = 0.05;

/// Traction control cuts torque quickly and restores it smoothly.
const TC_RELEASE_RATE: f32 = 14.0;
const TC_APPLY_RATE: f32 = 4.0;
const MIN_TRACTION_SCALE: f32 = 0.05;

/// Integration is clamped so one huge frame cannot explode the simulation.
const MIN_DT: f32 = 1.0e-4;
const MAX_DT: f32 = 1.0 / 30.0;

/// Upper bound for the stored body acceleration used by weight transfer.
const MAX_LOAD_ACCEL: f32 = 30.0;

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
    pub angular_velocity: f32,
    pub slip_ratio: f32,
    pub slip_angle: f32,
    pub skid_intensity: f32,
    /// Spring + damper load before anti-roll and weight transfer, in Newtons.
    pub suspension_load: f32,
    /// Vertical load carried by this wheel after anti-roll and weight transfer.
    pub normal_load: f32,
    /// Load added or removed by anti-roll and weight transfer (zero-sum).
    pub load_transfer: f32,
    /// Anti-roll bar contribution to [`WheelState::load_transfer`].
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
    /// Whether ABS may modulate the service brakes.
    pub abs_enabled: bool,
    /// Aggregate traction-control flag: true while any driven wheel is cut.
    pub traction_control_active: bool,
    /// Whether traction control may cut engine torque.
    pub traction_control_enabled: bool,
    /// Forward body acceleration from the previous step, used for weight transfer.
    pub longitudinal_acceleration: f32,
    /// Right-positive body acceleration from the previous step, used for weight transfer.
    pub lateral_acceleration: f32,
}

impl FourWheelVehicle {
    pub fn new(handling: HandlingConfig) -> Self {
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
            longitudinal_acceleration: 0.0,
            lateral_acceleration: 0.0,
        }
    }

    pub fn set_inputs(&mut self, throttle: f32, brake: f32, handbrake: bool, steer: f32) {
        self.throttle = throttle.clamp(0.0, 1.0);
        self.brake = brake.clamp(0.0, 1.0);
        self.handbrake = handbrake;
        self.steer_input = steer.clamp(-1.0, 1.0);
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

    /// Sum of every wheel's load transfer. Anti-roll and weight transfer only
    /// redistribute load, so this should stay at zero.
    pub fn total_load_transfer(&self) -> f32 {
        self.wheels.iter().map(|w| w.load_transfer).sum()
    }

    /// Advances the 4-wheel physics simulation by delta time.
    pub fn update(&mut self, dt: f32, ground_y: f32) {
        if !dt.is_finite() || dt <= 0.0 {
            return;
        }
        // Clamp dt so stiff springs, dampers and the slip controllers stay
        // stable (and behave the same) regardless of the frame time.
        let dt = dt.clamp(MIN_DT, MAX_DT);

        let forward = self.forward_vector();
        let right = self.right_vector();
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
        let mut total_suspension_force = Vec3::ZERO;
        let mut total_torque = Vec3::ZERO;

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
                w.is_grounded = true;
                w.contact_point = Vec3::new(ray_origin.x, ground_y, ray_origin.z);
                w.contact_normal = Vec3::UP;

                let hit_distance = (ray_origin.y - ground_y).max(0.0);
                let current_length = hit_distance - w.wheel_radius;
                let compression_distance = (self.handling.suspension_rest_length - current_length)
                    .clamp(0.0, self.handling.suspension_travel);

                let comp_velocity = (w.current_suspension_length - current_length) / dt;
                w.suspension_velocity = comp_velocity;
                w.current_suspension_length = current_length;

                // Hooke's Law + Damper shock force
                let spring_force = compression_distance * self.handling.suspension_stiffness;
                let damper_force = if comp_velocity >= 0.0 {
                    comp_velocity * self.handling.suspension_comp_damping
                } else {
                    comp_velocity * self.handling.suspension_rebound_damping
                };

                let normal_load = (spring_force + damper_force).max(0.0);
                let susp_force_vec = up * normal_load;
                total_suspension_force += susp_force_vec;
                total_torque += arms[index].cross(susp_force_vec);

                base_load[index] = normal_load;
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

        // 3. Anti-Roll Bars and Weight Transfer
        //
        // Anti-roll bars act as a torsion spring across each axle: the more the
        // left and right suspension compressions differ, the more load they move
        // from the extended side to the compressed side. The pair of forces is
        // equal and opposite, so it adds a counter-roll torque without changing
        // the total vertical load.
        let mut transfer = [0.0f32; 4];
        for axle in 0..2 {
            let left = axle * 2;
            let right_wheel = left + 1;
            let delta = if self.wheels[left].is_grounded && self.wheels[right_wheel].is_grounded {
                self.handling.anti_roll_bar_stiffness * (compression[left] - compression[right_wheel])
            } else {
                0.0
            };

            self.wheels[left].anti_roll_load = delta;
            self.wheels[right_wheel].anti_roll_load = -delta;
            transfer[left] += delta;
            transfer[right_wheel] -= delta;

            total_torque += arms[left].cross(up * delta);
            total_torque += arms[right_wheel].cross(up * -delta);
        }

        // Weight transfer from the previous step's body acceleration. Braking
        // (negative forward acceleration) loads the front axle, accelerating
        // loads the rear, and a rightward acceleration loads the left wheels.
        let cg_height = (self.position.y - ground_y).max(0.2);
        let longitudinal_shift = self.handling.mass * self.longitudinal_acceleration * cg_height
            / (8.0 * HALF_WHEELBASE);
        let lateral_shift =
            self.handling.mass * self.lateral_acceleration * cg_height / (8.0 * HALF_TRACK);

        for (index, w) in self.wheels.iter_mut().enumerate() {
            let front = if index < 2 { 1.0 } else { -1.0 };
            let right_side = if index % 2 == 1 { 1.0 } else { -1.0 };
            transfer[index] += -front * longitudinal_shift - right_side * lateral_shift;
            w.load_transfer = 0.0;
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
            } else {
                w.normal_load = 0.0;
                w.load_transfer = 0.0;
                w.anti_roll_load = 0.0;
            }
        }

        // 4. Tire Forces, ABS and Traction Control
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

            let normal_load = w.normal_load;
            let grip_limit = (normal_load * self.handling.tire_grip_longitudinal).max(1.0);

            // Engine drive demand for this wheel.
            let mut drive_force = 0.0;
            if self.is_engine_running && w.is_driven && self.throttle > 0.0 {
                let drive_fraction = if w.is_steering {
                    self.handling.drive_bias_front
                } else {
                    1.0 - self.handling.drive_bias_front
                };
                drive_force = self.handling.drive_force * self.throttle * drive_fraction * 0.5;
            }

            // Traction control: when a driven wheel asks for more force than the
            // tire can take, cut torque back towards the optimal slip.
            w.traction_control_active = false;
            if drive_force > 0.0 {
                let drive_slip = drive_force / grip_limit;
                if self.traction_control_enabled && drive_slip > OPTIMAL_SLIP {
                    w.traction_control_active = true;
                    self.traction_control_active = true;
                    let target = (OPTIMAL_SLIP / drive_slip).clamp(MIN_TRACTION_SCALE, 1.0);
                    let rate = if target < w.traction_control_scale {
                        TC_RELEASE_RATE
                    } else {
                        TC_APPLY_RATE
                    };
                    w.traction_control_scale =
                        approach(w.traction_control_scale, target, rate, dt);
                } else {
                    w.traction_control_scale =
                        approach(w.traction_control_scale, 1.0, TC_APPLY_RATE, dt);
                }
                drive_force *= w.traction_control_scale;
            } else {
                w.traction_control_scale =
                    approach(w.traction_control_scale, 1.0, TC_APPLY_RATE, dt);
            }

            // Service brake (ABS modulated) and handbrake (always mechanical).
            let service_brake = self.handling.brake_force * self.brake * 0.25;
            let handbrake_force = if self.handbrake && !w.is_steering {
                self.handling.handbrake_force * 0.5
            } else {
                0.0
            };

            w.abs_active = false;
            if service_brake > 0.0 {
                let brake_slip = service_brake / grip_limit;
                if self.abs_enabled && brake_slip > OPTIMAL_SLIP {
                    w.abs_active = true;
                    self.abs_active = true;
                    let target = (OPTIMAL_SLIP / brake_slip).clamp(MIN_BRAKE_SCALE, 1.0);
                    let rate = if target < w.brake_scale {
                        ABS_RELEASE_RATE
                    } else {
                        ABS_APPLY_RATE
                    };
                    w.brake_scale = approach(w.brake_scale, target, rate, dt);
                } else {
                    w.brake_scale = approach(w.brake_scale, 1.0, ABS_APPLY_RATE, dt);
                }
            } else {
                w.brake_scale = approach(w.brake_scale, 1.0, ABS_APPLY_RATE, dt);
            }

            let brake_sign = if forward_speed > 0.0 { -1.0 } else { 1.0 };
            let brake_force = service_brake * w.brake_scale + handbrake_force;
            let net_demand = drive_force + brake_sign * brake_force;

            // Signed longitudinal slip estimate: 1.0 is the friction limit.
            w.slip_ratio = net_demand / grip_limit;

            // Longitudinal grip follows the slip curve: linear up to the
            // optimum, then falling towards the sliding friction.
            let longitudinal_force = grip_limit * longitudinal_grip_curve(w.slip_ratio);

            // Lateral cornering friction (Pacejka approximation), reduced once
            // the tire is sliding so a locked wheel cannot steer.
            let lateral_friction = if self.handbrake && !w.is_steering {
                // Handbrake causes rear tire lateral slip break (drift initiated)
                self.handling.tire_grip_lateral * 0.35
            } else {
                self.handling.tire_grip_lateral
            };
            let lateral_scale = lateral_grip_scale(w.slip_ratio);

            let lateral_force = (-lateral_speed * normal_load * lateral_friction * 0.08
                * lateral_scale)
                .clamp(-normal_load * 1.5, normal_load * 1.5);

            let tire_force_vec = wheel_forward * longitudinal_force + wheel_right * lateral_force;
            total_tire_force += tire_force_vec;
            // Tire forces act at the contact patch (below the CG), not at the
            // suspension mount, so they pitch/roll the body the right way.
            let tire_arm = Vec3::new(arm.x, ground_y - self.position.y, arm.z);
            total_torque += tire_arm.cross(tire_force_vec);

            // Skid / smoke intensity
            let total_slip = (w.slip_angle.abs() * 2.0
                + (lateral_speed.abs() / 15.0)
                + (w.slip_ratio.abs() - OPTIMAL_SLIP).max(0.0) * 0.5)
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
        let drag_force = -self.linear_velocity * (0.5 * 1.225 * self.handling.drag_coefficient * current_speed);
        let downforce = -up * (self.handling.downforce_mult * current_speed * current_speed * 0.5);

        // 6. Gravity
        let gravity_force = Vec3::new(0.0, -9.81 * self.handling.mass, 0.0);

        // Net Forces and Acceleration
        let previous_velocity = self.linear_velocity;
        let net_force = total_suspension_force + total_tire_force + drag_force + downforce + gravity_force;
        let linear_accel = net_force / self.handling.mass;

        self.linear_velocity += linear_accel * dt;
        self.position += self.linear_velocity * dt;

        // Ground clamping prevention from falling through floor
        if self.position.y < ground_y + 0.34 {
            self.position.y = ground_y + 0.34;
            if self.linear_velocity.y < 0.0 {
                self.linear_velocity.y = 0.0;
            }
        }

        // Remember the planar acceleration for next step's weight transfer.
        let world_accel = (self.linear_velocity - previous_velocity) / dt;
        self.longitudinal_acceleration = world_accel
            .dot(&forward)
            .clamp(-MAX_LOAD_ACCEL, MAX_LOAD_ACCEL);
        self.lateral_acceleration = world_accel
            .dot(&right)
            .clamp(-MAX_LOAD_ACCEL, MAX_LOAD_ACCEL);

        // 7. Rotational Dynamics (Yaw, Pitch, Roll)
        let inertia = self.handling.mass * 2.5; // Simplified box inertia
        let angular_accel = total_torque / inertia;
        self.angular_velocity += angular_accel * dt;

        // Rotational damping
        self.angular_velocity *= 1.0 - (4.0 * dt).min(0.95) ;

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

        let gear_idx = self.current_gear as usize;
        let gear_ratio = self.handling.gear_ratios[gear_idx];
        let theoretical_rpm = 800.0 + forward_speed.max(0.0) * gear_ratio * self.handling.final_drive_ratio * 25.0;

        self.engine_rpm = theoretical_rpm.clamp(800.0, 7500.0);

        // Automatic shift up at 6200 RPM
        if self.engine_rpm > 6200.0 && self.current_gear < self.handling.gear_count as i32 {
            self.current_gear += 1;
        }
        // Automatic shift down below 2200 RPM
        else if self.engine_rpm < 2200.0 && self.current_gear > 1 {
            self.current_gear -= 1;
        }
    }
}

/// Applies a zero-sum load transfer to the per-wheel base loads.
///
/// The returned loads always sum to the same total as `base`, even when a
/// wheel would be pushed below zero: the clamped wheel stays at zero and the
/// remaining wheels absorb (or give back) the difference proportionally.
fn distribute_loads(base: [f32; 4], transfer: [f32; 4]) -> [f32; 4] {
    let target: f32 = base.iter().sum();
    let mut load = [0.0f32; 4];

    for ((slot, &base_load), &offset) in load.iter_mut().zip(base.iter()).zip(transfer.iter()) {
        *slot = (base_load + offset).max(0.0);
    }

    // A few fixed-point passes are enough to remove clamping error; the loop is
    // bounded so this stays deterministic and cheap.
    for _ in 0..4 {
        let sum: f32 = load.iter().sum();
        let residual = target - sum;
        if residual.abs() <= 1.0e-3 {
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

/// Signed longitudinal friction coefficient for a slip ratio.
///
/// The curve is linear up to [`OPTIMAL_SLIP`] (so below the limit the tire
/// delivers exactly the demanded force), peaks at 1.0 there, and then falls
/// towards [`SLIDE_GRIP_FRACTION`] as the tire slides.
fn longitudinal_grip_curve(slip_ratio: f32) -> f32 {
    let magnitude = slip_ratio.abs();
    let mu = if magnitude <= OPTIMAL_SLIP {
        magnitude
    } else {
        (1.0 - SLIDE_FALLOFF * (magnitude - OPTIMAL_SLIP).min(1.0)).max(SLIDE_GRIP_FRACTION)
    };
    if slip_ratio < 0.0 {
        -mu
    } else {
        mu
    }
}

/// Fraction of lateral grip left at a given longitudinal slip ratio.
///
/// A tire past its optimal slip is sliding, so it cannot generate much
/// cornering force. This is what makes a locked-wheel stop unsteerable while
/// ABS keeps the car controllable.
fn lateral_grip_scale(slip_ratio: f32) -> f32 {
    let excess = (slip_ratio.abs() - OPTIMAL_SLIP).clamp(0.0, 1.0);
    (1.0 - excess * 0.7).max(0.2)
}

/// Moves `current` towards `target` by at most `rate * dt` (exponential style).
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
    fn grip_curve_peaks_at_optimal_slip_then_falls() {
        assert!((longitudinal_grip_curve(OPTIMAL_SLIP) - 1.0).abs() < 1.0e-6);
        assert_eq!(longitudinal_grip_curve(0.0), 0.0);
        assert!(longitudinal_grip_curve(0.5) < 1.0);
        assert!(longitudinal_grip_curve(2.0) < longitudinal_grip_curve(OPTIMAL_SLIP));
        assert!(longitudinal_grip_curve(-2.0) < 0.0);
    }

    #[test]
    fn lateral_grip_falls_off_past_optimal_slip() {
        assert_eq!(lateral_grip_scale(0.5), 1.0);
        assert!(lateral_grip_scale(2.0) < lateral_grip_scale(OPTIMAL_SLIP));
    }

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
            assert!(
                w.load_transfer.abs() < 5.0,
                "{:?} load transfer at rest: {}",
                w.corner,
                w.load_transfer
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

    #[test]
    fn weight_transfer_conserves_total_and_shifts_to_outside_wheels() {
        let mut car = settled_car(HandlingConfig::default());
        let static_total = car.total_normal_load();
        let weight = car.handling.mass * 9.81;
        assert!(
            (static_total - weight).abs() < weight * 0.01,
            "wheels should carry the vehicle weight at rest: {static_total} vs {weight}"
        );

        // Braking from speed must load the front axle.
        car.linear_velocity = car.forward_vector() * 20.0;
        car.set_inputs(0.0, 1.0, false, 0.0);
        for _ in 0..30 {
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

        let front = car.wheels[0].normal_load + car.wheels[1].normal_load;
        let rear = car.wheels[2].normal_load + car.wheels[3].normal_load;
        assert!(
            front > rear,
            "braking should load the front axle: front={front}, rear={rear}"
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
        assert!(abs_max < 1.5, "ABS slip transient too high: {abs_max}");
        assert!(
            abs_distance < locked_distance,
            "ABS should stop shorter: abs={abs_distance}, locked={locked_distance}"
        );
    }

    #[test]
    fn abs_keeps_the_car_steerable_while_braking() {
        fn heading_change(abs_enabled: bool) -> f32 {
            let handling = HandlingConfig {
                brake_force: 40_000.0,
                ..Default::default()
            };
            let mut car = settled_car(handling);
            car.abs_enabled = abs_enabled;
            speed_up(&mut car, 180);

            let before = car.forward_vector();
            car.set_inputs(0.0, 1.0, false, 1.0);
            for _ in 0..45 {
                car.update(1.0 / 60.0, 0.0);
            }
            let after = car.forward_vector();
            (before.x * after.z - before.z * after.x).abs()
        }

        let locked = heading_change(false);
        let abs = heading_change(true);
        assert!(
            abs > locked,
            "ABS should preserve steering: abs={abs}, locked={locked}"
        );
    }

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

            let mut max_slip = 0.0f32;
            let mut saw_tc = false;
            for _ in 0..120 {
                car.update(1.0 / 60.0, 0.0);
                saw_tc |= car.traction_control_active;
                max_slip = max_slip.max(
                    car.wheels
                        .iter()
                        .filter(|w| w.is_driven)
                        .map(|w| w.slip_ratio.max(0.0))
                        .fold(0.0, f32::max),
                );
            }
            let final_slip = car
                .wheels
                .iter()
                .filter(|w| w.is_driven)
                .map(|w| w.slip_ratio.max(0.0))
                .fold(0.0, f32::max);
            (car.get_speed_kmh(), max_slip, final_slip, saw_tc)
        }

        let (no_tc_speed, no_tc_slip, _, _) = launch(false);
        let (tc_speed, tc_slip, tc_final_slip, saw_tc) = launch(true);

        assert!(saw_tc, "traction control never engaged during the launch");
        assert!(
            tc_slip < no_tc_slip,
            "TC should reduce wheelspin: tc={tc_slip}, no_tc={no_tc_slip}"
        );
        assert!(
            tc_final_slip < 1.2,
            "TC should settle near the optimal slip: {tc_final_slip}"
        );
        assert!(tc_speed > 5.0, "TC car should still accelerate: {tc_speed} km/h");
        assert!(no_tc_speed > 5.0);
    }

    #[test]
    fn traction_control_stays_idle_within_grip() {
        let mut car = settled_car(HandlingConfig::default());
        speed_up(&mut car, 60);
        assert!(!car.traction_control_active);
        assert!(car.wheels.iter().all(|w| !w.traction_control_active));
    }

    #[test]
    fn dt_is_clamped_and_non_finite_steps_are_ignored() {
        let mut car = settled_car(HandlingConfig::default());
        car.set_inputs(1.0, 0.0, false, 0.5);

        let before = car.position;
        car.update(f32::NAN, 0.0);
        assert_eq!(car.position, before, "a NaN dt must not move the car");

        for _ in 0..60 {
            car.update(1.0, 0.0); // absurd frame time, clamped internally
        }
        assert!(car.position.x.is_finite());
        assert!(car.position.y.is_finite());
        assert!(car.position.z.is_finite());
        assert!(car.linear_velocity.length().is_finite());
        assert!(car.angular_velocity.length().is_finite());
        assert!(car.wheels.iter().all(|w| w.normal_load.is_finite()));
    }
}
