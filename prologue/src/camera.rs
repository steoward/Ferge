//! Camera rig: third-person on foot, aim shoulder, vehicle chase, scripted cutscene.
//!
//! # Mode stack
//!
//! Every frame composes the camera bottom-up. A higher layer can only override
//! what the layers below already produced:
//!
//! 1. **Gameplay base** – [`CameraMode`] picks the tuning and
//!    [`CameraRig::update_follow`] / [`CameraRig::update_vehicle`] place the eye
//!    from the subject's yaw, pitch and follow distance.
//! 2. **FOV kick** – [`FovKick`] widens the field of view with speed, narrows it
//!    while aiming, eases both and clamps the result.
//! 3. **Cinematic override** – [`CameraMode::Cutscene`] via
//!    [`CameraRig::update_cutscene`] (the mission script pushes pose and FOV),
//!    or a [`CameraRail`] playing a level [`CameraPath`] via
//!    [`CameraRig::update_rail`]. The rail cross-fades in from, and back out to,
//!    the live gameplay pose, so layer 1 keeps running underneath it.
//! 4. **Look-at modifier** – [`LookAtBlend`] rotates the look direction toward a
//!    target point by a smoothed, configurable weight.
//! 5. **Trauma shake** – [`ShakeOffset`] adds a translational offset plus
//!    yaw/pitch jitter. Amplitude is `trauma²`, the noise is deterministic and
//!    trauma decays linearly.
//!
//! Call order per frame: one gameplay update ([`CameraRig::update_follow`],
//! [`CameraRig::update_vehicle`] or [`CameraRig::update_cutscene`]), optionally
//! [`CameraRig::update_rail`], then [`CameraRig::view`] – which applies layers 3
//! to 5.

use ow_math::Vec3;

use crate::collision::{raycast_level, RayHit};
use crate::level::{CameraPath, Level};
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

// ---------------------------------------------------------------------------
// Trauma shake
// ---------------------------------------------------------------------------

/// Peak translational shake at full trauma, in world units.
const SHAKE_TRANSLATION: f32 = 0.16;
/// Peak rotational shake at full trauma, in radians.
const SHAKE_ROTATION: f32 = 0.030;
/// Shake clock wraps here so long sessions keep float precision.
const SHAKE_TIME_WRAP: f32 = 1024.0;
/// Default linear trauma decay, trauma units per second.
const SHAKE_DECAY: f32 = 1.6;

/// Deterministic translational + rotational shake sampled from trauma.
///
/// The translation moves the whole eye (and therefore the look point with it);
/// the yaw/pitch rotate the look direction around the eye. Both scale with
/// `trauma²` and are recomputed from a hash-based value noise, so replaying the
/// same timesteps always produces the same shake.
#[derive(Clone, Copy, Debug)]
pub struct ShakeOffset {
    /// World-space translation applied to both the eye and the look point.
    pub translation: Vec3,
    /// Yaw rotation around world up, radians.
    pub yaw: f32,
    /// Pitch rotation around the view's right axis, radians.
    pub pitch: f32,
}

impl Default for ShakeOffset {
    fn default() -> Self {
        Self {
            translation: Vec3::ZERO,
            yaw: 0.0,
            pitch: 0.0,
        }
    }
}

// ---------------------------------------------------------------------------
// FOV kick
// ---------------------------------------------------------------------------

/// Speed/aim driven field-of-view kick, eased and clamped.
///
/// Widening grows with `speed * speed_gain`, saturates at `max_speed_kick` and is
/// smoothstepped. Aiming narrows the view by up to `aim_narrow` degrees, eased
/// by the aim weight. The final value is always clamped to
/// `min_fov..=max_fov`.
#[derive(Clone, Copy, Debug)]
pub struct FovKick {
    /// Degrees of widening per unit of speed.
    pub speed_gain: f32,
    /// Maximum speed widening, in degrees.
    pub max_speed_kick: f32,
    /// Degrees narrowed at full aim.
    pub aim_narrow: f32,
    /// Hard floor for the final FOV.
    pub min_fov: f32,
    /// Hard ceiling for the final FOV.
    pub max_fov: f32,
}

impl Default for FovKick {
    fn default() -> Self {
        Self {
            speed_gain: 0.55,
            max_speed_kick: 14.0,
            aim_narrow: 8.0,
            min_fov: 30.0,
            max_fov: 100.0,
        }
    }
}

impl FovKick {
    /// Applies the kick to `base`: `base + widened - narrowed`, clamped.
    ///
    /// `aim` is the aim weight in `0..=1`. Non-finite inputs are treated as
    /// zero (and a non-finite base falls back to 62°), so hostile data can
    /// never leak a NaN into the camera.
    pub fn apply(&self, base: f32, speed: f32, aim: f32) -> f32 {
        let base = if base.is_finite() { base } else { 62.0 };
        let speed = if speed.is_finite() { speed.abs() } else { 0.0 };
        let aim = if aim.is_finite() { aim.clamp(0.0, 1.0) } else { 0.0 };

        let gain = if self.speed_gain.is_finite() { self.speed_gain.max(0.0) } else { 0.0 };
        let max_kick = if self.max_speed_kick.is_finite() {
            self.max_speed_kick.max(0.0)
        } else {
            0.0
        };
        let widened = if max_kick > 0.0 {
            let u = (speed * gain / max_kick).clamp(0.0, 1.0);
            max_kick * smoothstep(u)
        } else {
            0.0
        };

        let narrow = if self.aim_narrow.is_finite() {
            self.aim_narrow.max(0.0)
        } else {
            0.0
        };
        let narrowed = narrow * smoothstep(aim);

        self.clamp(base + widened - narrowed)
    }

