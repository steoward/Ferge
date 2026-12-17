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
/// Shake clock wraps here. The noise is periodic over the wrap, so there is no
/// seam, and the value stays small enough to keep float precision.
const SHAKE_TIME_WRAP: f32 = 1024.0;
/// Default linear trauma decay, trauma units per second.
const SHAKE_DECAY: f32 = 1.6;

/// Deterministic translational + rotational shake sampled from trauma.
///
/// The translation moves the whole eye (and therefore the look point with it);
/// the yaw/pitch rotate the look direction around the eye. Both scale with
/// `trauma²` and are recomputed from a hash-based value noise, so replaying the
/// same timesteps *and the same trauma events* always produces the same shake.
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
    ///
    /// [`CameraMode::Aim`] derives its base FOV as `48° + aim_narrow` in
    /// [`CameraRig::set_mode`], so the steady-state aim FOV stays 48° when this
    /// is tuned.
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
        // Keep the envelope projectable even for hostile configs: 0° collapses
        // the frustum and ≥180° flips or diverges the projection matrix.
        const MIN: f32 = 1.0;
        const MAX: f32 = 179.0;
        let lo = if self.min_fov.is_finite() { self.min_fov } else { 30.0 }.clamp(MIN, MAX);
        let hi = if self.max_fov.is_finite() { self.max_fov } else { 100.0 }.clamp(MIN, MAX);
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

/// Default easing rate of the look-at weight, per second.
const LOOK_AT_RATE: f32 = 8.0;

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
            rate: LOOK_AT_RATE,
            enabled: false,
        }
    }
}

