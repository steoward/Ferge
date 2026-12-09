//! Voice bookkeeping and spatialisation helpers for the software mixer.

use ow_math::Vec3;

use crate::channel::ChannelGroup;
use crate::sound::SoundState;

/// Mapping from an occlusion factor to a gain multiplier and low-pass cutoff.
///
/// The factor itself is supplied by the caller (for example from a physics
/// ray cast); the audio crate never computes occlusion on its own.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct OcclusionParams {
    /// Linear gain at full occlusion. `0` silences a fully blocked voice,
    /// `1` leaves its level untouched.
    pub max_attenuation: f32,
    /// Low-pass cutoff in Hz at full occlusion.
    pub min_cutoff_hz: f32,
}

impl Default for OcclusionParams {
    fn default() -> Self {
        Self {
            max_attenuation: 0.1,
            min_cutoff_hz: 500.0,
        }
    }
}

/// Gain multiplier and low-pass cutoff for an occlusion factor in `0..=1`.
///
/// `0` is clear (unity gain, no filtering) and `1` is fully blocked (the
/// attenuation floor and cutoff from `params`). The cutoff sweeps
/// geometrically, so every step darkens by a similar amount.
pub fn occlusion_effect(factor: f32, params: OcclusionParams) -> (f32, f32) {
    let factor = if factor.is_finite() {
        factor.clamp(0.0, 1.0)
    } else {
        0.0
    };
    let floor = if params.max_attenuation.is_finite() {
        params.max_attenuation.clamp(0.0, 1.0)
    } else {
        0.0
    };
    let min_cutoff = if params.min_cutoff_hz.is_finite() {
        params.min_cutoff_hz.clamp(20.0, 20_000.0)
    } else {
        20_000.0
    };
    let gain = 1.0 - (1.0 - floor) * factor;
    let cutoff = 20_000.0 * (min_cutoff / 20_000.0).powf(factor);
    (gain, cutoff)
}

/// One playing instance of a registered sound.
#[derive(Debug, Clone)]
pub struct Voice {
    pub id: u32,
    /// Id returned by [`crate::AudioSystem::register_sound`].
    pub sound_id: u32,
    pub state: SoundState,
    /// Fractional position in source frames.
    pub cursor: f64,
    pub volume: f32,
    pub pitch: f32,
    pub looping: bool,
    /// `Some` makes the voice positional; `None` keeps it a 2D bed.
    pub position: Option<Vec3>,
    /// World velocity, used by the Doppler shift.
    pub velocity: Vec3,
    /// Mixer bus this voice feeds.
    pub group: ChannelGroup,
    /// One-pole low-pass cutoff in Hz (`20_000` or more = bypass).
    pub low_pass_hz: f32,
    /// Obstruction/occlusion factor in `0..=1` supplied by the caller
    /// (`0` clear, `1` fully blocked).
    pub occlusion: f32,
    /// How the occlusion factor maps onto gain and cutoff.
    pub occlusion_params: OcclusionParams,
    /// Relative importance when the voice cap forces a steal.
    pub priority: f32,
    /// Filter memory, per output channel.
    pub(crate) filter: LowPass,
}

impl Voice {
    pub fn is_playing(&self) -> bool {
        self.state == SoundState::Playing
    }

    /// Gain multiplier and low-pass cutoff contributed by occlusion.
    pub fn occlusion_gain_and_cutoff(&self) -> (f32, f32) {
        occlusion_effect(self.occlusion, self.occlusion_params)
    }

    /// Low-pass cutoff after combining the explicit cutoff with occlusion.
    pub fn effective_low_pass_hz(&self) -> f32 {
        self.low_pass_hz.min(self.occlusion_gain_and_cutoff().1)
    }
}

/// Distance rolloff: full volume inside `min_distance`, then an
/// inverse-distance curve faded smoothly to silence at `max_distance`.
///
/// Non-finite distances are silent. A non-positive `min_distance` uses a one
/// metre reference distance for the inverse term, so it does not silence every
/// point away from the listener.
pub fn distance_attenuation(distance: f32, min_distance: f32, max_distance: f32) -> f32 {
    if !distance.is_finite() {
        return 0.0;
    }
    let distance = distance.max(0.0);
    let min = if min_distance.is_finite() {
        min_distance.max(0.0)
    } else {
        1.0
    };
    let max = max_distance.max(min + 1.0e-3);
    if distance <= min {
        return 1.0;
    }
    if distance >= max {
        return 0.0;
    }
    let t = (distance - min) / (max - min);
    let reference = min.max(1.0);
    let inverse = (reference / distance.max(1.0e-3)).clamp(0.0, 1.0);
    inverse * (1.0 - t * t)
}

