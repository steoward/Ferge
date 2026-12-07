//! Voice bookkeeping and spatialisation helpers for the software mixer.

use ow_math::Vec3;

use crate::channel::ChannelGroup;
use crate::sound::SoundState;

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
    /// Filter memory, per output channel.
    pub(crate) filter: LowPass,
}

impl Voice {
    pub fn is_playing(&self) -> bool {
        self.state == SoundState::Playing
    }
}

/// Distance rolloff: full volume inside `min_distance`, then an
/// inverse-distance curve faded smoothly to silence at `max_distance`.
pub fn distance_attenuation(distance: f32, min_distance: f32, max_distance: f32) -> f32 {
    let min = min_distance.max(0.0);
    let max = max_distance.max(min + 1.0e-3);
    if distance <= min {
        return 1.0;
    }
    if distance >= max {
        return 0.0;
    }
    let t = (distance - min) / (max - min);
    let inverse = (min / distance.max(1.0e-3)).clamp(0.0, 1.0);
    inverse * (1.0 - t * t)
}

/// Stereo pan in `-1..=1` from the listener's right vector.
pub fn spatial_pan(relative: Vec3, listener_right: Vec3) -> f32 {
    if relative.length_squared() < 1.0e-6 || listener_right.length_squared() < 1.0e-6 {
        return 0.0;
    }
    relative.normalize().dot(&listener_right.normalize()).clamp(-1.0, 1.0)
}

/// Constant-power left/right gains for a pan value.
pub fn pan_gains(pan: f32) -> (f32, f32) {
    let angle = (pan.clamp(-1.0, 1.0) + 1.0) * std::f32::consts::FRAC_PI_4;
    (angle.cos(), angle.sin())
}

/// Pitch multiplier from the relative radial velocity between a source and
/// the listener. A source moving away is lowered, one approaching is raised,
/// and a stationary pair returns exactly `1.0`.
pub fn doppler_pitch(
    source_position: Vec3,
    source_velocity: Vec3,
    listener_position: Vec3,
    listener_velocity: Vec3,
    speed_of_sound: f32,
    doppler_factor: f32,
) -> f32 {
    let to_source = source_position - listener_position;
    let distance = to_source.length();
    if distance < 1.0e-4 || speed_of_sound <= 0.0 {
        return 1.0;
    }
    let direction = to_source / distance;
    // Positive when the source and listener separate.
    let radial = (source_velocity - listener_velocity).dot(&direction);
    (speed_of_sound / (speed_of_sound + radial * doppler_factor.max(0.0))).clamp(0.5, 2.0)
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
    pub fn process(
        &mut self,
        cutoff_hz: f32,
        sample_rate: f32,
        left: f32,
        right: f32,
    ) -> (f32, f32) {
        let nyquist = sample_rate.max(1.0) * 0.45;
        if cutoff_hz >= nyquist {
            self.state = [left, right];
            return (left, right);
        }
        let cutoff = cutoff_hz.clamp(5.0, nyquist);
        let alpha = 1.0 - (-std::f32::consts::TAU * cutoff / sample_rate.max(1.0)).exp();
        self.state[0] += alpha * (left - self.state[0]);
        self.state[1] += alpha * (right - self.state[1]);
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
}