impl LookAtBlend {
    /// Rotates `look` (seen from `pos`) toward [`Self::target`] by the current
    /// weight, keeping the original look distance.
    ///
    /// Only applies while [`Self::enabled`]. Hostile inputs (non-finite
    /// target/pose, target on top of the eye) leave `look` untouched instead of
    /// producing NaN, and the result is kept away from straight up/down so the
    /// renderer's look-at basis cannot collapse.
    pub fn blend(&self, pos: Vec3, look: Vec3) -> Vec3 {
        let weight = if self.weight.is_finite() {
            self.weight.clamp(0.0, 1.0)
        } else {
            0.0
        };
        if !self.enabled
            || weight <= 0.0
            || !vec_finite(self.target)
            || !vec_finite(pos)
            || !vec_finite(look)
        {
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
        let axis = if axis.length_squared() > 1e-12 {
            axis.normalize()
        } else {
            // Antipode: every perpendicular axis is equally valid, so pick one
            // deterministically instead of refusing to rotate.
            let hint = if from.cross(Vec3::UP).length_squared() > 1e-8 {
                from.cross(Vec3::UP)
            } else {
                from.cross(Vec3::RIGHT)
            };
            if hint.length_squared() > 1e-8 {
                hint.normalize()
            } else {
                Vec3::RIGHT
            }
        };
        let rotated = safe_view_dir(rotate_axis(from, axis, step), from);
        pos + rotated * len
    }

    /// Eases the applied weight toward the requested weight.
    ///
    /// A non-finite [`rate`](Self::rate) falls back to the default instead of
    /// freezing the weight.
    pub fn tick(&mut self, dt: f32) {
        let dt = sanitize_dt(dt);
        let goal = if self.enabled && self.target_weight.is_finite() {
            self.target_weight.clamp(0.0, 1.0)
        } else {
            0.0
        };
        let rate = if self.rate.is_finite() {
            self.rate.max(0.0)
        } else {
            LOOK_AT_RATE
        };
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
/// The mission drives one for each scripted camera beat (cold open, police
/// arrival, train finale), so this is a production layer, not a library-only
/// API.
/// The rail samples a [`CameraPath`] and stores the result; [`CameraRig::view`]
/// blends it over the gameplay pose: it fades in over
/// [`blend_in`](Self::blend_in) seconds and, when not looping, fades back to the
/// live gameplay camera over [`blend_out`](Self::blend_out) seconds at the end.
#[derive(Clone, Debug)]
pub struct CameraRail {
    /// Name of the level camera path being played. `update_rail` refuses a
    /// path with a different non-empty name, so a swapped path cannot silently
    /// reinterpret the timeline.
    pub path_name: String,
    /// Playback length in seconds; `0` means "use the path's key span".
    pub duration: f32,
    /// Seconds into the current pass.
    pub elapsed: f32,
    /// Total seconds played, never wrapped (drives the fade-in across loops).
    pub played: f32,
    /// Restart after the path ends instead of returning to gameplay.
    ///
    /// Looping cross-fades into the first key over the last
    /// [`blend_out`](Self::blend_out) seconds of each pass, so authored paths
    /// do not have to be closed loops (though a closed loop keeps velocity).
    pub looped: bool,
    /// Easing applied to normalized progress.
    ///
    /// This is composed on top of [`CameraPath::sample`], which already
    /// smoothsteps between keys: `Ease::Linear` still decelerates into every
    /// key, and `Ease::Smooth` compounds two smoothsteps.
    pub ease: Ease,
    /// Seconds spent fading in from the gameplay camera.
    pub blend_in: f32,
    /// Seconds spent fading back to the gameplay camera at the end.
    ///
    /// Scaled down together with [`blend_in`](Self::blend_in) when the rail is
    /// shorter than their sum, so a short rail still reaches full weight.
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
    /// Release fade state: `(weight when the release started, seconds
    /// elapsed)`. `None` while the rail plays normally; `Some` once
    /// [`CameraRig::release_rail`] started fading it back to gameplay.
    pub release: Option<(f32, f32)>,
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

    /// Clears transient camera effects so a checkpoint restart cannot leak a
    /// cinematic, look-at or shake into the new spawn.
    ///
    /// Call this from the restart path in addition to [`CameraMode`] changes.
    pub fn reset_effects(&mut self) {
        self.shake = 0.0;
        self.shake_time = 0.0;
        self.shake_offset = ShakeOffset::default();
        self.look_at = LookAtBlend::default();
        self.rail = None;
        self.cut_pos = Vec3::ZERO;
        self.cut_look = Vec3::ZERO;
        self.fov = self.fov_kick.clamp(self.target_fov);
    }

    /// Restores non-finite pose/effect fields to safe defaults.
    ///
    /// One hostile frame must not brick the camera forever: `lerp` from a NaN
    /// never recovers on its own, so every update repairs the pose first.
    fn repair_pose(&mut self) {
        if !self.yaw.is_finite() {
            self.yaw = 0.0;
        }
        if !self.pitch.is_finite() {
            self.pitch = -0.12;
        }
        if !self.distance.is_finite() {
            self.distance = 4.2;
        }
        if !self.target_distance.is_finite() {
            self.target_distance = 4.2;
        }
        if !self.fov.is_finite() {
            self.fov = 62.0;
        }
        if !self.target_fov.is_finite() {
            self.target_fov = 62.0;
        }
        if !vec_finite(self.pos) {
            self.pos = Vec3::new(0.0, 2.4, -4.0);
        }
        if !vec_finite(self.look) {
            self.look = Vec3::new(0.0, 1.4, 4.0);
        }
        if !vec_finite(self.pivot) {
            self.pivot = Vec3::new(0.0, 1.4, 6.0);
        }
        if !self.shake.is_finite() {
            self.shake = 0.0;
        }
        if !self.shake_time.is_finite() {
            self.shake_time = 0.0;
        }
        if !self.shake_decay.is_finite() {
            self.shake_decay = SHAKE_DECAY;
        }
        if !vec_finite(self.shake_offset.translation) {
            self.shake_offset.translation = Vec3::ZERO;
        }
        if !self.shake_offset.yaw.is_finite() {
            self.shake_offset.yaw = 0.0;
        }
        if !self.shake_offset.pitch.is_finite() {
            self.shake_offset.pitch = 0.0;
        }
        if !self.look_at.weight.is_finite() {
            self.look_at.weight = 0.0;
        }
        if !self.look_at.target_weight.is_finite() {
            self.look_at.target_weight = 0.0;
        }
        if !self.look_at.rate.is_finite() {
            self.look_at.rate = LOOK_AT_RATE;
        }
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
            release: None,
        });
    }

    /// Cancels rail playback immediately.
    ///
    /// The rail is dropped at once, so [`CameraRig::view`] returns to the
    /// gameplay pose on the next call even if no further [`CameraRig::update_rail`]
    /// runs (an explicit cancel is a cut, by design). A rail that reaches its
    /// end on its own still fades out over [`CameraRail::blend_out`]. Use
    /// [`CameraRig::reset_effects`] to also clear look-at and shake.
    pub fn stop_rail(&mut self) {
        self.rail = None;
    }

    /// Fades an active rail back to the gameplay camera instead of cutting it.
    ///
    /// The weight eases from its current value to zero over the rail's
    /// [`CameraRail::blend_out`] window (falling back to
    /// [`RAIL_BLEND_SECONDS`] when it is zero or non-finite), and the rail is
    /// dropped once the window elapses. Call it every frame with the frame
    /// delta while the gameplay camera keeps updating underneath:
    /// [`CameraRig::view`] then cross-fades from the last rail pose to the live
    /// pose. Returns `true` while a rail is still fading, `false` once it is
    /// gone (or when there is no rail). A zero blend window is an intentional
    /// cut, matching [`CameraRig::stop_rail`].
    pub fn release_rail(&mut self, dt: f32) -> bool {
        let dt = sanitize_dt(dt);
        let Some(rail) = self.rail.as_mut() else {
            return false;
        };
        let blend = if rail.blend_out.is_finite() {
            rail.blend_out.max(0.0)
        } else {
            RAIL_BLEND_SECONDS
        };
        let (from, elapsed) = match rail.release {
            Some(state) => state,
            None => (rail.weight, 0.0),
        };
        // `release` and `weight` are public: a poked non-finite value must not
        // keep the rail alive forever with a NaN weight.
        let from = if from.is_finite() { from.clamp(0.0, 1.0) } else { 0.0 };
        let elapsed = if elapsed.is_finite() { elapsed.max(0.0) } else { 0.0 };
        let elapsed = elapsed + dt;
        if blend <= 1e-4 || elapsed >= blend || from <= 0.0 {
            rail.weight = 0.0;
            rail.active = false;
            self.rail = None;
            return false;
        }
        rail.weight = from * (1.0 - smoothstep(elapsed / blend));
        rail.release = Some((from, elapsed));
        true
    }

    /// Advances rail playback by `dt` against `path`, sampling the pose that
    /// [`CameraRig::view`] blends over the gameplay camera.
    ///
    /// Returns `true` while the rail is still blending. `path` usually comes
    /// from [`Level::camera_path`]. Malformed paths (empty, non-finite keys,
    /// non-increasing timestamps) or a path whose name does not match
    /// [`CameraRail::path_name`] end the rail explicitly instead of freezing or
    /// vanishing it. A zero-span path with no explicit duration finishes on
    /// arrival (zero weight). Hostile input (NaN timestep, zero-length path)
    /// never poisons the camera.
    pub fn update_rail(&mut self, dt: f32, path: &CameraPath) -> bool {
        self.repair_pose();
        let dt = sanitize_dt(dt);
        let Some(rail) = self.rail.as_mut() else {
            return false;
        };
        if !rail.active {
            return false;
        }
        // Advancing the timeline again cancels a release fade in progress.
        rail.release = None;
        // A rail is bound to the path it was started for; a swapped path would
        // silently reinterpret the timeline.
        if !rail.path_name.is_empty() && !path.name.is_empty() && rail.path_name != path.name {
            rail.active = false;
            rail.weight = 0.0;
            return false;
        }
        // Reject malformed paths instead of freezing on a key or rendering
        // nothing for the whole playback.
        if !path_is_valid(path) {
            rail.active = false;
            rail.weight = 0.0;
            return false;
        }
        let (Some(first), Some(last)) = (path.keys.first(), path.keys.last()) else {
            rail.active = false;
            rail.weight = 0.0;
            return false;
        };
        let span = (last.t - first.t).max(0.0);
        // Cap at the clock limit so an exotic long rail can still reach its end.
        let duration = (if rail.duration > 0.0 { rail.duration } else { span }).min(RAIL_MAX_TIME);

        if !rail.elapsed.is_finite() {
            rail.elapsed = 0.0;
        }
        if !rail.played.is_finite() {
            rail.played = 0.0;
        }
        rail.elapsed = (rail.elapsed + dt).min(RAIL_MAX_TIME);
        rail.played = (rail.played + dt).min(RAIL_MAX_TIME);

        let mut sample_t = first.t;
        let mut weight;
        if duration > 0.0 {
            if rail.looped {
                rail.elapsed = rail.elapsed.rem_euclid(duration);
            } else {
                rail.elapsed = rail.elapsed.min(duration);
            }
            let u = (rail.elapsed / duration).clamp(0.0, 1.0);
            sample_t = first.t + span * rail.ease.apply(u);

            // Fit the blend windows into the duration, preserving their ratio
            // and leaving at least 20% of the rail at full weight, so even
            // short rails actually arrive before fading out.
            let mut blend_in = rail.blend_in.max(0.0);
            let mut blend_out = rail.blend_out.max(0.0);
            let total = blend_in + blend_out;
            if total.is_finite() && total > duration * 0.8 {
                let scale = duration * 0.8 / total;
                blend_in *= scale;
                blend_out *= scale;
            }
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
            // Zero-span path (single key or identical timestamps) with no
            // explicit duration: finish on arrival instead of leaving a
            // full-weight pose stuck in view().
            rail.active = false;
            weight = 0.0;
        }

        // Loop seam: cross-fade into the first key over the last `blend_out`
        // seconds of each pass so looping never teleports across the level.
        let mut pose = path.sample(sample_t);
        if rail.looped && duration > 0.0 && weight > 0.0 {
            let seam = (rail.blend_out.max(0.0) / duration).clamp(0.0, 0.25);
            let progress = rail.elapsed / duration;
            if seam > 1e-4 && progress > 1.0 - seam {
                if let (Some(a), Some(start)) = (pose, path.sample(first.t)) {
                    let w = smoothstep((progress - (1.0 - seam)) / seam);
                    pose = Some((
                        a.0.lerp(&start.0, w),
                        a.1.lerp(&start.1, w),
                        a.2 + (start.2 - a.2) * w,
                    ));
                }
            }
        }

        rail.weight = weight;
        let active = rail.active;
        let Some((rail_pos, rail_look, rail_fov)) = pose else {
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
    ///
    /// Non-finite deltas are ignored, and a yaw/pitch that was already
    /// poisoned is repaired instead of staying NaN forever.
    pub fn apply_look(&mut self, dyaw: f32, dpitch: f32) {
        if self.mode == CameraMode::Cutscene {
            return;
        }
        if !self.yaw.is_finite() {
            self.yaw = 0.0;
        }
        if !self.pitch.is_finite() {
            self.pitch = -0.12;
        }
        if dyaw.is_finite() {
            self.yaw = (self.yaw + dyaw).rem_euclid(std::f32::consts::TAU);
        }
        if dpitch.is_finite() {
            self.pitch = (self.pitch + dpitch).clamp(-1.15, 0.85);
        }
    }

    pub fn set_mode(&mut self, mode: CameraMode) {
        if self.mode == mode {
            return;
        }
        self.mode = mode;
        match mode {
            CameraMode::Aim => {
                self.target_distance = 1.9;
                // Keep the steady-state aim FOV at 48° whatever the kick
                // tuning is: FovKick subtracts `aim_narrow` from this base.
                let narrow = if self.fov_kick.aim_narrow.is_finite() {
                    self.fov_kick.aim_narrow.max(0.0)
                } else {
                    8.0
                };
                self.target_fov = 48.0 + narrow;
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
    ///
    /// Non-finite subject data is ignored component-wise (the last pose is
    /// kept) and a previously poisoned pose is repaired first.
    pub fn update_follow(&mut self, dt: f32, level: &Level, feet: Vec3, subject_yaw: f32, speed: f32) {
        self.repair_pose();
        let dt = sanitize_dt(dt);
        let speed = if speed.is_finite() { speed } else { 0.0 };
        // Pivot follows the chest with a slight lag.
        if vec_finite(feet) {
            let target_pivot = feet + Vec3::new(0.0, 1.42, 0.0);
            let k = (1.0 - (-14.0 * dt).exp()).clamp(0.0, 1.0);
            self.pivot = self.pivot.lerp(&target_pivot, k);
        }

        // When aiming, bias the yaw toward the movement facing.
        if self.mode == CameraMode::Aim && subject_yaw.is_finite() {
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

        // Pull in at once when the clamp moved the eye nearer the pivot, ease
        // back out otherwise: a wall between pivot and eye must not be
        // rendered through while the eye catches up.
        //
        // Never scale an overflowing step by a zero blend: `inf * 0` is NaN,
        // and one NaN frame would poison the eye until the next repair.
        let toward = clipped - self.pos;
        let blend = follow_step_blend(toward, self.pivot, self.pos, dt, 18.0);
        if blend > 0.0 && vec_finite(toward) {
            self.pos += toward * blend;
        }
        if vec_finite(feet) && self.pos.y < feet.y + 0.35 {
            self.pos.y = feet.y + 0.35;
        }

        let look_dir = Vec3::new(sy, (self.pitch * 0.85).tan(), cy);
        self.look = self.pivot + look_dir * 12.0;

        self.look_at.tick(dt);
        self.apply_shake(dt);
    }

    /// Vehicle chase: lags behind the car heading, widens with speed.
    ///
    /// Non-finite car data is ignored component-wise and a poisoned pose is
    /// repaired first.
    pub fn update_vehicle(&mut self, dt: f32, level: &Level, car_pos: Vec3, car_yaw: f32, speed: f32) {
        self.repair_pose();
        let dt = sanitize_dt(dt);
        let speed = if speed.is_finite() { speed } else { 0.0 };
        if vec_finite(car_pos) {
            let target_pivot = car_pos + Vec3::new(0.0, 1.35, 0.0);
            let k = (1.0 - (-9.0 * dt).exp()).clamp(0.0, 1.0);
            self.pivot = self.pivot.lerp(&target_pivot, k);
        }

        // Blend the rig yaw toward the car heading while driving.
        if car_yaw.is_finite() {
            let d = wrap_angle(car_yaw - self.yaw);
            let follow = if speed.abs() > 3.0 { 1.0 - (-3.2 * dt).exp() } else { 1.0 - (-1.2 * dt).exp() };
            self.yaw += d * follow.clamp(0.0, 1.0);
        }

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
        // Same rule as the walking camera: a clamp that pulls the chase eye in
        // applies at once, extending back out eases. The finite guard is the
        // same too: an overflowing step must not be scaled into NaN.
        let toward = clipped - self.pos;
        let blend = follow_step_blend(toward, self.pivot, self.pos, dt, 12.0);
        if blend > 0.0 && vec_finite(toward) {
            self.pos += toward * blend;
        }

        let look = self.pivot + Vec3::new(sy, -0.10, cy) * 14.0;
        self.look = look;

        self.look_at.tick(dt);
        self.apply_shake(dt);
    }

    /// Scripted camera: position/look driven externally.
    ///
    /// Non-finite components are ignored and a previously poisoned pose is
    /// repaired first, so one hostile frame cannot brick the rig.
    pub fn update_cutscene(&mut self, dt: f32, pos: Vec3, look: Vec3, fov: f32) {
        self.repair_pose();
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
        // Each channel is periodic over the clock wrap, so the wrap is seamless.
        let noise = |freq: f32, seed: u32| {
            shake_noise(t * freq, seed, (SHAKE_TIME_WRAP * freq) as i32)
        };
        self.shake_offset = ShakeOffset {
            translation: Vec3::new(
                noise(47.0, 1),
                noise(61.0, 2) * 0.8,
                noise(53.0, 3),
            ) * (SHAKE_TRANSLATION * amp),
            yaw: noise(31.0, 4) * SHAKE_ROTATION * amp,
            pitch: noise(37.0, 5) * SHAKE_ROTATION * amp * 0.7,
        };
    }

    /// Composes the final view: rail override, look-at and trauma shake on top
    /// of the rig pose.
    ///
    /// This is the sanitisation boundary: non-finite pose/offset state falls
    /// back to safe values, and the look direction is kept finite, non-zero and
    /// away from straight up/down so the renderer's look-at basis cannot
    /// collapse. Shake translation is applied after the rig's obstacle clamp
    /// (known cosmetic limit: near a wall the shaken eye can sit slightly
    /// inside geometry).
    pub fn view(&self) -> CameraView {
        let defaults = CameraRig::default();
        let mut pos = if vec_finite(self.pos) { self.pos } else { defaults.pos };
        let mut look = if vec_finite(self.look) {
            self.look
        } else {
            pos + (defaults.look - defaults.pos)
        };
        let mut fov = self.fov_kick.clamp(self.fov);

        // Layer 3: cinematic rail override, only while it is actually playing.
        if let Some(rail) = &self.rail {
            let weight = if rail.weight.is_finite() {
                rail.weight.clamp(0.0, 1.0)
            } else {
                0.0
            };
            if rail.active
                && weight > 0.0
                && vec_finite(rail.sample_pos)
                && vec_finite(rail.sample_look)
                && rail.sample_fov.is_finite()
            {
                pos = pos.lerp(&rail.sample_pos, weight);
                look = look.lerp(&rail.sample_look, weight);
                fov += (rail.sample_fov - fov) * weight;
            }
        }
        if !vec_finite(pos) || !vec_finite(look) {
            pos = defaults.pos;
            look = defaults.look;
        }

        // Layer 4: look-at rotates the current look direction.
        let aimed = self.look_at.blend(pos, look);
        // Layer 5: trauma shake translates the eye and rotates the look.
        let translation = if vec_finite(self.shake_offset.translation) {
            self.shake_offset.translation
        } else {
            Vec3::ZERO
        };
        let eye = pos + translation;
        let shaken = self.shaken_look(pos, aimed) + translation;

        // Final guard: a zero-length or polar look direction would collapse
        // the renderer's look-at basis.
        let offset = shaken - eye;
        let len = offset.length();
        let dir = safe_view_dir(offset, look - pos);
        let len = if len.is_finite() && len > 1e-4 { len } else { 12.0 };
        let mut view = CameraView {
            pos: eye,
            look: eye + dir * len,
            fov_deg: self.fov_kick.clamp(fov),
        };
        // Finite-but-huge public fields can still overflow the composition
        // (`MAX + MAX = inf`), which would then produce a NaN direction. Fall
        // back to the default pose rather than hand the renderer a non-finite
        // view.
        if !vec_finite(view.pos) || !vec_finite(view.look) || !view.fov_deg.is_finite() {
            let fallback = CameraRig::default();
            view = CameraView {
                pos: fallback.pos,
                look: fallback.look,
                fov_deg: self.fov_kick.clamp(fallback.fov),
            };
        }
        view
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

/// Wraps an angle into `-π..=π`.
///
/// Uses `rem_euclid` instead of repeated subtraction, so huge finite angles
/// (where the old loop would iterate ~1e29 times) stay cheap, and non-finite
/// inputs return `0` instead of hanging on `±inf` or propagating `NaN`.
pub fn wrap_angle(a: f32) -> f32 {
    if !a.is_finite() {
        return 0.0;
    }
    let x = a.rem_euclid(std::f32::consts::TAU);
    if x > std::f32::consts::PI {
        x - std::f32::consts::TAU
    } else {
        x
    }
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

/// Blend factor for stepping the eye toward its clamped target.
///
/// A target *nearer the pivot* than the current eye means the obstacle clamp
/// just pulled the camera forward, and that step is applied in full on this
/// frame: easing into it would keep the drawn eye behind the wall it was just
/// pulled out of (a fast transition, such as a checkpoint respawn or a run
/// around a corner, would show several frames from inside the geometry).
/// Extending back out once the way is clear still eases over `rate`, so
/// leaving cover does not snap.
fn follow_step_blend(toward: Vec3, pivot: Vec3, pos: Vec3, dt: f32, rate: f32) -> f32 {
    let len = toward.length();
    if !len.is_finite() || len <= 0.05 {
        return 0.0;
    }
    let inward = toward.dot(&(pivot - pos));
    if inward.is_finite() && inward > 0.0 {
        return 1.0;
    }
    let rate = if rate.is_finite() { rate.max(0.0) } else { 0.0 };
    (1.0 - (-rate * sanitize_dt(dt)).exp()).clamp(0.0, 1.0)
}

/// Keeps a view direction usable by the renderer: finite, non-zero and at
/// least ~5° away from straight up/down so `Mat4::look_at` cannot collapse.
fn safe_view_dir(dir: Vec3, fallback: Vec3) -> Vec3 {
    let fallback = if vec_finite(fallback) && fallback.length() > 1e-4 {
        fallback.normalize()
    } else {
        Vec3::FORWARD
    };
    if !vec_finite(dir) {
        return fallback;
    }
    let len = dir.length();
    if len.is_finite() && len <= 1e-4 {
        return fallback;
    }
    // `length` computes in f64 and casts back, so it can still overflow to
    // infinity for a finite vector near `f32::MAX`. Dividing by that would
    // collapse the direction to zero; `normalize` is scale-safe instead.
    let mut d = if len.is_finite() { dir / len } else { dir.normalize() };
    if d.length() <= 1e-4 {
        return fallback;
    }
    // cos(5°): stay off the poles where `up × forward` degenerates.
    const MAX_Y: f32 = 0.996;
    if d.y.abs() > MAX_Y {
        let y = MAX_Y.copysign(d.y);
        let mut horizontal = Vec3::new(d.x, 0.0, d.z);
        if horizontal.length() <= 1e-4 {
            horizontal = Vec3::new(fallback.x, 0.0, fallback.z);
        }
        if horizontal.length() <= 1e-4 {
            horizontal = Vec3::FORWARD;
        }
        let h = horizontal.normalize();
        let scale = (1.0 - y * y).sqrt();
        d = Vec3::new(h.x * scale, y, h.z * scale);
    }
    d
}

/// A path a rail can play: non-empty, finite keys with strictly increasing
/// timestamps.
fn path_is_valid(path: &CameraPath) -> bool {
    if path.keys.is_empty() {
        return false;
    }
    let mut previous = f32::NEG_INFINITY;
    path.keys.iter().all(|key| {
        let valid = key.t.is_finite()
            && key.t > previous
            && vec_finite(key.pos)
            && vec_finite(key.look)
            && key.fov.is_finite();
        previous = key.t;
        valid
    })
}

/// Deterministic 1-D value noise in `-1..=1`, smoothstep-interpolated.
///
/// `period_cells` makes the noise periodic: the hash of a cell index wraps at
/// that period, so sampling across the shake clock wrap is seamless.
fn shake_noise(x: f32, seed: u32, period_cells: i32) -> f32 {
    if !x.is_finite() {
        return 0.0;
    }
    let i = x.floor() as i32;
    let f = x - x.floor();
    let u = f * f * (3.0 - 2.0 * f);
    let period = period_cells.max(1);
    let a = hash_unit(i.rem_euclid(period), seed);
    let b = hash_unit((i + 1).rem_euclid(period), seed);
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
    use crate::level::{BoxCollider, CameraKey};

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

    #[test]
    fn poked_shake_offset_and_base_fields_are_sanitized_in_view() {
        let mut c = camera();
        c.shake_offset.translation = Vec3::new(f32::NAN, f32::INFINITY, 1.0);
        c.shake_offset.yaw = f32::NAN;
        c.shake_offset.pitch = f32::INFINITY;
        c.fov = f32::NAN;
        c.pos = Vec3::new(f32::NAN, 0.0, 0.0);
        c.look = Vec3::new(f32::NAN, f32::NAN, f32::NAN);
        let view = c.view();
        assert_finite(&view);
        assert!((c.fov_kick.min_fov..=c.fov_kick.max_fov).contains(&view.fov_deg));
    }

    #[test]
    fn shake_noise_is_continuous_across_the_clock_wrap() {
        let mut c = CameraRig::new();
        c.shake = 1.0;
        c.shake_decay = 0.0;
        let just_below = f32::from_bits(SHAKE_TIME_WRAP.to_bits() - 1);
        c.shake_time = just_below;
        c.apply_shake(0.0);
        let before = c.shake_offset;
        c.shake_time = 0.0;
        c.apply_shake(0.0);
        let after = c.shake_offset;
        assert!((before.translation - after.translation).length() < 1e-3);
        assert!((before.yaw - after.yaw).abs() < 1e-3);
        assert!((before.pitch - after.pitch).abs() < 1e-3);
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

    #[test]
    fn fov_limits_are_bounded_to_a_projectable_range() {
        let absurd = FovKick {
            min_fov: -90.0,
            max_fov: 270.0,
            ..FovKick::default()
        };
        assert!((absurd.clamp(62.0) - 62.0).abs() < 1e-6);
        assert!((absurd.clamp(-1000.0) - 1.0).abs() < 1e-6);
        assert!((absurd.clamp(1000.0) - 179.0).abs() < 1e-6);
    }

    #[test]
    fn aim_fov_is_pinned_to_48_degrees() {
        let mut c = CameraRig::new();
        c.set_mode(CameraMode::Aim);
        assert!((c.fov_kick.apply(c.target_fov, 0.0, 1.0) - 48.0).abs() < 1e-4);
        // Tuning the narrowing keeps the steady aim FOV fixed.
        c.fov_kick.aim_narrow = 14.0;
        c.set_mode(CameraMode::ThirdPerson);
        c.set_mode(CameraMode::Aim);
        assert!((c.fov_kick.apply(c.target_fov, 0.0, 1.0) - 48.0).abs() < 1e-4);
        // Hostile tuning is sanitised.
        c.fov_kick.aim_narrow = f32::NAN;
        c.set_mode(CameraMode::ThirdPerson);
        c.set_mode(CameraMode::Aim);
        assert!(c.target_fov.is_finite());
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
        // `reset_effects` is the immediate cancel (checkpoint restart path).
        c.reset_effects();
        assert!(c.rail.is_none());
    }

    #[test]
    fn rail_loop_keeps_full_weight_with_default_blends() {
        let p = two_key_path();
        // 1.5 s per loop with the default blends: the windows fit, so the
        // rail reaches full weight before fading out again.
        let mut c = camera();
        c.play_rail("test", 1.5, true, Ease::Linear);
        assert!(c.update_rail(0.75, &p));
        let rail = c.rail.as_ref().unwrap();
        assert!(rail.active);
        assert!((rail.elapsed - 0.75).abs() < 1e-5);
        assert!((rail.weight - 1.0).abs() < 1e-5);
    }

    #[test]
    fn stopping_a_rail_drops_it_without_further_updates() {
        let p = two_key_path();
        let mut c = camera();
        c.play_rail("test", 10.0, false, Ease::Linear);
        c.update_rail(2.0, &p);
        assert!((c.rail.as_ref().unwrap().weight - 1.0).abs() < 1e-5);
        assert!((c.view().pos - c.pos).length() > 1e-3);

        c.stop_rail();
        // The state is dropped at once: view() is released even if the caller
        // never drives update_rail again.
        assert!(c.rail.is_none());
        assert!((c.view().pos - c.pos).length() < 1e-5);
        assert!((c.view().look - c.look).length() < 1e-5);

        // A later update cannot resurrect it.
        assert!(!c.update_rail(0.1, &p));
        assert!(c.rail.is_none());
        assert!((c.view().pos - c.pos).length() < 1e-5);
    }

    #[test]
    fn stopping_a_rail_without_blend_drops_it() {
        let mut c = camera();
        rail_without_blend(&mut c, Ease::Linear, false);
        c.stop_rail();
        assert!(c.rail.is_none());
    }

    #[test]
    fn release_rail_fades_over_the_blend_window() {
        let p = two_key_path();
        let mut c = camera();
        c.play_rail("test", 1.0, false, Ease::Linear);
        // Mid-rail: blend-in and blend-out are both partial, weight > 0.9.
        c.update_rail(0.5, &p);
        let playing = c.rail.as_ref().unwrap().weight;
        assert!(playing > 0.9, "playing weight {playing}");

        let rig_pose = (c.pos, c.look);
        assert!(c.release_rail(0.1), "the fade must keep the rail alive");
        let fading = c.rail.as_ref().unwrap().weight;
        assert!(
            fading > 0.0 && fading < playing,
            "fading weight {fading} from {playing}"
        );
        // The gameplay pose is untouched and still blends under the rail.
        assert_eq!((c.pos, c.look), rig_pose);
        assert!(
            (c.view().pos - c.pos).length() > 1e-3,
            "the fading rail still contributes to the view"
        );

        // Past the blend window the rail is dropped and gameplay owns the view.
        for _ in 0..10 {
            c.release_rail(0.1);
        }
        assert!(c.rail.is_none(), "the rail must be released");
        assert!((c.view().pos - c.pos).length() < 1e-5);
        assert!((c.view().look - c.look).length() < 1e-5);

        // A zero blend window is an intentional cut (mirrors stop_rail).
        c.play_rail("test", 1.0, false, Ease::Linear);
        c.update_rail(0.5, &p);
        c.rail.as_mut().unwrap().blend_out = 0.0;
        assert!(!c.release_rail(1.0 / 60.0));
        assert!(c.rail.is_none());

        // Poked non-finite release state is sanitized instead of sticking.
        c.play_rail("test", 1.0, false, Ease::Linear);
        c.update_rail(0.5, &p);
        {
            let rail = c.rail.as_mut().unwrap();
            rail.weight = f32::NAN;
            rail.release = Some((f32::NAN, f32::INFINITY));
        }
        assert!(!c.release_rail(1.0 / 60.0));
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
        c.play_rail("test", 0.0, false, Ease::Smooth);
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
        c.play_rail("test", 1.0, false, Ease::Linear);
        assert!(!c.update_rail(0.25, &p));
        assert_finite(&c.view());
    }

    #[test]
    fn zero_span_rail_does_not_stick() {
        let p = path(vec![(
            4.0,
            Vec3::new(1.0, 2.0, 3.0),
            Vec3::new(1.0, 2.0, 4.0),
            50.0,
        )]);
        let mut c = camera();
        let gameplay = (c.pos, c.look);
        c.play_rail("test", 0.0, false, Ease::Smooth);
        assert!(!c.update_rail(0.1, &p));
        assert_eq!(c.rail.as_ref().unwrap().weight, 0.0);
        assert!((c.view().pos - gameplay.0).length() < 1e-5);
        assert!((c.view().look - gameplay.1).length() < 1e-5);
        // A second update cannot resurrect the stuck pose either.
        assert!(!c.update_rail(0.1, &p));
        assert!((c.view().pos - gameplay.0).length() < 1e-5);
    }

    #[test]
    fn rail_rejects_nan_and_unsorted_keys() {
        let mut c = camera();
        let gameplay = c.pos;

        let nan_t = path(vec![
            (f32::NAN, Vec3::ZERO, Vec3::new(0.0, 0.0, 1.0), 40.0),
            (1.0, Vec3::new(1.0, 0.0, 0.0), Vec3::new(1.0, 0.0, 1.0), 40.0),
        ]);
        c.play_rail("test", 1.0, false, Ease::Linear);
        assert!(!c.update_rail(0.1, &nan_t));
        assert_eq!(c.rail.as_ref().unwrap().weight, 0.0);

        let unsorted = path(vec![
            (5.0, Vec3::ZERO, Vec3::new(0.0, 0.0, 1.0), 40.0),
            (1.0, Vec3::new(1.0, 0.0, 0.0), Vec3::new(1.0, 0.0, 1.0), 40.0),
        ]);
        c.play_rail("test", 1.0, false, Ease::Linear);
        assert!(!c.update_rail(0.1, &unsorted));

        assert!((c.view().pos - gameplay).length() < 1e-5);
    }

    #[test]
    fn rail_path_name_mismatch_ends_playback() {
        let mut c = camera();
        c.play_rail("cold_open", 1.0, false, Ease::Linear);
        assert!(!c.update_rail(0.1, &two_key_path()));
        assert!(!c.rail.as_ref().unwrap().active);
    }

    #[test]
    fn short_rail_reaches_full_weight() {
        let p = two_key_path();
        let mut c = camera();
        c.play_rail("test", 0.5, false, Ease::Linear);
        c.update_rail(0.25, &p);
        let rail = c.rail.as_ref().unwrap();
        assert!(rail.active);
        assert!((rail.weight - 1.0).abs() < 1e-5, "weight {}", rail.weight);
    }

    #[test]
    fn rail_loop_seam_crossfades_to_start() {
        let p = two_key_path();
        let mut c = camera();
        c.play_rail("test", 1.0, true, Ease::Linear);
        {
            let rail = c.rail.as_mut().unwrap();
            rail.blend_in = 0.0;
            rail.blend_out = 0.2;
        }
        c.update_rail(0.99, &p);
        let view = c.view();
        let start = p.sample(0.0).unwrap();
        let raw = p.sample(9.9).unwrap();
        let to_start = (view.pos - start.0).length();
        let to_raw = (view.pos - raw.0).length();
        assert!(
            to_start < to_raw * 0.2,
            "seam not cross-faded: start {to_start}, raw {to_raw}"
        );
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
        assert!((c.view().look - base).length() < 1e-5);
    }

    #[test]
    fn look_at_disabled_does_not_rotate() {
        let blend = LookAtBlend {
            target: Vec3::new(10.0, 0.0, 0.0),
            weight: 1.0,
            enabled: false,
            ..LookAtBlend::default()
        };
        let look = Vec3::new(0.0, 0.0, 10.0);
        assert_eq!(blend.blend(Vec3::ZERO, look), look);
    }

    #[test]
    fn look_at_nan_rate_still_ticks() {
        let mut blend = LookAtBlend {
            target: Vec3::new(1.0, 0.0, 0.0),
            rate: f32::NAN,
            enabled: true,
            target_weight: 1.0,
            ..LookAtBlend::default()
        };
        blend.tick(0.1);
        assert!(blend.weight > 0.0, "a hostile rate must not freeze the weight");
    }

    #[test]
    fn look_at_elevation_is_clamped() {
        let blend = LookAtBlend {
            target: Vec3::new(0.0, 100.0, 0.0),
            weight: 1.0,
            enabled: true,
            ..LookAtBlend::default()
        };
        let out = blend.blend(Vec3::ZERO, Vec3::new(0.0, 0.0, 10.0));
        let dir = out.normalize();
        assert!(dir.y.is_finite() && dir.y <= 0.9961, "y {}", dir.y);
        assert!(dir.length() > 0.99);
    }

    #[test]
    fn view_look_is_never_vertical() {
        let mut c = camera();
        c.look = c.pos + Vec3::UP * 10.0;
        let view = c.view();
        let dir = (view.look - view.pos).normalize();
        assert!(dir.y.abs() <= 0.9961, "y {}", dir.y);
    }

    #[test]
    fn view_look_survives_a_finite_direction_whose_length_overflows() {
        // Every component is finite, but `Vec3::length` squares them and
        // overflows to infinity. Dividing by that infinity would collapse the
        // view direction to zero (`look == pos`), which the renderer's look-at
        // basis cannot survive. The direction must be scaled down first.
        let mut c = camera();
        c.pos = Vec3::ZERO;
        c.look = Vec3::new(3.0e38, 3.0e38, 0.0);
        let view = c.view();
        let offset = view.look - view.pos;
        assert!(
            offset.length() > 1e-3,
            "the view direction collapsed to zero: {offset:?}"
        );
        let dir = offset.normalize();
        assert!(dir.x.is_finite() && dir.y.is_finite() && dir.z.is_finite());
        assert!(
            dir.y.abs() <= 0.9961,
            "the pole guard must still apply: y {}",
            dir.y
        );
    }

    #[test]
    fn look_at_antipode_is_continuous_in_rotation() {
        // Sweep the target through the antipode: the rotation magnitude must
        // stay at pi*weight instead of dropping to zero at exactly 180°.
        // Weight 0.25 keeps the result off the pole, away from the pitch clamp.
        let from = Vec3::new(0.0, 0.0, 1.0);
        for degrees in [179.0_f32, 180.0, 181.0] {
            let a = degrees.to_radians();
            let blend = LookAtBlend {
                target: Vec3::new(a.sin(), 0.0, a.cos()),
                weight: 0.25,
                enabled: true,
                ..LookAtBlend::default()
            };
            let out = blend.blend(Vec3::ZERO, Vec3::new(0.0, 0.0, 10.0));
            let dir = out.normalize();
            let rotated = from.dot(&dir).clamp(-1.0, 1.0).acos();
            assert!(
                (rotated - std::f32::consts::FRAC_PI_4).abs() < 0.02,
                "{degrees}° rotated {rotated}"
            );
        }
    }

    #[test]
    fn apply_look_ignores_non_finite_deltas() {
        let mut c = camera();
        let (yaw, pitch) = (c.yaw, c.pitch);
        c.apply_look(f32::NAN, f32::INFINITY);
        assert_eq!(c.yaw, yaw);
        assert_eq!(c.pitch, pitch);
        // A poisoned yaw is repaired by the next finite input.
        c.yaw = f32::NAN;
        c.apply_look(0.1, 0.0);
        assert!(c.yaw.is_finite());
    }

    #[test]
    fn update_recovers_a_poisoned_pose() {
        let mut c = camera();
        c.pos = Vec3::new(f32::NAN, f32::NAN, f32::NAN);
        c.look = Vec3::new(f32::NAN, f32::NAN, f32::NAN);
        c.pivot = Vec3::new(f32::NAN, f32::NAN, f32::NAN);
        c.yaw = f32::NAN;
        c.pitch = f32::NAN;
        c.update_cutscene(
            1.0 / 60.0,
            Vec3::new(1.0, 2.0, 3.0),
            Vec3::new(1.0, 2.0, 20.0),
            50.0,
        );
        assert!(vec_finite(c.pos) && vec_finite(c.look) && vec_finite(c.pivot));
        assert!(c.yaw.is_finite() && c.pitch.is_finite());
    }

    #[test]
    fn reset_effects_clears_transient_state() {
        let mut c = camera();
        c.add_shake(1.0);
        c.set_look_at(Vec3::new(1.0, 2.0, 3.0), 1.0);
        c.play_rail("test", 1.0, false, Ease::Linear);
        c.fov = 20.0;
        c.reset_effects();
        assert_eq!(c.shake, 0.0);
        assert_eq!(c.shake_offset.translation, Vec3::ZERO);
        assert!(c.rail.is_none());
        assert!(!c.look_at.enabled);
        assert_eq!(c.look_at.weight, 0.0);
        assert!((c.fov - c.fov_kick.clamp(c.target_fov)).abs() < 1e-6);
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

    #[test]
    fn wrap_angle_handles_huge_and_non_finite_inputs() {
        // These used to loop forever / propagate NaN.
        assert_eq!(wrap_angle(f32::NAN), 0.0);
        assert_eq!(wrap_angle(f32::INFINITY), 0.0);
        assert_eq!(wrap_angle(f32::NEG_INFINITY), 0.0);
        for a in [1e30_f32, -1e30, 123_456.75, -7.5, std::f32::consts::PI] {
            let w = wrap_angle(a);
            assert!(w.is_finite(), "{a} -> {w}");
            assert!(
                (-std::f32::consts::PI..=std::f32::consts::PI).contains(&w),
                "{a} -> {w}"
            );
        }
        assert!((wrap_angle(std::f32::consts::TAU + 0.3) - 0.3).abs() < 1e-4);
    }

    #[test]
    fn view_stays_finite_when_finite_fields_overflow() {
        // MAX + MAX overflows to infinity; the composition must fall back
        // instead of handing the renderer an infinite/NaN view.
        let mut c = camera();
        c.pos = Vec3::splat(f32::MAX);
        c.look = Vec3::splat(f32::MAX);
        c.shake_offset.translation = Vec3::splat(f32::MAX);
        assert_finite(&c.view());
    }

    // -- Obstacle clamp ----------------------------------------------------

    /// A wall across the corridor at `z = -2`, as a chunk of level.
    fn walled_level() -> Level {
        let mut level = Level::procedural();
        level.colliders.clear();
        level.colliders.push(BoxCollider::solid(
            Vec3::new(0.0, 2.0, -2.0),
            Vec3::new(6.0, 2.0, 0.2),
        ));
        level
    }

    #[test]
    fn a_wall_clamp_pulls_the_eye_in_before_that_frame_is_drawn() {
        let mut level = walled_level();
        let mut c = CameraRig::new();
        c.yaw = 0.0;
        c.pitch = -0.12;
        // A checkpoint restart put the eye eight metres back, on the far side
        // of the wall the subject just spawned behind.
        c.pivot = Vec3::new(0.0, 1.42, 0.0);
        c.pos = Vec3::new(0.0, 2.6, -8.0);
        c.update_follow(1.0 / 60.0, &level, Vec3::ZERO, 0.0, 0.0);
        // The clamp answers "in front of the wall"; easing into it would keep
        // rendering from inside the building for several frames.
        assert!(
            c.pos.z > -1.8,
            "the eye is still behind the wall after one frame: z = {}",
            c.pos.z
        );

        // With the wall gone the eye extends back out over several frames
        // instead of teleporting away from the subject.
        level.colliders.clear();
        let before = c.pos.z;
        c.update_follow(1.0 / 60.0, &level, Vec3::ZERO, 0.0, 0.0);
        assert!(
            c.pos.z < before && c.pos.z > before - 2.0,
            "extending back out must ease, not snap: {before} -> {}",
            c.pos.z
        );
    }

    #[test]
    fn the_follow_blend_snaps_inward_and_eases_outward() {
        let pivot = Vec3::new(0.0, 1.42, 0.0);
        let eye = Vec3::new(0.0, 2.6, -8.0);
        let clipped = Vec3::new(0.0, 1.85, -1.5);
        // Inward: the wall clamp must apply in full this frame.
        let inward = clipped - eye;
        assert_eq!(follow_step_blend(inward, pivot, eye, 1.0 / 60.0, 18.0), 1.0);
        // Outward: the same distance in the other direction eases.
        let outward = -inward;
        let eased = follow_step_blend(outward, pivot, clipped, 1.0 / 60.0, 18.0);
        assert!(eased > 0.0 && eased < 0.5, "outward must ease: {eased}");
        // A settled eye neither jitters nor drifts.
        let settled = Vec3::new(0.0, 0.0, 0.02);
        assert_eq!(follow_step_blend(settled, pivot, clipped, 1.0 / 60.0, 18.0), 0.0);
        // Hostile numbers must not produce a NaN blend.
        for bad in [f32::NAN, f32::INFINITY] {
            let blend = follow_step_blend(
                Vec3::new(bad, 0.0, -3.0),
                Vec3::new(bad, 1.42, 0.0),
                eye,
                bad,
                18.0,
            );
            assert!(blend.is_finite() && (0.0..=1.0).contains(&blend), "{bad} -> {blend}");
        }
    }

    #[test]
    fn overflowing_follow_step_does_not_poison_the_eye() {
        // Two hostile-but-finite public fields make the step overflow to
        // infinity; scaling that by a zero blend factor is NaN, and one NaN
        // frame would then poison the pose until the next repair.
        let level = Level::procedural();
        let mut c = CameraRig::new();
        c.pos = Vec3::splat(-f32::MAX);
        c.pivot = Vec3::splat(f32::MAX);
        c.distance = f32::MAX;
        c.update_follow(1.0 / 60.0, &level, Vec3::ZERO, 0.0, 0.0);
        assert!(vec_finite(c.pos), "pos = {:?}", c.pos);
    }
}