/// Returns `value` when every component is finite, else `fallback`.
pub(crate) fn sanitize_vec3(value: Vec3, fallback: Vec3) -> Vec3 {
    if value.x.is_finite() && value.y.is_finite() && value.z.is_finite() {
        value
    } else {
        fallback
    }
}

/// A usable unit direction: sanitized, normalized, or `fallback` when it
/// degenerates.
pub(crate) fn sanitize_direction(value: Vec3, fallback: Vec3) -> Vec3 {
    let value = sanitize_vec3(value, fallback);
    let length_squared = value.length_squared();
    if length_squared > 1.0e-12 {
        value / length_squared.sqrt()
    } else {
        fallback
    }
}

/// Stereo pan in `-1..=1` from the listener's right vector.
pub fn spatial_pan(relative: Vec3, listener_right: Vec3) -> f32 {
    let relative = sanitize_vec3(relative, Vec3::ZERO);
    let listener_right = sanitize_vec3(listener_right, Vec3::ZERO);
    if relative.length_squared() < 1.0e-6 || listener_right.length_squared() < 1.0e-6 {
        return 0.0;
    }
    relative
        .normalize()
        .dot(&listener_right.normalize())
        .clamp(-1.0, 1.0)
}

/// Constant-power left/right gains for a pan value.
pub fn pan_gains(pan: f32) -> (f32, f32) {
    let pan = if pan.is_finite() { pan.clamp(-1.0, 1.0) } else { 0.0 };
    let angle = (pan + 1.0) * std::f32::consts::FRAC_PI_4;
    (angle.cos(), angle.sin())
}

/// Pitch multiplier from the relative radial velocity between a source and
/// the listener. A source moving away is lowered, one approaching is raised,
/// and a stationary pair returns exactly `1.0`.
///
/// Non-finite inputs are neutral (`1.0`). The denominator is floored so a
/// supersonic approach cannot flip the shift to the *lower* clamp at Mach 1.
pub fn doppler_pitch(
    source_position: Vec3,
    source_velocity: Vec3,
    listener_position: Vec3,
    listener_velocity: Vec3,
    speed_of_sound: f32,
    doppler_factor: f32,
) -> f32 {
    let finite = |v: Vec3| v.x.is_finite() && v.y.is_finite() && v.z.is_finite();
    if !finite(source_position)
        || !finite(source_velocity)
        || !finite(listener_position)
        || !finite(listener_velocity)
        || !speed_of_sound.is_finite()
        || !doppler_factor.is_finite()
        || speed_of_sound <= 0.0
    {
        return 1.0;
    }
    let to_source = source_position - listener_position;
    let distance = to_source.length();
    if distance < 1.0e-4 {
        return 1.0;
    }
    let direction = to_source / distance;
    // Positive when the source and listener separate.
    let radial = (source_velocity - listener_velocity).dot(&direction);
    let denominator = speed_of_sound + radial * doppler_factor.max(0.0);
    if denominator <= speed_of_sound * 1.0e-3 {
        // Approaching at or beyond Mach 1: saturate at the upper clamp rather
        // than letting the sign flip jump to the lower one.
        return 2.0;
    }
    (speed_of_sound / denominator).clamp(0.5, 2.0)
}

/// One-pole low-pass filter memory for a stereo voice.
#[derive(Debug, Clone, Copy, Default)]
pub struct LowPass {
    state: [f32; 2],
}