    /// Clamps an arbitrary FOV into the configured range.
    ///
    /// Non-finite input falls back to 62°, and an inverted range
    /// (`min_fov > max_fov`) is honoured as the interval between the two.
    pub fn clamp(&self, fov: f32) -> f32 {
        let (lo, hi) = self.limits();
        if fov.is_finite() {
            fov.clamp(lo, hi)
        } else {
            62.0_f32.clamp(lo, hi)
        }
    }

    fn limits(&self) -> (f32, f32) {
        let lo = if self.min_fov.is_finite() { self.min_fov } else { 30.0 };
        let hi = if self.max_fov.is_finite() { self.max_fov } else { 100.0 };
        if lo <= hi {
            (lo, hi)
        } else {
            (hi, lo)
        }
    }
}

// ---------------------------------------------------------------------------
// Look-at blending
// ---------------------------------------------------------------------------

/// Smooth aim-at-a-point modifier.
///
/// [`LookAtBlend::blend`] rotates the look direction toward [`target`] by
/// [`weight`], preserving the look distance. [`LookAtBlend::tick`] eases
/// `weight` toward `target_weight`, so enabling/disabling the aim is smooth.
///
/// [`target`]: LookAtBlend::target
/// [`weight`]: LookAtBlend::weight
#[derive(Clone, Copy, Debug)]
pub struct LookAtBlend {
    /// World-space point to aim at.
    pub target: Vec3,
    /// Smoothed weight applied by [`LookAtBlend::blend`], 0..=1.
    pub weight: f32,
    /// Weight the blend eases toward.
    pub target_weight: f32,
    /// Easing rate, per second.
    pub rate: f32,
    /// Whether a target is active (cleared or invalid targets are not).
    pub enabled: bool,
}

impl Default for LookAtBlend {
    fn default() -> Self {
        Self {
            target: Vec3::ZERO,
            weight: 0.0,
            target_weight: 0.0,
            rate: 8.0,
            enabled: false,
        }
    }
}

impl LookAtBlend {
    /// Rotates `look` (seen from `pos`) toward [`Self::target`] by the current
    /// weight, keeping the original look distance.
    ///
    /// Hostile inputs (non-finite target/pose, target on top of the eye, target
    /// exactly behind) leave `look` untouched instead of producing NaN.
    pub fn blend(&self, pos: Vec3, look: Vec3) -> Vec3 {
        let weight = if self.weight.is_finite() {
            self.weight.clamp(0.0, 1.0)
        } else {
            0.0
        };
        if weight <= 0.0 || !vec_finite(self.target) || !vec_finite(pos) || !vec_finite(look) {
            return look;
        }
        let offset = look - pos;
        let len = offset.length();
        if len <= 1e-5 || !len.is_finite() {
            return look;
        }
        let from = offset / len;
        let to = (self.target - pos).normalize();
        if to.length_squared() <= 1e-8 {
            // The target sits on the eye: there is no direction to aim at.
            return look;
        }
        let dot = from.dot(&to).clamp(-1.0, 1.0);
        let angle = dot.acos();
        if !angle.is_finite() || angle <= 1e-5 {
            return look;
        }
        let step = (angle * weight).clamp(0.0, angle);
        let axis = from.cross(to);
        let rotated = if axis.length_squared() <= 1e-12 {
            // Target is exactly behind the eye: any perpendicular axis is valid,
            // but refusing to spin is the deterministic choice.
            from
        } else {
            rotate_axis(from, axis.normalize(), step)
        };
        pos + rotated * len
    }

    /// Eases the applied weight toward the requested weight.
    pub fn tick(&mut self, dt: f32) {
        let dt = sanitize_dt(dt);
        let goal = if self.enabled && self.target_weight.is_finite() {
            self.target_weight.clamp(0.0, 1.0)
        } else {
            0.0
        };
        let rate = if self.rate.is_finite() { self.rate.max(0.0) } else { 0.0 };
        let k = (1.0 - (-rate * dt).exp()).clamp(0.0, 1.0);
        if !self.weight.is_finite() {
            self.weight = 0.0;
        }
        self.weight += (goal - self.weight) * k;
        self.weight = self.weight.clamp(0.0, 1.0);
        if goal == 0.0 && self.weight < 1e-3 {
            self.weight = 0.0;
        }
    }
}

// ---------------------------------------------------------------------------
// Cinematic rail
// ---------------------------------------------------------------------------

/// Default fade-in/out of a rail, in seconds.
const RAIL_BLEND_SECONDS: f32 = 0.6;
/// Rail clock cap, keeps f32 precision for very long sessions.
const RAIL_MAX_TIME: f32 = 1.0e6;

/// Easing applied to normalized rail progress.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ease {
    Linear,
    Smooth,
    In,
    Out,
}

impl Ease {
    /// Eases a normalized progress `0..=1`. Non-finite input maps to 0.
    pub fn apply(self, u: f32) -> f32 {
        let u = if u.is_finite() { u.clamp(0.0, 1.0) } else { 0.0 };
        match self {
            Ease::Linear => u,
            Ease::Smooth => smoothstep(u),
            Ease::In => u * u,
            Ease::Out => 1.0 - (1.0 - u) * (1.0 - u),
        }
    }
}

