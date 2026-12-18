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

impl OcclusionParams {
    /// The same parameters with every value forced into the range
    /// [`occlusion_effect`] uses: attenuation in `0..=1` and cutoff in
    /// `20..=20_000` Hz. A non-finite attenuation becomes `0` (fully blocked)
    /// and a non-finite cutoff becomes `20_000` Hz (unfiltered).
    pub fn sanitized(self) -> Self {
        Self {
            max_attenuation: if self.max_attenuation.is_finite() {
                self.max_attenuation.clamp(0.0, 1.0)
            } else {
                0.0
            },
            min_cutoff_hz: if self.min_cutoff_hz.is_finite() {
                self.min_cutoff_hz.clamp(20.0, 20_000.0)
            } else {
                20_000.0
            },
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
    let params = params.sanitized();
    let floor = params.max_attenuation;
    let min_cutoff = params.min_cutoff_hz;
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
    ///
    /// The explicit cutoff is a public field, so it is sanitised here too: a
    /// non-finite value falls back to the occlusion cutoff and a negative one
    /// to zero, instead of leaking a non-finite/negative "frequency".
    pub fn effective_low_pass_hz(&self) -> f32 {
        let occlusion_cutoff = self.occlusion_gain_and_cutoff().1;
        if self.low_pass_hz.is_finite() {
            self.low_pass_hz.clamp(0.0, occlusion_cutoff)
        } else {
            occlusion_cutoff
        }
    }
}

/// Distance rolloff: full volume inside `min_distance`, then an
/// inverse-distance curve faded smoothly to silence at `max_distance`.
///
/// Non-finite distances are silent. Any `min_distance` below one metre uses a
/// one metre reference distance for the inverse term, so a zero (or sub-metre)
/// minimum does not silence every point away from the listener.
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
///
/// The magnitude gate and the normalization are scale-safe: `Vec3::normalize`
/// divides out the largest component first, so huge finite magnitudes (where
/// `length_squared` would overflow to infinity and collapse the result to the
/// zero vector) still normalize to a unit direction, and vanishingly small
/// vectors keep falling back.
pub(crate) fn sanitize_direction(value: Vec3, fallback: Vec3) -> Vec3 {
    // The fallback is usually a previously stored orientation, but it can be a
    // raw public field: never let a non-finite fallback leak through the
    // "usable direction" contract.
    let fallback = sanitize_vec3(fallback, Vec3::ZERO);
    let value = sanitize_vec3(value, fallback);
    let largest = value.x.abs().max(value.y.abs()).max(value.z.abs());
    if largest > 1.0e-6 {
        value.normalize()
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
///
/// Both gains are in `0..=1`: at the hard-right end `cos(π/2)` rounds to a tiny
/// negative f32, which would invert the left channel's phase instead of
/// silencing it.
pub fn pan_gains(pan: f32) -> (f32, f32) {
    let pan = if pan.is_finite() { pan.clamp(-1.0, 1.0) } else { 0.0 };
    let angle = (pan + 1.0) * std::f32::consts::FRAC_PI_4;
    (angle.cos().clamp(0.0, 1.0), angle.sin().clamp(0.0, 1.0))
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
    // The inputs are finite, but the derived values need not be: the
    // difference of two huge positions overflows to infinity, which makes
    // `direction` and the radial term NaN. Treat that as neutral.
    if !distance.is_finite() || distance < 1.0e-4 {
        return 1.0;
    }
    let direction = to_source / distance;
    // Positive when the source and listener separate.
    let radial = (source_velocity - listener_velocity).dot(&direction);
    let denominator = speed_of_sound + radial * doppler_factor.max(0.0);
    if !radial.is_finite() || !denominator.is_finite() {
        return 1.0;
    }
    if denominator <= speed_of_sound * 1.0e-3 {
        // Approaching at or beyond Mach 1: saturate at the upper clamp rather
        // than letting the sign flip jump to the lower one.
        return 2.0;
    }
    let pitch = speed_of_sound / denominator;
    if pitch.is_finite() {
        pitch.clamp(0.5, 2.0)
    } else {
        1.0
    }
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

    fn test_voice() -> Voice {
        Voice {
            id: 1,
            sound_id: 1,
            state: SoundState::Playing,
            cursor: 0.0,
            volume: 1.0,
            pitch: 1.0,
            looping: false,
            position: None,
            velocity: Vec3::ZERO,
            group: ChannelGroup::Master,
            low_pass_hz: 20_000.0,
            occlusion: 0.0,
            occlusion_params: OcclusionParams::default(),
            priority: 0.0,
            filter: LowPass::default(),
        }
    }

    #[test]
    fn effective_low_pass_sanitises_the_raw_cutoff() {
        let mut voice = test_voice();
        assert_eq!(voice.effective_low_pass_hz(), 20_000.0);

        voice.low_pass_hz = 300.0;
        assert_eq!(voice.effective_low_pass_hz(), 300.0);

        // Occlusion lowers the ceiling the explicit cutoff can reach.
        voice.occlusion = 1.0;
        let ceiling = voice.occlusion_gain_and_cutoff().1;
        assert!(ceiling < 20_000.0);
        assert_eq!(voice.effective_low_pass_hz(), 300.0f32.min(ceiling));

        // Raw public-field writes must not leak a non-finite/negative cutoff.
        voice.low_pass_hz = f32::NEG_INFINITY;
        assert_eq!(voice.effective_low_pass_hz(), ceiling);
        voice.low_pass_hz = f32::NAN;
        assert_eq!(voice.effective_low_pass_hz(), ceiling);
        voice.low_pass_hz = -5.0;
        assert_eq!(voice.effective_low_pass_hz(), 0.0);
    }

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
    fn huge_vectors_keep_their_pan_direction() {
        // `length_squared` overflows above ~1.8e19; the normalization must
        // not collapse to the zero vector and lose the pan.
        assert!((spatial_pan(Vec3::new(1.0e30, 0.0, 0.0), Vec3::RIGHT) - 1.0).abs() < 1.0e-6);
        assert!((spatial_pan(Vec3::new(-1.0e30, 0.0, 0.0), Vec3::RIGHT) + 1.0).abs() < 1.0e-6);
        // The listener's right vector is normalized the same way.
        assert!(
            (spatial_pan(Vec3::new(1.0e30, 0.0, 0.0), Vec3::new(1.0e30, 0.0, 0.0)) - 1.0).abs()
                < 1.0e-6
        );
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
    fn pan_gains_never_invert_at_the_extremes() {
        // `cos(pi/2)` in f32 is slightly negative; a gain must not be.
        let (left, right) = pan_gains(1.0);
        assert_eq!(left, 0.0, "hard right must silence, not invert, the left channel");
        assert!((right - 1.0).abs() < 1.0e-6);
        let (left, right) = pan_gains(-1.0);
        assert!((left - 1.0).abs() < 1.0e-6);
        assert_eq!(right, 0.0);

        for i in 0..=1_000 {
            let pan = -1.0 + i as f32 / 500.0;
            let (left, right) = pan_gains(pan);
            assert!(
                (0.0..=1.0).contains(&left) && (0.0..=1.0).contains(&right),
                "pan {pan}: ({left}, {right})"
            );
            assert!((left * left + right * right - 1.0).abs() < 1.0e-5);
        }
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
    fn bypass_keeps_the_low_pass_state_tracking_the_signal() {
        // A cutoff at/above the Nyquist margin bypasses the filter but keeps
        // its memory on the current signal, so re-enabling cannot click back
        // toward the old state.
        let mut filter = LowPass::default();
        for _ in 0..100 {
            filter.process(300.0, 48_000.0, 1.0, 1.0);
        }
        let (l, r) = filter.process(22_000.0, 48_000.0, 0.25, -0.25);
        assert_eq!((l, r), (0.25, -0.25), "bypass must return the input");

        let (l, _) = filter.process(300.0, 48_000.0, 0.25, -0.25);
        assert!(
            (l - 0.25).abs() < 0.01,
            "re-enabled filter must start from the tracked state, got {l}"
        );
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
    fn attenuation_stays_bounded_and_monotone_for_hostile_ranges() {
        // The attenuation feeds the voice-stealing score: it must never go
        // non-finite, leave 0..=1, or rise with distance for any range input.
        for min in [0.0f32, 0.5, 1.0, 10.0, f32::MAX, f32::NAN, f32::INFINITY] {
            for max in [0.0f32, 2.0, 100.0, f32::MAX, f32::NAN, f32::INFINITY] {
                let mut previous = 1.0f32;
                for i in 0..=200 {
                    let distance = i as f32 * 0.5;
                    let value = distance_attenuation(distance, min, max);
                    assert!(
                        value.is_finite() && (0.0..=1.0).contains(&value),
                        "min {min} max {max} distance {distance}: {value}"
                    );
                    assert!(
                        value <= previous + 1.0e-6,
                        "not monotone: min {min} max {max} distance {distance}: {value} > {previous}"
                    );
                    previous = value;
                }
            }
        }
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

    #[test]
    fn doppler_is_neutral_when_derived_values_overflow() {
        // AV2-3: finite inputs whose difference overflows f32 used to produce
        // NaN (distance = inf, direction = inf/inf).
        let overflowing = doppler_pitch(
            Vec3::new(3.0e38, 0.0, 0.0),
            Vec3::new(-100.0, 0.0, 0.0),
            Vec3::new(-3.0e38, 0.0, 0.0),
            Vec3::ZERO,
            343.0,
            1.0,
        );
        assert_eq!(overflowing, 1.0, "overflow-derived NaN must be neutral");

        // A huge but representable separation still shifts normally.
        let huge = doppler_pitch(
            Vec3::new(1.0e20, 0.0, 0.0),
            Vec3::new(-100.0, 0.0, 0.0),
            Vec3::ZERO,
            Vec3::ZERO,
            343.0,
            1.0,
        );
        assert!(huge.is_finite() && huge > 1.0, "approaching at 1e20: {huge}");
    }

    #[test]
    fn huge_directions_still_normalize_to_a_unit_vector() {
        // AV2-13: `length_squared` overflows to infinity above ~1.8e19, which
        // used to collapse the normalized direction to the zero vector.
        let normalized = sanitize_direction(Vec3::new(1.0e30, 1.0e30, 0.0), Vec3::ZERO);
        assert!(
            (normalized.length() - 1.0).abs() < 1.0e-5,
            "not unit length: {normalized:?}"
        );
        assert!(normalized.x > 0.5 && normalized.y > 0.5);

        // Degenerate input still falls back.
        assert_eq!(sanitize_direction(Vec3::ZERO, Vec3::RIGHT), Vec3::RIGHT);
        assert_eq!(
            sanitize_direction(Vec3::splat(f32::NAN), Vec3::UP),
            Vec3::UP
        );
        assert_eq!(
            sanitize_direction(Vec3::new(1.0e-30, 0.0, 0.0), Vec3::FORWARD),
            Vec3::FORWARD,
            "vanishingly small vectors are degenerate"
        );
    }

    #[test]
    fn a_non_finite_fallback_cannot_leak_a_direction() {
        // The fallback can be a raw public field (a stored orientation): a
        // garbage fallback must not defeat the sanitised-direction contract.
        let direction = sanitize_direction(Vec3::splat(f32::NAN), Vec3::splat(f32::INFINITY));
        assert_eq!(direction, Vec3::ZERO);
        assert!(
            direction.x.is_finite() && direction.y.is_finite() && direction.z.is_finite(),
            "non-finite direction: {direction:?}"
        );
        // A finite fallback is still returned verbatim.
        assert_eq!(sanitize_direction(Vec3::ZERO, Vec3::RIGHT), Vec3::RIGHT);
    }

    #[test]
    fn occlusion_params_sanitize_to_the_ranges_the_mix_uses() {
        // AV2-11: the params are a public struct, so the setter and the effect
        // must agree on the sanitised values.
        let hostile = OcclusionParams {
            max_attenuation: f32::NAN,
            min_cutoff_hz: -10.0,
        };
        let clean = hostile.sanitized();
        assert_eq!(clean.max_attenuation, 0.0);
        assert_eq!(clean.min_cutoff_hz, 20.0);
        assert_eq!(occlusion_effect(1.0, hostile), occlusion_effect(1.0, clean));

        let clamped = OcclusionParams {
            max_attenuation: 4.0,
            min_cutoff_hz: 1.0e9,
        };
        assert_eq!(clamped.sanitized().max_attenuation, 1.0);
        assert_eq!(clamped.sanitized().min_cutoff_hz, 20_000.0);
    }

    // -- Hostile-input sweep ------------------------------------------------

    /// xorshift32: deterministic, dependency-free, identical on every run.
    struct Rng(u32);

    impl Rng {
        fn new(seed: u32) -> Self {
            Self(if seed == 0 { 0x9E37_79B9 } else { seed })
        }

        fn next_u32(&mut self) -> u32 {
            let mut x = self.0;
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            self.0 = x;
            x
        }

        fn pick<T: Copy>(&mut self, values: &[T]) -> T {
            values[(self.next_u32() as usize) % values.len()]
        }
    }

    /// The numeric worst cases a caller can write into the public surface.
    const HOSTILE: [f32; 16] = [
        f32::NAN,
        f32::INFINITY,
        f32::NEG_INFINITY,
        f32::MAX,
        -f32::MAX,
        f32::MIN,
        f32::MIN_POSITIVE,
        -f32::MIN_POSITIVE,
        0.0,
        -0.0,
        1.0,
        -1.0,
        1.0e30,
        -1.0e30,
        1.0e-30,
        0.5,
    ];

    fn hostile_vec3(rng: &mut Rng) -> Vec3 {
        Vec3::new(
            rng.pick(&HOSTILE),
            rng.pick(&HOSTILE),
            rng.pick(&HOSTILE),
        )
    }

    #[test]
    fn distance_sweep_stays_in_the_unit_scale() {
        let mut rng = Rng::new(0xD157_A11C);
        for _ in 0..20_000 {
            let distance = rng.pick(&HOSTILE);
            let min = rng.pick(&HOSTILE);
            let max = rng.pick(&HOSTILE);
            let value = distance_attenuation(distance, min, max);
            assert!(
                value.is_finite() && (0.0..=1.0).contains(&value),
                "distance {distance} min {min} max {max}: {value}"
            );
        }

        // Degenerate inputs are documented: non-finite distance is silent and
        // zero distance is fully audible.
        assert_eq!(distance_attenuation(f32::NAN, 1.0, 100.0), 0.0);
        assert_eq!(distance_attenuation(f32::INFINITY, 1.0, 100.0), 0.0);
        assert_eq!(distance_attenuation(0.0, 0.0, f32::MAX), 1.0);
        assert_eq!(distance_attenuation(f32::MAX, 0.0, f32::MAX), 0.0);
    }

    #[test]
    fn pan_sweep_is_bounded_and_neutral_at_degenerate_distances() {
        let mut rng = Rng::new(0x09A1_10FF);
        for _ in 0..20_000 {
            let relative = hostile_vec3(&mut rng);
            let right = hostile_vec3(&mut rng);
            let pan = spatial_pan(relative, right);
            assert!(
                pan.is_finite() && (-1.0..=1.0).contains(&pan),
                "relative {relative:?} right {right:?}: {pan}"
            );
            let (left, right) = pan_gains(pan);
            assert!(
                (0.0..=1.0).contains(&left) && (0.0..=1.0).contains(&right),
                "gains ({left}, {right}) for pan {pan}"
            );
            assert!(
                (left * left + right * right - 1.0).abs() < 1.0e-4,
                "constant power broken: ({left}, {right})"
            );
        }

        // Degenerate distances/axes are centre, never a hard side.
        for degenerate in [Vec3::ZERO, Vec3::splat(f32::NAN), Vec3::splat(1.0e-30)] {
            assert_eq!(spatial_pan(degenerate, Vec3::RIGHT), 0.0);
            assert_eq!(spatial_pan(Vec3::RIGHT, degenerate), 0.0);
        }
        // Huge axes keep their direction instead of collapsing.
        assert!((spatial_pan(Vec3::new(1.0e30, 0.0, 0.0), Vec3::RIGHT) - 1.0).abs() < 1.0e-6);
        // Non-finite pans are centre; huge finite ones saturate.
        assert_eq!(pan_gains(f32::NAN), pan_gains(0.0));
        assert_eq!(pan_gains(f32::INFINITY), pan_gains(0.0));
        assert_eq!(pan_gains(1.0e30), pan_gains(1.0));
        assert_eq!(pan_gains(-1.0e30), pan_gains(-1.0));
    }

    #[test]
    fn doppler_sweep_is_bounded_and_neutral_at_degenerate_geometry() {
        let mut rng = Rng::new(0x0D0F_F1E5);
        for _ in 0..20_000 {
            let source = hostile_vec3(&mut rng);
            let velocity = hostile_vec3(&mut rng);
            let listener = hostile_vec3(&mut rng);
            let listener_velocity = hostile_vec3(&mut rng);
            let speed = rng.pick(&HOSTILE);
            let factor = rng.pick(&HOSTILE);
            let pitch = doppler_pitch(
                source,
                velocity,
                listener,
                listener_velocity,
                speed,
                factor,
            );
            assert!(
                pitch.is_finite() && (0.5..=2.0).contains(&pitch),
                "source {source:?} velocity {velocity:?} listener {listener:?} \
                 listener velocity {listener_velocity:?} speed {speed} factor {factor}: {pitch}"
            );
        }

        // Zero and non-finite distances are neutral.
        for position in [
            Vec3::ZERO,
            Vec3::splat(f32::MAX),
            Vec3::splat(1.0e30),
            Vec3::splat(f32::NAN),
            Vec3::splat(f32::INFINITY),
        ] {
            assert_eq!(
                doppler_pitch(position, Vec3::ZERO, position, Vec3::ZERO, 343.0, 1.0),
                1.0,
                "degenerate distance at {position:?}"
            );
        }
        // No usable speed of sound means no meaningful shift.
        for speed in [0.0f32, -1.0, f32::NAN, f32::INFINITY] {
            assert_eq!(
                doppler_pitch(
                    Vec3::new(10.0, 0.0, 0.0),
                    Vec3::new(-30.0, 0.0, 0.0),
                    Vec3::ZERO,
                    Vec3::ZERO,
                    speed,
                    1.0
                ),
                1.0,
                "speed {speed}"
            );
        }
    }

    #[test]
    fn low_pass_sweep_stays_finite_and_cannot_amplify() {
        let rates = [
            0.0f32,
            1.0,
            8.0,
            11.0,
            11.12,
            44_100.0,
            48_000.0,
            768_000.0,
            f32::MAX,
            f32::INFINITY,
            f32::NAN,
            -48_000.0,
        ];
        let cutoffs = [
            f32::NAN,
            f32::INFINITY,
            f32::NEG_INFINITY,
            f32::MAX,
            -f32::MAX,
            0.0,
            -1.0,
            5.0,
            20_000.0,
            f32::MIN_POSITIVE,
        ];
        let mut rng = Rng::new(0x10FF_9A55);
        for rate in rates {
            for cutoff in cutoffs {
                let mut filter = LowPass::default();
                let mut input_peak = 0.0f32;
                for _ in 0..256 {
                    let left = rng.pick(&HOSTILE);
                    let right = rng.pick(&HOSTILE);
                    let (l, r) = filter.process(cutoff, rate, left, right);
                    assert!(
                        l.is_finite() && r.is_finite(),
                        "rate {rate} cutoff {cutoff}: ({l}, {r})"
                    );
                    // A one-pole is a convex blend of its state and the input,
                    // so it can never amplify (bypass returns the input).
                    for sample in [left, right] {
                        if sample.is_finite() {
                            input_peak = input_peak.max(sample.abs());
                        }
                    }
                    assert!(
                        l.abs() <= input_peak && r.abs() <= input_peak,
                        "rate {rate} cutoff {cutoff}: ({l}, {r}) left the input scale {input_peak}"
                    );
                }
            }
        }
    }

    #[test]
    fn occlusion_sweep_stays_in_the_documented_ranges() {
        let mut rng = Rng::new(0x00CC_10DE);
        for _ in 0..20_000 {
            let factor = rng.pick(&HOSTILE);
            let params = OcclusionParams {
                max_attenuation: rng.pick(&HOSTILE),
                min_cutoff_hz: rng.pick(&HOSTILE),
            };
            let (gain, cutoff) = occlusion_effect(factor, params);
            assert!(
                gain.is_finite() && (0.0..=1.0).contains(&gain),
                "factor {factor} params {params:?}: gain {gain}"
            );
            assert!(
                cutoff.is_finite() && (20.0..=20_000.0).contains(&cutoff),
                "factor {factor} params {params:?}: cutoff {cutoff}"
            );
        }
    }

    fn hostile_voice(rng: &mut Rng) -> Voice {
        Voice {
            id: rng.next_u32(),
            sound_id: rng.next_u32(),
            state: SoundState::Playing,
            cursor: rng.pick(&HOSTILE) as f64,
            volume: rng.pick(&HOSTILE),
            pitch: rng.pick(&HOSTILE),
            looping: rng.next_u32() & 1 == 0,
            position: Some(hostile_vec3(rng)),
            velocity: hostile_vec3(rng),
            group: ChannelGroup::Master,
            low_pass_hz: rng.pick(&HOSTILE),
            occlusion: rng.pick(&HOSTILE),
            occlusion_params: OcclusionParams {
                max_attenuation: rng.pick(&HOSTILE),
                min_cutoff_hz: rng.pick(&HOSTILE),
            },
            priority: rng.pick(&HOSTILE),
            filter: LowPass::default(),
        }
    }

    #[test]
    fn many_hostile_voices_stay_finite() {
        // Resource exhaustion: a large voice table with every public field
        // hostile, each voice running its filter.
        let mut rng = Rng::new(0xB0B0_1E55);
        let mut voices: Vec<Voice> = (0..4_096).map(|_| hostile_voice(&mut rng)).collect();
        for voice in &mut voices {
            let (gain, cutoff) = voice.occlusion_gain_and_cutoff();
            assert!(gain.is_finite() && (0.0..=1.0).contains(&gain));
            assert!(cutoff.is_finite() && (20.0..=20_000.0).contains(&cutoff));
            let effective = voice.effective_low_pass_hz();
            assert!(
                effective.is_finite() && (0.0..=20_000.0).contains(&effective),
                "effective cutoff {effective}"
            );
            for _ in 0..8 {
                let (l, r) = voice.filter.process(
                    effective,
                    48_000.0,
                    rng.pick(&HOSTILE),
                    rng.pick(&HOSTILE),
                );
                assert!(l.is_finite() && r.is_finite(), "filter output ({l}, {r})");
            }
        }
    }

    #[test]
    fn zero_input_is_exact_silence_for_the_mixer() {
        for rate in [0.0f32, 48_000.0, f32::MAX] {
            for cutoff in [0.0f32, 300.0, 20_000.0, f32::NAN] {
                let mut filter = LowPass::default();
                for _ in 0..1_000 {
                    assert_eq!(
                        filter.process(cutoff, rate, 0.0, 0.0),
                        (0.0, 0.0),
                        "rate {rate} cutoff {cutoff}"
                    );
                }
            }
        }
        // Zero vectors are neutral for the panner and the Doppler shift.
        assert_eq!(spatial_pan(Vec3::ZERO, Vec3::RIGHT), 0.0);
        assert_eq!(
            doppler_pitch(Vec3::ZERO, Vec3::ZERO, Vec3::ZERO, Vec3::ZERO, 343.0, 1.0),
            1.0
        );
    }

    #[test]
    fn the_sweep_replays_deterministically() {
        fn run(seed: u32) -> Vec<u32> {
            let mut rng = Rng::new(seed);
            let mut bits = Vec::new();
            for _ in 0..2_000 {
                let distance = rng.pick(&HOSTILE);
                let min = rng.pick(&HOSTILE);
                let max = rng.pick(&HOSTILE);
                bits.push(distance_attenuation(distance, min, max).to_bits());
                let relative = hostile_vec3(&mut rng);
                let right = hostile_vec3(&mut rng);
                bits.push(spatial_pan(relative, right).to_bits());
                let pitch = doppler_pitch(
                    relative,
                    right,
                    hostile_vec3(&mut rng),
                    hostile_vec3(&mut rng),
                    rng.pick(&HOSTILE),
                    rng.pick(&HOSTILE),
                );
                bits.push(pitch.to_bits());
            }
            bits
        }
        assert_eq!(run(0x5EED_1234), run(0x5EED_1234), "same seed, same output");
        assert_ne!(run(0x5EED_1234), run(0x1234_5EED), "the seed must matter");
    }
}