impl LowPass {
    /// Processes one stereo frame. A cutoff at or above Nyquist bypasses the
    /// filter while keeping its state tracking the signal, so toggling the
    /// cutoff does not click.
    ///
    /// Non-finite samples are treated as silence and a non-finite cutoff as
    /// "bypass"; the filter state is reset if it ever becomes non-finite, so a
    /// single bad sample cannot poison every later frame.
    pub fn process(
        &mut self,
        cutoff_hz: f32,
        sample_rate: f32,
        left: f32,
        right: f32,
    ) -> (f32, f32) {
        let left = if left.is_finite() { left } else { 0.0 };
        let right = if right.is_finite() { right } else { 0.0 };
        let sample_rate = if sample_rate.is_finite() && sample_rate > 0.0 {
            sample_rate
        } else {
            48_000.0
        };
        let nyquist = sample_rate * 0.45;
        // Below ~11 Hz the cutoff range `5..=nyquist` would be empty and
        // `clamp` would panic; such rates cannot carry audible content anyway.
        if !cutoff_hz.is_finite() || nyquist <= 5.0 || cutoff_hz >= nyquist {
            self.state = [left, right];
            return (left, right);
        }
        let cutoff = cutoff_hz.clamp(5.0, nyquist);
        let alpha = 1.0 - (-std::f32::consts::TAU * cutoff / sample_rate).exp();
        self.state[0] += alpha * (left - self.state[0]);
        self.state[1] += alpha * (right - self.state[1]);
        if !self.state[0].is_finite() {
            self.state[0] = 0.0;
        }
        if !self.state[1].is_finite() {
            self.state[1] = 0.0;
        }
        (self.state[0], self.state[1])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn attenuation_is_full_inside_min_and_silent_past_max() {
        assert_eq!(distance_attenuation(0.5, 2.0, 50.0), 1.0);
        assert_eq!(distance_attenuation(2.0, 2.0, 50.0), 1.0);
        assert_eq!(distance_attenuation(50.0, 2.0, 50.0), 0.0);
        assert_eq!(distance_attenuation(120.0, 2.0, 50.0), 0.0);
        let mid = distance_attenuation(10.0, 2.0, 50.0);
        assert!(mid > 0.0 && mid < 1.0);
        // Monotonically quieter with distance.
        assert!(distance_attenuation(20.0, 2.0, 50.0) < mid);
    }

    #[test]
    fn pan_follows_the_listener_right_vector() {
        let right = Vec3::RIGHT;
        assert!(spatial_pan(Vec3::new(5.0, 0.0, 0.0), right) > 0.99);
        assert!(spatial_pan(Vec3::new(-5.0, 0.0, 0.0), right) < -0.99);
        assert!(spatial_pan(Vec3::new(0.0, 0.0, 5.0), right).abs() < 1.0e-5);
        assert_eq!(spatial_pan(Vec3::ZERO, right), 0.0);
    }

    #[test]
    fn pan_gains_are_constant_power() {
        for pan in [-1.0, -0.5, 0.0, 0.5, 1.0] {
            let (l, r) = pan_gains(pan);
            assert!((l * l + r * r - 1.0).abs() < 1.0e-5);
        }
        let (l, r) = pan_gains(-1.0);
        assert!(l > 0.99 && r < 0.01);
    }

    #[test]
    fn doppler_shifts_by_relative_velocity() {
        let source = Vec3::new(10.0, 0.0, 0.0);
        let away = doppler_pitch(source, Vec3::new(30.0, 0.0, 0.0), Vec3::ZERO, Vec3::ZERO, 343.0, 1.0);
        let toward = doppler_pitch(source, Vec3::new(-30.0, 0.0, 0.0), Vec3::ZERO, Vec3::ZERO, 343.0, 1.0);
        let still = doppler_pitch(source, Vec3::ZERO, Vec3::ZERO, Vec3::ZERO, 343.0, 1.0);
        assert!(away < 1.0, "receding source must drop: {away}");
        assert!(toward > 1.0, "approaching source must rise: {toward}");
        assert!((still - 1.0).abs() < 1.0e-6);
    }

    #[test]
    fn occlusion_maps_clear_to_unity_and_blocked_to_the_floor() {
        let params = OcclusionParams::default();
        let (gain, cutoff) = occlusion_effect(0.0, params);
        assert_eq!(gain, 1.0);
        assert_eq!(cutoff, 20_000.0);

        let (gain, cutoff) = occlusion_effect(1.0, params);
        assert!((gain - params.max_attenuation).abs() < 1.0e-6);
        assert!((cutoff - params.min_cutoff_hz).abs() < 1.0e-3);

        let (mid_gain, mid_cutoff) = occlusion_effect(0.5, params);
        assert!(mid_gain < 1.0 && mid_gain > params.max_attenuation);
        assert!(mid_cutoff < 20_000.0 && mid_cutoff > params.min_cutoff_hz);
    }

    #[test]
    fn occlusion_is_clamped_and_sanitised() {
        let params = OcclusionParams::default();
        assert_eq!(
            occlusion_effect(-1.0, params),
            occlusion_effect(0.0, params)
        );
        assert_eq!(occlusion_effect(2.0, params), occlusion_effect(1.0, params));
        assert_eq!(
            occlusion_effect(f32::NAN, params),
            (1.0, 20_000.0),
            "a non-finite factor must behave like a clear voice"
        );

        let silent = OcclusionParams {
            max_attenuation: 0.0,
            min_cutoff_hz: 500.0,
        };
        assert_eq!(occlusion_effect(1.0, silent).0, 0.0);

        let garbage = OcclusionParams {
            max_attenuation: f32::NAN,
            min_cutoff_hz: -10.0,
        };
        let (gain, cutoff) = occlusion_effect(1.0, garbage);
        assert_eq!(gain, 0.0);
        assert_eq!(cutoff, 20.0);
    }

    #[test]
    fn low_pass_attenuates_high_frequency() {
        let mut filter = LowPass::default();
        let sample_rate = 48_000.0;
        let mut peak = 0.0f32;
        for i in 0..4_800 {
            let s = (i as f32 / sample_rate * std::f32::consts::TAU * 10_000.0).sin();
            let (l, _) = filter.process(300.0, sample_rate, s, s);
            peak = peak.max(l.abs());
        }
        assert!(peak < 0.2, "10 kHz through a 300 Hz one-pole must be tiny, got {peak}");
    }

    #[test]
    fn low_pass_does_not_panic_at_absurd_sample_rates() {
        // `5..=nyquist` is empty below ~11.12 Hz; clamp must never panic.
        for rate in [1.0f32, 8.0, 11.0, 12.0] {
            let mut filter = LowPass::default();
            for cutoff in [0.0f32, 0.3, 4.9, 5.0, 100.0] {
                let (l, r) = filter.process(cutoff, rate, 0.25, -0.25);
                assert!(
                    l.is_finite() && r.is_finite(),
                    "rate {rate} cutoff {cutoff}: ({l}, {r})"
                );
            }
        }
    }

    #[test]
    fn a_non_finite_sample_does_not_poison_the_low_pass() {
        let mut filter = LowPass::default();
        let _ = filter.process(300.0, 48_000.0, f32::NAN, f32::INFINITY);
        let _ = filter.process(f32::NAN, f32::NAN, 1.0, 1.0);
        let mut last = (0.0f32, 0.0f32);
        for _ in 0..4_800 {
            last = filter.process(300.0, 48_000.0, 1.0, 1.0);
            assert!(last.0.is_finite() && last.1.is_finite(), "state poisoned: {last:?}");
        }
        assert!((last.0 - 1.0).abs() < 1.0e-3, "filter must recover toward the input: {last:?}");
    }

    #[test]
    fn zero_min_distance_stays_audible() {
        assert_eq!(distance_attenuation(0.0, 0.0, 100.0), 1.0);
        let near = distance_attenuation(1.0, 0.0, 100.0);
        let far = distance_attenuation(50.0, 0.0, 100.0);
        assert!(near > 0.0 && far > 0.0, "near {near} far {far}");
        assert!(far < near);
    }

    #[test]
    fn non_finite_distance_inputs_are_sanitised() {
        assert_eq!(distance_attenuation(f32::NAN, 1.0, 100.0), 0.0);
        assert_eq!(distance_attenuation(f32::INFINITY, 1.0, 100.0), 0.0);
        assert_eq!(distance_attenuation(10.0, f32::NAN, 100.0), distance_attenuation(10.0, 1.0, 100.0));
        assert_eq!(spatial_pan(Vec3::splat(f32::NAN), Vec3::RIGHT), 0.0);
        assert_eq!(pan_gains(f32::NAN), pan_gains(0.0));
    }

    #[test]
    fn mach_one_does_not_flip_the_doppler_shift() {
        let source = Vec3::new(10.0, 0.0, 0.0);
        let approaching = |speed: f32| {
            doppler_pitch(source, Vec3::new(-speed, 0.0, 0.0), Vec3::ZERO, Vec3::ZERO, 343.0, 1.0)
        };
        assert_eq!(approaching(343.0), 2.0);
        assert_eq!(approaching(344.0), 2.0);
        assert_eq!(approaching(1_000.0), 2.0);
        let receding = doppler_pitch(source, Vec3::new(1_000.0, 0.0, 0.0), Vec3::ZERO, Vec3::ZERO, 343.0, 1.0);
        assert_eq!(receding, 0.5, "the opposite direction still saturates at the bottom clamp");
        assert_eq!(
            doppler_pitch(source, Vec3::splat(f32::NAN), Vec3::ZERO, Vec3::ZERO, 343.0, 1.0),
            1.0
        );
    }
}