/// Playback state of a cinematic camera rail.
///
/// Created by [`CameraRig::play_rail`], advanced by [`CameraRig::update_rail`].
/// The rail samples a [`CameraPath`] and stores the result; [`CameraRig::view`]
/// blends it over the gameplay pose: it fades in over
/// [`blend_in`](Self::blend_in) seconds and, when not looping, fades back to the
/// live gameplay camera over [`blend_out`](Self::blend_out) seconds at the end.
#[derive(Clone, Debug)]
pub struct CameraRail {
    /// Name of the level camera path being played (informational).
    pub path_name: String,
    /// Playback length in seconds; `0` means "use the path's key span".
    pub duration: f32,
    /// Seconds into the current pass.
    pub elapsed: f32,
    /// Total seconds played, never wrapped (drives the fade-in across loops).
    pub played: f32,
    /// Restart after the path ends instead of returning to gameplay.
    pub looped: bool,
    /// Easing applied to normalized progress.
    pub ease: Ease,
    /// Seconds spent fading in from the gameplay camera.
    pub blend_in: f32,
    /// Seconds spent fading back to the gameplay camera at the end.
    pub blend_out: f32,
    /// Blend weight applied by [`CameraRig::view`], 0..=1.
    pub weight: f32,
    /// Sampled rail position, blended by [`CameraRig::view`].
    pub sample_pos: Vec3,
    /// Sampled rail look point, blended by [`CameraRig::view`].
    pub sample_look: Vec3,
    /// Sampled rail FOV, blended by [`CameraRig::view`].
    pub sample_fov: f32,
    /// `false` once playback finished or was cancelled.
    pub active: bool,
}

// ---------------------------------------------------------------------------
// Camera rig
// ---------------------------------------------------------------------------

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
    /// Trauma-based screen shake, 0..1. Feed it through [`CameraRig::add_shake`].
    pub shake: f32,
    pub shake_time: f32,
    /// Linear trauma decay, units per second.
    pub shake_decay: f32,
    /// Shake sampled for the current frame; applied by [`CameraRig::view`].
    pub shake_offset: ShakeOffset,
    /// Field-of-view kick tuning.
    pub fov_kick: FovKick,
    /// Smoothed look-at modifier, applied by [`CameraRig::view`].
    pub look_at: LookAtBlend,
    /// Active cinematic rail playback, advanced by [`CameraRig::update_rail`].
    pub rail: Option<CameraRail>,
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
            shake_decay: SHAKE_DECAY,
            shake_offset: ShakeOffset::default(),
            fov_kick: FovKick::default(),
            look_at: LookAtBlend::default(),
            rail: None,
            cut_pos: Vec3::ZERO,
            cut_look: Vec3::ZERO,
        }
    }
}

impl CameraRig {
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds trauma from an explosion, weapon recoil or damage hit.
    ///
    /// Trauma saturates at 1 and never goes negative; non-finite amounts are
    /// ignored. The visible shake is `trauma²`, so small hits stay subtle while
    /// big ones saturate.
    pub fn add_shake(&mut self, amount: f32) {
        if !amount.is_finite() || amount <= 0.0 {
            return;
        }
        let current = if self.shake.is_finite() {
            self.shake.clamp(0.0, 1.0)
        } else {
            0.0
        };
        self.shake = (current + amount).clamp(0.0, 1.0);
    }

    /// Current shake amplitude, `trauma²` in `0..=1`.
    pub fn shake_amplitude(&self) -> f32 {
        let trauma = if self.shake.is_finite() {
            self.shake.clamp(0.0, 1.0)
        } else {
            0.0
        };
        trauma * trauma
    }

    /// Requests a look-at blend toward `target` with `weight` in `0..=1`.
    ///
    /// A non-finite target is stored but never applied, and disables the blend.
    pub fn set_look_at(&mut self, target: Vec3, weight: f32) {
        self.look_at.target = target;
        self.look_at.target_weight = if weight.is_finite() {
            weight.clamp(0.0, 1.0)
        } else {
            0.0
        };
        self.look_at.enabled = self.look_at.target_weight > 0.0 && vec_finite(target);
    }

    /// Releases the look-at target; the weight eases back out.
    pub fn clear_look_at(&mut self) {
        self.look_at.enabled = false;
        self.look_at.target_weight = 0.0;
    }

    /// Starts cinematic rail playback of the level camera path named
    /// `path_name`.
    ///
    /// `duration` is the playback length in seconds (`0` uses the path's own
    /// key span), `looped` restarts it at the end and `ease` shapes normalized
    /// progress. The rail fades in over [`CameraRail::blend_in`] and, when not
    /// looping, back to the live gameplay camera over
    /// [`CameraRail::blend_out`]. Both can be tuned on the returned state via
    /// [`CameraRig::rail`].
    pub fn play_rail(&mut self, path_name: &str, duration: f32, looped: bool, ease: Ease) {
        self.rail = Some(CameraRail {
            path_name: path_name.to_string(),
            duration: if duration.is_finite() { duration.max(0.0) } else { 0.0 },
            elapsed: 0.0,
            played: 0.0,
            looped,
            ease,
            blend_in: RAIL_BLEND_SECONDS,
            blend_out: RAIL_BLEND_SECONDS,
            weight: 0.0,
            sample_pos: Vec3::ZERO,
            sample_look: Vec3::ZERO,
            sample_fov: 62.0,
            active: true,
        });
    }

    /// Cancels rail playback. The next gameplay update pulls the camera back.
    pub fn stop_rail(&mut self) {
        self.rail = None;
    }

