//! Camera rig: third-person on foot, aim shoulder, vehicle chase, scripted cutscene.
//!
//! All modes converge on a [`CameraView`] that the renderer consumes.

use ow_math::Vec3;

use crate::collision::{raycast_level, RayHit};
use crate::level::Level;
use crate::render::CameraView;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CameraMode {
    /// Scripted cinematic driven by a camera path.
    Cutscene,
    /// Over-the-shoulder exploration.
    ThirdPerson,
    /// Tight shoulder aim.
    Aim,
    /// Follow the getaway vehicle.
    Vehicle,
}

#[derive(Clone, Debug)]
pub struct CameraRig {
    pub mode: CameraMode,
    pub yaw: f32,
    pub pitch: f32,
    pub distance: f32,
    pub target_distance: f32,
    pub fov: f32,
    pub target_fov: f32,
    pub pos: Vec3,
    pub look: Vec3,
    /// Smoothed follow point (chest height of the subject).
    pub pivot: Vec3,
    /// Trauma-based screen shake, 0..1.
    pub shake: f32,
    pub shake_time: f32,
    /// Free-look offsets for cutscenes.
    pub cut_pos: Vec3,
    pub cut_look: Vec3,
}

impl Default for CameraRig {
    fn default() -> Self {
        Self {
            mode: CameraMode::ThirdPerson,
            yaw: 0.0,
            pitch: -0.12,
            distance: 4.2,
            target_distance: 4.2,
            fov: 62.0,
            target_fov: 62.0,
            pos: Vec3::new(0.0, 2.4, -4.0),
            look: Vec3::new(0.0, 1.4, 4.0),
            pivot: Vec3::new(0.0, 1.4, 6.0),
            shake: 0.0,
            shake_time: 0.0,
            cut_pos: Vec3::ZERO,
            cut_look: Vec3::ZERO,
        }
    }
}

impl CameraRig {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn add_shake(&mut self, amount: f32) {
        self.shake = (self.shake + amount).min(1.0);
    }

    /// Applies raw mouse look.
    pub fn apply_look(&mut self, dyaw: f32, dpitch: f32) {
        if self.mode == CameraMode::Cutscene {
            return;
        }
        self.yaw = (self.yaw + dyaw).rem_euclid(std::f32::consts::TAU);
        self.pitch = (self.pitch + dpitch).clamp(-1.15, 0.85);
    }

    pub fn set_mode(&mut self, mode: CameraMode) {
        if self.mode == mode {
            return;
        }
        self.mode = mode;
        match mode {
            CameraMode::Aim => {
                self.target_distance = 1.9;
                self.target_fov = 48.0;
            }
            CameraMode::ThirdPerson => {
                self.target_distance = 4.2;
                self.target_fov = 62.0;
            }
            CameraMode::Vehicle => {
                self.target_distance = 7.4;
                self.target_fov = 68.0;
            }
            CameraMode::Cutscene => {
                self.target_fov = 42.0;
            }
        }
    }

    /// Per-frame update for a ground subject at `feet` with `yaw` facing.
    pub fn update_follow(&mut self, dt: f32, level: &Level, feet: Vec3, subject_yaw: f32, speed: f32) {
        // Pivot follows the chest with a slight lag.
        let target_pivot = feet + Vec3::new(0.0, 1.42, 0.0);
        let k = (1.0 - (-14.0 * dt).exp()).clamp(0.0, 1.0);
        self.pivot = self.pivot.lerp(&target_pivot, k);

        // When aiming, bias the yaw toward the movement facing.
        if self.mode == CameraMode::Aim {
            let d = wrap_angle(subject_yaw - self.yaw);
            self.yaw += d * (1.0 - (-9.0 * dt).exp()).clamp(0.0, 1.0);
        }

        self.distance += (self.target_distance - self.distance) * (1.0 - (-8.0 * dt).exp()).clamp(0.0, 1.0);
        let fov_target = self.target_fov + (speed * 0.55).min(7.0);
        self.fov += (fov_target - self.fov) * (1.0 - (-6.0 * dt).exp()).clamp(0.0, 1.0);

        let (sy, cy) = (self.yaw.sin(), self.yaw.cos());
        let back = Vec3::new(-sy, 0.0, -cy);
        let height = 1.05 + self.pitch * -1.4;

        let desired = self.pivot + back * self.distance + Vec3::new(0.0, height, 0.0);

        // Obstacle clamp: pull the camera in front of any wall between pivot and eye.
        let to_cam = desired - self.pivot;
        let dist = to_cam.length();
        let dir = if dist > 1e-4 { to_cam / dist } else { back };
        let clipped = match raycast_level(level, self.pivot, dir, dist + 0.35) {
            Some(RayHit { t, .. }) => self.pivot + dir * (t - 0.32).max(0.45),
            None => desired,
        };

        // Smooth toward the clipped position, but snap inward to avoid clipping.
        let toward = clipped - self.pos;
        let follow = if toward.length() > 0.05 {
            1.0 - (-18.0 * dt).exp()
        } else {
            0.0
        };
        self.pos = self.pos + toward * follow.clamp(0.0, 1.0);
        if self.pos.y < feet.y + 0.35 {
            self.pos.y = feet.y + 0.35;
        }

        let look_dir = Vec3::new(sy, (self.pitch * 0.85).tan(), cy);
        self.look = self.pivot + look_dir * 12.0;

        self.apply_shake(dt);
    }

