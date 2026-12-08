//! Vehicles: the getaway SUV, pursuit cruisers and the train.
//!
//! Driving uses `ow_gameplay::FourWheelVehicle` for the sim, driven on the flat
//! street at y=0 (the level deliberately keeps the escape road level). Pursuit
//! cars use pure-pursuit along the getaway path; the train is a kinematic prop
//! that the mission script animates during the finale.

use ow_gameplay::handling::{DrivetrainType, FourWheelVehicle, HandlingConfig};
use ow_math::{Quat, Vec3, Vec4};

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
            self.vehicle.set_inputs(0.0, 1.0, true, 0.0);
            self.vehicle.update(dt, ground_y);
            return;
        }
        self.throttle = throttle;
        self.steer = steer;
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
        if decel > IMPACT_THRESHOLD {
            let severity = decel - IMPACT_THRESHOLD;
            self.health = (self.health - severity * 1.6).max(0.0);
            if self.health <= 0.0 {
                self.destroyed = true;
            }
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

        if self.health < self.max_health * 0.4 {
            self.smoke_timer += dt;
        }
    }

    pub fn damage(&mut self, amount: f32) {
        if self.destroyed {
            return;
        }
        self.health = (self.health - amount).max(0.0);
        if self.health <= 0.0 {
            self.destroyed = true;
        }
    }

    /// Camera / actor anchor: the driver's seat.
    pub fn driver_seat(&self) -> Vec3 {
        self.pos() + Vec3::new(0.0, 0.35, 0.0)
    }

    pub fn build(&self, out: &mut MeshBuf, assets: Option<&crate::assets::AssetLibrary>) {
        let p = self.pos();
        let tint = Vec4::new(1.0, 1.0, 1.0, 1.0);
        // The physics position is the chassis centre; the mesh origin is at the
        // wheel contact plane, so lift it by the ride height.
        let anchor = Vec3::new(p.x, 0.0, p.z);
        if let Some(lib) = assets {
            let model = lib.model(self.model);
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