    /// Advances rail playback by `dt` against `path`, sampling the pose that
    /// [`CameraRig::view`] blends over the gameplay camera.
    ///
    /// Returns `true` while the rail is still active. `path` usually comes from
    /// [`Level::camera_path`]; an empty path just ends the rail. Hostile input
    /// (NaN timestep, zero-length path, non-finite keys) never poisons the
    /// camera.
    pub fn update_rail(&mut self, dt: f32, path: &CameraPath) -> bool {
        let dt = sanitize_dt(dt);
        let Some(rail) = self.rail.as_mut() else {
            return false;
        };
        if !rail.active {
            return false;
        }
        let (Some(first), Some(last)) = (path.keys.first(), path.keys.last()) else {
            rail.active = false;
            rail.weight = 0.0;
            return false;
        };
        let span = if first.t.is_finite() && last.t.is_finite() {
            (last.t - first.t).max(0.0)
        } else {
            0.0
        };
        let duration = if rail.duration > 0.0 { rail.duration } else { span };

        if !rail.elapsed.is_finite() {
            rail.elapsed = 0.0;
        }
        if !rail.played.is_finite() {
            rail.played = 0.0;
        }
        rail.elapsed = (rail.elapsed + dt).min(RAIL_MAX_TIME);
        rail.played = (rail.played + dt).min(RAIL_MAX_TIME);

        let mut sample_t = first.t;
        let mut weight = 1.0_f32;
        if duration > 0.0 {
            if rail.looped {
                rail.elapsed = rail.elapsed.rem_euclid(duration);
            } else {
                rail.elapsed = rail.elapsed.min(duration);
            }
            let u = (rail.elapsed / duration).clamp(0.0, 1.0);
            sample_t = first.t + span * rail.ease.apply(u);

            let blend_in = rail.blend_in.max(0.0).min(duration);
            let blend_out = rail.blend_out.max(0.0).min((duration - blend_in).max(0.0));
            let fade_in = if blend_in > 1e-4 {
                (rail.played / blend_in).clamp(0.0, 1.0)
            } else {
                1.0
            };
            let fade_out = if !rail.looped && blend_out > 1e-4 {
                ((duration - rail.elapsed) / blend_out).clamp(0.0, 1.0)
            } else {
                1.0
            };
            weight = smoothstep(fade_in.min(fade_out));
            if !rail.looped && rail.elapsed >= duration {
                rail.active = false;
                // The rail is over: the last frame belongs to the gameplay
                // camera, even when the fade-out window was zero.
                weight = 0.0;
            }
        } else {
            // Degenerate path (single key or identical timestamps): hold it once.
            rail.active = false;
        }
        rail.weight = weight;
        let active = rail.active;

        let Some((rail_pos, rail_look, rail_fov)) = path.sample(sample_t) else {
            return active;
        };
        if weight <= 0.0 || !vec_finite(rail_pos) || !vec_finite(rail_look) || !rail_fov.is_finite() {
            if let Some(rail) = self.rail.as_mut() {
                rail.weight = 0.0;
            }
            return active;
        }
        let fov = self.fov_kick.clamp(rail_fov);
        if let Some(rail) = self.rail.as_mut() {
            rail.sample_pos = rail_pos;
            rail.sample_look = rail_look;
            rail.sample_fov = fov;
        }
        active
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
                // Neutral aim base; FovKick.aim_narrow brings it down to 48°.
                self.target_fov = 56.0;
            }
            CameraMode::ThirdPerson => {
                self.target_distance = 4.2;
                self.target_fov = 62.0;
            }
            CameraMode::Vehicle => {
                self.target_distance = 7.4;
                // Chase base; FovKick widens it with speed.
                self.target_fov = 62.0;
            }
            CameraMode::Cutscene => {
                self.target_fov = 42.0;
            }
        }
    }

    /// Per-frame update for a ground subject at `feet` with `yaw` facing.
    pub fn update_follow(&mut self, dt: f32, level: &Level, feet: Vec3, subject_yaw: f32, speed: f32) {
        let dt = sanitize_dt(dt);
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
        let aim = if self.mode == CameraMode::Aim { 1.0 } else { 0.0 };
        let fov_target = self.fov_kick.apply(self.target_fov, speed, aim);
        self.fov += (fov_target - self.fov) * (1.0 - (-6.0 * dt).exp()).clamp(0.0, 1.0);
        self.fov = self.fov_kick.clamp(self.fov);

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
        self.pos += toward * follow.clamp(0.0, 1.0);
        if self.pos.y < feet.y + 0.35 {
            self.pos.y = feet.y + 0.35;
        }

        let look_dir = Vec3::new(sy, (self.pitch * 0.85).tan(), cy);
        self.look = self.pivot + look_dir * 12.0;

        self.look_at.tick(dt);
        self.apply_shake(dt);
    }

    /// Vehicle chase: lags behind the car heading, widens with speed.
    pub fn update_vehicle(&mut self, dt: f32, level: &Level, car_pos: Vec3, car_yaw: f32, speed: f32) {
        let dt = sanitize_dt(dt);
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
        let want_fov = self.fov_kick.apply(self.target_fov, speed, 0.0);
        self.fov += (want_fov - self.fov) * (1.0 - (-4.0 * dt).exp()).clamp(0.0, 1.0);
        self.fov = self.fov_kick.clamp(self.fov);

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

        self.look_at.tick(dt);
        self.apply_shake(dt);
    }

    /// Scripted camera: position/look driven externally.
    pub fn update_cutscene(&mut self, dt: f32, pos: Vec3, look: Vec3, fov: f32) {
        let dt = sanitize_dt(dt);
        let k = (1.0 - (-22.0 * dt).exp()).clamp(0.0, 1.0);
        if vec_finite(pos) {
            self.cut_pos = pos;
            self.pos = self.pos.lerp(&pos, k);
        }
        if vec_finite(look) {
            self.cut_look = look;
            self.look = self.look.lerp(&look, k);
        }
        if fov.is_finite() {
            let fov = self.fov_kick.clamp(fov);
            self.fov += (fov - self.fov) * (1.0 - (-10.0 * dt).exp()).clamp(0.0, 1.0);
            self.fov = self.fov_kick.clamp(self.fov);
        }
        self.pivot = self.look;
        self.look_at.tick(dt);
        self.apply_shake(dt);
    }

    /// Decays trauma and resamples the deterministic shake offset.
    ///
    /// The offset is stored, not baked into [`CameraRig::pos`]; [`CameraRig::view`]
    /// applies it so the rig's own pose stays clean for gameplay logic.
    fn apply_shake(&mut self, dt: f32) {
        let dt = sanitize_dt(dt);
        if !self.shake.is_finite() {
            self.shake = 0.0;
        }
        let decay = if self.shake_decay.is_finite() {
            self.shake_decay.max(0.0)
        } else {
            0.0
        };
        self.shake = (self.shake - decay * dt).clamp(0.0, 1.0);
        if self.shake <= 1e-4 {
            self.shake = 0.0;
            self.shake_offset = ShakeOffset::default();
            return;
        }
        self.shake_time = (self.shake_time + dt).rem_euclid(SHAKE_TIME_WRAP);
        if !self.shake_time.is_finite() {
            self.shake_time = 0.0;
        }
        let t = self.shake_time;
        let amp = self.shake * self.shake;
        self.shake_offset = ShakeOffset {
            translation: Vec3::new(
                shake_noise(t * 47.0, 1),
                shake_noise(t * 61.0, 2) * 0.8,
                shake_noise(t * 53.0, 3),
            ) * (SHAKE_TRANSLATION * amp),
            yaw: shake_noise(t * 31.0, 4) * SHAKE_ROTATION * amp,
            pitch: shake_noise(t * 37.0, 5) * SHAKE_ROTATION * amp * 0.7,
        };
    }

    pub fn view(&self) -> CameraView {
        // Layer 3: cinematic rail override.
        let mut pos = self.pos;
        let mut look = self.look;
        let mut fov = self.fov;
        if let Some(rail) = &self.rail {
            let weight = if rail.weight.is_finite() {
                rail.weight.clamp(0.0, 1.0)
            } else {
                0.0
            };
            if weight > 0.0
                && vec_finite(rail.sample_pos)
                && vec_finite(rail.sample_look)
                && rail.sample_fov.is_finite()
            {
                pos = pos.lerp(&rail.sample_pos, weight);
                look = look.lerp(&rail.sample_look, weight);
                fov += (rail.sample_fov - fov) * weight;
            }
        }
        // Layer 4: look-at rotates the current look direction.
        let aimed = self.look_at.blend(pos, look);
        // Layer 5: trauma shake translates the eye and rotates the look.
        let eye = pos + self.shake_offset.translation;
        let shaken = self.shaken_look(pos, aimed) + self.shake_offset.translation;
        CameraView {
            pos: eye,
            look: shaken,
            fov_deg: fov,
        }
    }

    /// Rotates `look` around `eye` by the shake yaw/pitch, keeping its length.
    fn shaken_look(&self, eye: Vec3, look: Vec3) -> Vec3 {
        let offset = look - eye;
        let len = offset.length();
        if len <= 1e-6 || !len.is_finite() {
            return look;
        }
        let mut dir = offset / len;
        let yaw = self.shake_offset.yaw;
        if yaw.is_finite() && yaw.abs() > 1e-6 {
            dir = rotate_axis(dir, Vec3::UP, yaw);
        }
        let pitch = self.shake_offset.pitch;
        if pitch.is_finite() && pitch.abs() > 1e-6 {
            let right = dir.cross(Vec3::UP);
            let axis = if right.length_squared() > 1e-8 {
                right.normalize()
            } else {
                Vec3::RIGHT
            };
            dir = rotate_axis(dir, axis, pitch);
        }
        eye + dir * len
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

/// Rotates `v` around the unit `axis` by `angle` (Rodrigues' formula).
fn rotate_axis(v: Vec3, axis: Vec3, angle: f32) -> Vec3 {
    let (s, c) = angle.sin_cos();
    v * c + axis.cross(v) * s + axis * (axis.dot(&v) * (1.0 - c))
}

fn smoothstep(u: f32) -> f32 {
    let u = if u.is_finite() { u.clamp(0.0, 1.0) } else { 0.0 };
    u * u * (3.0 - 2.0 * u)
}

/// Clamps a frame timestep: non-finite or negative steps become zero, and
/// absurd steps are capped so exponential smoothing and noise stay finite.
fn sanitize_dt(dt: f32) -> f32 {
    if dt.is_finite() {
        dt.clamp(0.0, 1.0)
    } else {
        0.0
    }
}

fn vec_finite(v: Vec3) -> bool {
    v.x.is_finite() && v.y.is_finite() && v.z.is_finite()
}

/// Deterministic 1-D value noise in `-1..=1`, smoothstep-interpolated.
fn shake_noise(x: f32, seed: u32) -> f32 {
    if !x.is_finite() {
        return 0.0;
    }
    let i = x.floor();
    let f = x - i;
    let u = f * f * (3.0 - 2.0 * f);
    let a = hash_unit(i as i32, seed);
    let b = hash_unit(i as i32 + 1, seed);
    a + (b - a) * u
}

/// Integer hash mapped to `-1..=1`.
fn hash_unit(n: i32, seed: u32) -> f32 {
    let mut h = (n as u32).wrapping_mul(0x9E37_79B9) ^ seed.wrapping_mul(0x85EB_CA6B);
    h ^= h >> 16;
    h = h.wrapping_mul(0x7FEB_352D);
    h ^= h >> 15;
    h = h.wrapping_mul(0x846C_A68B);
    h ^= h >> 16;
    (h as f32 / u32::MAX as f32) * 2.0 - 1.0
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::level::CameraKey;

    fn path(keys: Vec<(f32, Vec3, Vec3, f32)>) -> CameraPath {
        CameraPath {
            name: "test".into(),
            keys: keys
                .into_iter()
                .map(|(t, pos, look, fov)| CameraKey { t, pos, look, fov })
                .collect(),
        }
    }

    fn two_key_path() -> CameraPath {
        path(vec![
            (0.0, Vec3::new(0.0, 1.0, 0.0), Vec3::new(0.0, 1.0, 10.0), 40.0),
            (10.0, Vec3::new(10.0, 5.0, 0.0), Vec3::new(10.0, 5.0, 10.0), 60.0),
        ])
    }

    fn camera() -> CameraRig {
        let mut c = CameraRig::new();
        c.pos = Vec3::new(0.0, 3.0, -8.0);
        c.look = Vec3::new(0.0, 2.0, 4.0);
        c.fov = 62.0;
        c
    }

    fn rail_without_blend(c: &mut CameraRig, ease: Ease, looped: bool) {
        c.play_rail("test", 1.0, looped, ease);
        let rail = c.rail.as_mut().unwrap();
        rail.blend_in = 0.0;
        rail.blend_out = 0.0;
    }

    fn assert_finite(v: &CameraView) {
        assert!(v.pos.x.is_finite() && v.pos.y.is_finite() && v.pos.z.is_finite());
        assert!(v.look.x.is_finite() && v.look.y.is_finite() && v.look.z.is_finite());
        assert!(v.fov_deg.is_finite());
    }

    // -- Trauma shake ------------------------------------------------------

    #[test]
    fn trauma_is_clamped_and_negative_is_ignored() {
        let mut c = CameraRig::new();
        c.add_shake(0.7);
        assert!((c.shake - 0.7).abs() < 1e-6);
        c.add_shake(1.0);
        assert_eq!(c.shake, 1.0);
        c.add_shake(-3.0);
        assert_eq!(c.shake, 1.0);
        c.add_shake(f32::NAN);
        assert_eq!(c.shake, 1.0);
        c.add_shake(f32::INFINITY);
        assert_eq!(c.shake, 1.0);
    }

    #[test]
    fn trauma_decays_linearly_to_zero() {
        let mut c = CameraRig::new();
        c.add_shake(1.0);
        c.apply_shake(0.25);
        assert!((c.shake - (1.0 - c.shake_decay * 0.25)).abs() < 1e-6);
        c.apply_shake(10.0);
        assert_eq!(c.shake, 0.0);
        assert_eq!(c.shake_offset.translation, Vec3::ZERO);
        assert_eq!(c.shake_offset.yaw, 0.0);
        assert_eq!(c.shake_offset.pitch, 0.0);
    }

    #[test]
    fn shake_amplitude_is_trauma_squared() {
        let mut c = CameraRig::new();
        c.add_shake(0.5);
        assert!((c.shake_amplitude() - 0.25).abs() < 1e-6);
        c.add_shake(0.5);
        assert!((c.shake_amplitude() - 1.0).abs() < 1e-6);

        // The sampled offset scales with trauma², so half trauma is a quarter offset.
        let mut half = CameraRig::new();
        half.shake = 0.5;
        half.shake_time = 0.37;
        let mut full = CameraRig::new();
        full.shake = 1.0;
        full.shake_time = 0.37;
        half.apply_shake(0.0);
        full.apply_shake(0.0);
        let ratio = full.shake_offset.translation.length() / half.shake_offset.translation.length();
        assert!((ratio - 4.0).abs() < 1e-3, "ratio {ratio}");
    }

    #[test]
    fn shake_is_deterministic() {
        let mut a = CameraRig::new();
        let mut b = CameraRig::new();
        a.add_shake(0.8);
        b.add_shake(0.8);
        for _ in 0..10 {
            a.apply_shake(1.0 / 60.0);
            b.apply_shake(1.0 / 60.0);
        }
        assert_eq!(a.shake_offset.translation, b.shake_offset.translation);
        assert_eq!(a.shake_offset.yaw, b.shake_offset.yaw);
        assert_eq!(a.shake_offset.pitch, b.shake_offset.pitch);
    }

    #[test]
    fn shake_separates_translation_and_rotation() {
        let mut c = camera();
        c.add_shake(1.0);
        c.apply_shake(1.0 / 60.0);
        assert!(c.shake_offset.translation.length() > 0.0);
        assert!(c.shake_offset.yaw.abs() + c.shake_offset.pitch.abs() > 0.0);

        let base_pos = c.pos;
        let base_dir = (c.look - c.pos).normalize();
        let base_len = (c.look - c.pos).length();
        let view = c.view();
        assert_eq!(c.pos, base_pos, "shake must not mutate the rig pose");
        assert!((view.pos - base_pos).length() > 0.0);
        let shaken_dir = (view.look - view.pos).normalize();
        assert!((shaken_dir - base_dir).length() > 1e-4);
        assert!(((view.look - view.pos).length() - base_len).abs() < 1e-3);
    }

    #[test]
    fn hostile_shake_inputs_stay_finite() {
        let mut c = CameraRig::new();
        c.add_shake(f32::NAN);
        c.add_shake(f32::INFINITY);
        c.add_shake(-1.0);
        c.apply_shake(f32::NAN);
        c.apply_shake(f32::INFINITY);
        c.apply_shake(f32::MAX);
        c.apply_shake(-5.0);
        assert!(c.shake.is_finite());
        assert!((0.0..=1.0).contains(&c.shake));
        assert!(c.shake_offset.translation.length().is_finite());
        assert!(c.shake_offset.yaw.is_finite() && c.shake_offset.pitch.is_finite());
        assert_finite(&c.view());
    }

    // -- FOV kick ----------------------------------------------------------

    #[test]
    fn fov_kick_widens_with_speed_and_clamps() {
        let kick = FovKick::default();
        assert!((kick.apply(62.0, 0.0, 0.0) - 62.0).abs() < 1e-6);
        let fast = kick.apply(62.0, 10_000.0, 0.0);
        assert!((fast - (62.0 + kick.max_speed_kick)).abs() < 1e-6);
        assert!(fast <= kick.max_fov);
        assert!((kick.apply(62.0, -10.0, 0.0) - kick.apply(62.0, 10.0, 0.0)).abs() < 1e-6);
        assert!((kick.apply(62.0, f32::NAN, 0.0) - 62.0).abs() < 1e-6);
    }

    #[test]
    fn fov_kick_narrows_on_aim_and_respects_floor() {
        let kick = FovKick::default();
        let aimed = kick.apply(62.0, 0.0, 1.0);
        assert!((aimed - (62.0 - kick.aim_narrow)).abs() < 1e-6);
        // The floor wins over narrowing.
        assert!((kick.apply(31.0, 0.0, 1.0) - kick.min_fov).abs() < 1e-6);
        // Quarter aim is eased (smoothstep), so it narrows less than linearly.
        let quarter = kick.apply(62.0, 0.0, 0.25);
        assert!(quarter > 62.0 - kick.aim_narrow * 0.25);
        assert!(quarter < 62.0);
    }

    #[test]
    fn fov_kick_speed_is_eased() {
        let kick = FovKick::default();
        // A speed that would produce a quarter of the maximum kick linearly.
        let speed = kick.max_speed_kick / (4.0 * kick.speed_gain);
        let eased = kick.apply(62.0, speed, 0.0) - 62.0;
        let linear = kick.max_speed_kick / 4.0;
        assert!(eased > 0.0);
        assert!(eased < linear, "eased {eased} should lag linear {linear}");
    }

    #[test]
    fn fov_kick_hostile_config_stays_finite() {
        let kick = FovKick {
            speed_gain: f32::NAN,
            max_speed_kick: f32::NAN,
            aim_narrow: f32::NAN,
            min_fov: f32::NAN,
            max_fov: f32::NAN,
        };
        assert!(kick.apply(f32::NAN, f32::NAN, f32::NAN).is_finite());

        let inverted = FovKick {
            min_fov: 120.0,
            max_fov: 20.0,
            ..FovKick::default()
        };
        let fov = inverted.apply(62.0, 0.0, 0.0);
        assert!(fov.is_finite());
        assert!((20.0..=120.0).contains(&fov));
    }

    // -- Cinematic rail ----------------------------------------------------

    #[test]
    fn rail_hits_endpoints_and_interpolates() {
        let p = two_key_path();
        let mut c = camera();
        let gameplay = (c.pos, c.look);
        rail_without_blend(&mut c, Ease::Linear, false);

        assert!(c.update_rail(0.0, &p));
        assert!((c.view().pos - Vec3::new(0.0, 1.0, 0.0)).length() < 1e-5);

        assert!(c.update_rail(0.5, &p));
        let expected = p.sample(5.0).unwrap();
        assert!((c.view().pos - expected.0).length() < 1e-5);
        assert!((c.view().look - expected.1).length() < 1e-5);

        assert!(!c.update_rail(0.5, &p));
        assert!((c.view().pos - gameplay.0).length() < 1e-5);
        assert!((c.view().look - gameplay.1).length() < 1e-5);
    }

    #[test]
    fn rail_blends_in_and_out() {
        let p = two_key_path();
        let mut c = camera();
        let gameplay = c.pos;
        c.play_rail("test", 1.0, false, Ease::Linear);
        {
            let rail = c.rail.as_mut().unwrap();
            rail.blend_in = 0.25;
            rail.blend_out = 0.25;
        }
        c.update_rail(0.125, &p);
        // Halfway through the fade-in: smoothstep(0.5) = 0.5.
        assert!((c.rail.as_ref().unwrap().weight - 0.5).abs() < 1e-5);
        assert!((c.view().pos - gameplay).length() > 1e-4);

        c.update_rail(0.375, &p); // elapsed 0.5, fully blended
        assert!((c.rail.as_ref().unwrap().weight - 1.0).abs() < 1e-5);

        c.update_rail(0.375, &p); // elapsed 0.875, halfway through the fade-out
        assert!((c.rail.as_ref().unwrap().weight - 0.5).abs() < 1e-5);

        c.update_rail(0.125, &p); // elapsed 1.0, finished
        assert!(!c.rail.as_ref().unwrap().active);
    }

    #[test]
    fn rail_loops_until_stopped() {
        let p = two_key_path();
        let mut c = camera();
        c.play_rail("test", 0.5, true, Ease::Linear);
        assert!(c.update_rail(0.6, &p));
        let rail = c.rail.as_ref().unwrap();
        assert!(rail.active);
        assert!((rail.elapsed - 0.1).abs() < 1e-5);
        c.stop_rail();
        assert!(c.rail.is_none());
    }

    #[test]
    fn rail_ease_shapes_progress() {
        let p = two_key_path();
        let mut linear = camera();
        rail_without_blend(&mut linear, Ease::Linear, false);
        linear.update_rail(0.5, &p);

        let mut ease_in = camera();
        rail_without_blend(&mut ease_in, Ease::In, false);
        ease_in.update_rail(0.5, &p);

        let linear_key = p.sample(5.0).unwrap();
        let eased_key = p.sample(2.5).unwrap();
        assert!((linear.view().pos - linear_key.0).length() < 1e-5);
        assert!((ease_in.view().pos - eased_key.0).length() < 1e-5);
        assert!((ease_in.view().pos - linear.view().pos).length() > 1.0);
    }

    #[test]
    fn rail_zero_length_path_stays_finite() {
        let p = path(vec![(
            4.0,
            Vec3::new(1.0, 2.0, 3.0),
            Vec3::new(1.0, 2.0, 4.0),
            50.0,
        )]);
        let mut c = camera();
        c.play_rail("hold", 0.0, false, Ease::Smooth);
        c.update_rail(f32::MAX, &p);
        assert_finite(&c.view());

        let empty = CameraPath {
            name: "empty".into(),
            keys: Vec::new(),
        };
        let before = c.pos;
        c.play_rail("empty", 1.0, false, Ease::Linear);
        assert!(!c.update_rail(0.1, &empty));
        assert_eq!(c.pos, before);
    }

    #[test]
    fn rail_nan_keys_do_not_poison_the_camera() {
        let p = path(vec![
            (
                0.0,
                Vec3::new(f32::NAN, 0.0, 0.0),
                Vec3::new(0.0, 0.0, f32::NAN),
                f32::NAN,
            ),
            (
                1.0,
                Vec3::new(0.0, 1.0, 0.0),
                Vec3::new(0.0, 1.0, 1.0),
                45.0,
            ),
        ]);
        let mut c = camera();
        c.play_rail("nan", 1.0, false, Ease::Linear);
        c.update_rail(0.25, &p);
        assert_finite(&c.view());
    }

    // -- Look-at blending --------------------------------------------------

    #[test]
    fn look_at_half_weight_rotates_half_way() {
        let blend = LookAtBlend {
            target: Vec3::new(10.0, 0.0, 0.0),
            weight: 0.5,
            enabled: true,
            ..LookAtBlend::default()
        };
        let pos = Vec3::ZERO;
        let look = Vec3::new(0.0, 0.0, 10.0);
        let out = blend.blend(pos, look);
        let from = (look - pos).normalize();
        let to = (blend.target - pos).normalize();
        let dir = (out - pos).normalize();
        assert!((from.dot(&dir).acos() - std::f32::consts::FRAC_PI_4).abs() < 1e-4);
        assert!((to.dot(&dir).acos() - std::f32::consts::FRAC_PI_4).abs() < 1e-4);
        assert!(((out - pos).length() - 10.0).abs() < 1e-4);
    }

    #[test]
    fn look_at_full_weight_aims_at_target() {
        let blend = LookAtBlend {
            target: Vec3::new(3.0, 4.0, 5.0),
            weight: 1.0,
            enabled: true,
            ..LookAtBlend::default()
        };
        let pos = Vec3::new(1.0, 1.0, 1.0);
        let look = pos + Vec3::new(0.0, 0.0, 10.0);
        let out = blend.blend(pos, look);
        let dir = (out - pos).normalize();
        let to = (blend.target - pos).normalize();
        assert!((dir - to).length() < 1e-4);
    }

    #[test]
    fn look_at_zero_weight_keeps_look() {
        let blend = LookAtBlend {
            target: Vec3::new(3.0, 4.0, 5.0),
            weight: 0.0,
            enabled: true,
            ..LookAtBlend::default()
        };
        let look = Vec3::new(1.0, 2.0, 3.0);
        assert_eq!(blend.blend(Vec3::ZERO, look), look);
    }

    #[test]
    fn look_at_weight_smooths_toward_request() {
        let mut c = camera();
        c.set_look_at(Vec3::new(0.0, 1.0, 100.0), 1.0);
        c.look_at.tick(0.05);
        assert!(c.look_at.weight > 0.0 && c.look_at.weight < 1.0);
        for _ in 0..100 {
            c.look_at.tick(0.05);
        }
        assert!((c.look_at.weight - 1.0).abs() < 1e-3);
        c.clear_look_at();
        for _ in 0..100 {
            c.look_at.tick(0.05);
        }
        assert!(c.look_at.weight < 1e-3);
    }

    #[test]
    fn view_applies_look_at_blend() {
        let mut c = camera();
        c.set_look_at(Vec3::new(100.0, c.pos.y, c.pos.z), 1.0);
        c.look_at.weight = 1.0;
        let v = c.view();
        let to = (c.look_at.target - c.pos).normalize();
        let dir = (v.look - v.pos).normalize();
        assert!((dir - to).length() < 1e-4);
    }

    #[test]
    fn look_at_nan_target_is_ignored() {
        let mut c = camera();
        let base = c.look;
        c.set_look_at(Vec3::new(f32::NAN, 0.0, 0.0), 1.0);
        assert!(!c.look_at.enabled);
        c.look_at.weight = 1.0;
        assert_finite(&c.view());
        assert_eq!(c.view().look, base);
    }

    // -- Hostile timesteps -------------------------------------------------

    #[test]
    fn huge_and_nan_dt_keep_the_camera_finite() {
        let p = two_key_path();
        let mut c = camera();
        c.add_shake(1.0);
        c.set_look_at(Vec3::new(0.0, 1.0, 50.0), 1.0);
        c.play_rail("test", 1.0, false, Ease::Smooth);
        c.update_cutscene(
            f32::MAX,
            Vec3::new(1.0, 2.0, 3.0),
            Vec3::new(1.0, 2.0, 20.0),
            50.0,
        );
        c.update_rail(f32::MAX, &p);
        c.apply_shake(f32::MAX);
        assert_finite(&c.view());

        c.update_cutscene(
            f32::NAN,
            Vec3::new(f32::NAN, f32::NAN, f32::NAN),
            Vec3::new(f32::NAN, f32::NAN, f32::NAN),
            f32::NAN,
        );
        c.update_rail(f32::NAN, &p);
        c.apply_shake(f32::NAN);
        assert_finite(&c.view());
    }
}