    /// Vehicle chase: lags behind the car heading, widens with speed.
    pub fn update_vehicle(&mut self, dt: f32, level: &Level, car_pos: Vec3, car_yaw: f32, speed: f32) {
        let target_pivot = car_pos + Vec3::new(0.0, 1.35, 0.0);
        let k = (1.0 - (-9.0 * dt).exp()).clamp(0.0, 1.0);
        self.pivot = self.pivot.lerp(&target_pivot, k);

        // Blend the rig yaw toward the car heading while driving.
        let target_yaw = car_yaw;
        let d = wrap_angle(target_yaw - self.yaw);
        let follow = if speed.abs() > 3.0 { 1.0 - (-3.2 * dt).exp() } else { 1.0 - (-1.2 * dt).exp() };
        self.yaw += d * follow.clamp(0.0, 1.0);

        let want = 6.4 + (speed.abs() * 0.075).min(2.4);
        self.distance += (want - self.distance) * (1.0 - (-5.0 * dt).exp()).clamp(0.0, 1.0);
        let want_fov = 62.0 + (speed.abs() * 0.55).min(14.0);
        self.fov += (want_fov - self.fov) * (1.0 - (-4.0 * dt).exp()).clamp(0.0, 1.0);

        let (sy, cy) = (self.yaw.sin(), self.yaw.cos());
        let back = Vec3::new(-sy, 0.0, -cy);
        let desired = self.pivot + back * self.distance + Vec3::new(0.0, 2.35, 0.0);

        let to_cam = desired - self.pivot;
        let dist = to_cam.length();
        let dir = if dist > 1e-4 { to_cam / dist } else { back };
        let clipped = match raycast_level(level, self.pivot, dir, dist + 0.4) {
            Some(RayHit { t, .. }) => self.pivot + dir * (t - 0.4).max(1.0),
            None => desired,
        };
        self.pos = self.pos + (clipped - self.pos) * (1.0 - (-12.0 * dt).exp()).clamp(0.0, 1.0);

        let look = self.pivot + Vec3::new(sy, -0.10, cy) * 14.0;
        self.look = look;

        self.apply_shake(dt);
    }

    /// Scripted camera: position/look driven externally.
    pub fn update_cutscene(&mut self, dt: f32, pos: Vec3, look: Vec3, fov: f32) {
        self.cut_pos = pos;
        self.cut_look = look;
        self.pos = self.pos.lerp(&pos, (1.0 - (-22.0 * dt).exp()).clamp(0.0, 1.0));
        self.look = self.look.lerp(&look, (1.0 - (-22.0 * dt).exp()).clamp(0.0, 1.0));
        self.fov += (fov - self.fov) * (1.0 - (-10.0 * dt).exp()).clamp(0.0, 1.0);
        self.pivot = self.look;
        self.apply_shake(dt);
    }

    fn apply_shake(&mut self, dt: f32) {
        if self.shake <= 0.0001 {
            return;
        }
        self.shake_time += dt;
        let t = self.shake_time;
        let decay = (-3.4 * dt).exp();
        self.shake *= decay;
        let amp = self.shake * self.shake * 0.16;
        let off = Vec3::new(
            (t * 47.0).sin() * amp,
            (t * 61.0).cos() * amp * 0.8,
            (t * 53.0).sin() * amp,
        );
        self.pos = self.pos + off;
        self.look = self.look + off * 0.55;
    }

    pub fn view(&self) -> CameraView {
        CameraView {
            pos: self.pos,
            look: self.look,
            fov_deg: self.fov,
        }
    }

    /// Forward vector (normalised) the player is aiming along.
    pub fn aim_dir(&self) -> Vec3 {
        let (sy, cy) = (self.yaw.sin(), self.yaw.cos());
        Vec3::new(sy * self.pitch.cos(), self.pitch.sin(), cy * self.pitch.cos()).normalize()
    }

    /// Yaw the player should face when moving (camera-relative).
    pub fn move_yaw(&self, forward: f32, right: f32) -> Option<f32> {
        if forward.abs() < 0.05 && right.abs() < 0.05 {
            return None;
        }
        let (sy, cy) = (self.yaw.sin(), self.yaw.cos());
        let wx = sy * forward + cy * right;
        let wz = cy * forward - sy * right;
        Some(wx.atan2(wz))
    }
}

pub fn wrap_angle(a: f32) -> f32 {
    let mut x = a;
    while x > std::f32::consts::PI {
        x -= std::f32::consts::TAU;
    }
    while x < -std::f32::consts::PI {
        x += std::f32::consts::TAU;
    }
    x
}
