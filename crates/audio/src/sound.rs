use ow_math::Vec3;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SoundState {
    Stopped,
    Playing,
    Paused,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PlaybackMode {
    Once,
    Loop,
    PingPong,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SoundFormat {
    PCM8,
    PCM16,
    PCM24,
    PCM32,
    Float32,
    ADPCM,
    MP3,
    OGG,
    FLAC,
}

#[derive(Debug, Clone)]
pub struct Sound {
    pub name: String,
    pub format: SoundFormat,
    pub sample_rate: u32,
    pub channels: u16,
    pub samples: Vec<f32>,
    pub duration: f32,
    pub state: SoundState,
    pub playback_mode: PlaybackMode,
    pub volume: f32,
    pub pitch: f32,
    pub is_3d: bool,
    pub min_distance: f32,
    pub max_distance: f32,
    pub position: Vec3,
    pub velocity: Vec3,
}

impl Sound {
    pub fn new(name: impl Into<String>, format: SoundFormat, sample_rate: u32, channels: u16) -> Self {
        Self {
            name: name.into(),
            format,
            sample_rate,
            channels,
            samples: Vec::new(),
            duration: 0.0,
            state: SoundState::Stopped,
            playback_mode: PlaybackMode::Once,
            volume: 1.0,
            pitch: 1.0,
            is_3d: false,
            min_distance: 1.0,
            max_distance: 100.0,
            position: Vec3::ZERO,
            velocity: Vec3::ZERO,
        }
    }

    /// Lowest pitch the mixer accepts; a zero pitch would freeze the cursor.
    pub const MIN_PITCH: f32 = 0.01;
    /// Highest pitch the mixer accepts.
    pub const MAX_PITCH: f32 = 8.0;

    /// Sanitises a pitch to a finite, positive playback rate.
    ///
    /// Non-finite values become `1.0`; finite ones are clamped to
    /// [`Self::MIN_PITCH`]`..=`[`Self::MAX_PITCH`].
    pub fn sanitize_pitch(pitch: f32) -> f32 {
        if pitch.is_finite() {
            pitch.clamp(Self::MIN_PITCH, Self::MAX_PITCH)
        } else {
            1.0
        }
    }

    pub fn with_samples(mut self, samples: Vec<f32>) -> Self {
        // A zero rate or channel count would make the duration infinite; the
        // duration computation treats them as 1 (the frame count does not:
        // `frame_count` is 0 when `channels` is 0, so such a sound is rejected
        // by the mixer).
        let rate = self.sample_rate.max(1) as f32;
        let channels = self.channels.max(1) as f32;
        self.duration = samples.len() as f32 / (rate * channels);
        self.samples = samples;
        self
    }

    pub fn with_playback_mode(mut self, mode: PlaybackMode) -> Self {
        self.playback_mode = mode;
        self
    }

    pub fn with_volume(mut self, volume: f32) -> Self {
        self.volume = if volume.is_finite() {
            volume.clamp(0.0, 1.0)
        } else {
            0.0
        };
        self
    }

    pub fn with_pitch(mut self, pitch: f32) -> Self {
        self.pitch = Self::sanitize_pitch(pitch);
        self
    }

    pub fn with_3d(mut self, is_3d: bool) -> Self {
        self.is_3d = is_3d;
        self
    }

    /// Sets the distance range; non-finite values fall back to the defaults
    /// (`1` m and `100` m), so a raw store cannot bypass the attenuation curve.
    ///
    /// An inverted range is clamped so `max_distance >= min_distance`: the
    /// attenuation curve already raises `max` to `min + epsilon`, which would
    /// otherwise make the caller's `max` silently ineffective.
    pub fn with_distance_range(mut self, min: f32, max: f32) -> Self {
        self.min_distance = if min.is_finite() { min.max(0.0) } else { 1.0 };
        self.max_distance = if max.is_finite() { max.max(0.0) } else { 100.0 };
        self.max_distance = self.max_distance.max(self.min_distance);
        self
    }

    /// Sets the world position; non-finite components keep the previous
    /// value (matching [`crate::AudioListener::with_position`]).
    pub fn with_position(mut self, position: Vec3) -> Self {
        self.position = if position.x.is_finite()
            && position.y.is_finite()
            && position.z.is_finite()
        {
            position
        } else {
            self.position
        };
        self
    }

    /// Sets the world velocity; non-finite components become zero.
    pub fn with_velocity(mut self, velocity: Vec3) -> Self {
        self.velocity = if velocity.x.is_finite()
            && velocity.y.is_finite()
            && velocity.z.is_finite()
        {
            velocity
        } else {
            Vec3::ZERO
        };
        self
    }

    pub fn play(&mut self) {
        self.state = SoundState::Playing;
    }

    pub fn pause(&mut self) {
        if self.state == SoundState::Playing {
            self.state = SoundState::Paused;
        }
    }

    pub fn resume(&mut self) {
        if self.state == SoundState::Paused {
            self.state = SoundState::Playing;
        }
    }

    pub fn stop(&mut self) {
        self.state = SoundState::Stopped;
    }

    pub fn is_playing(&self) -> bool {
        self.state == SoundState::Playing
    }

    pub fn is_paused(&self) -> bool {
        self.state == SoundState::Paused
    }

    pub fn is_stopped(&self) -> bool {
        self.state == SoundState::Stopped
    }

    pub fn sample_count(&self) -> usize {
        self.samples.len()
    }

    /// Number of sample frames (samples divided by interleaved channels).
    pub fn frame_count(&self) -> usize {
        if self.channels == 0 {
            0
        } else {
            self.samples.len() / self.channels as usize
        }
    }

    pub fn channel_count(&self) -> usize {
        self.channels as usize
    }

    /// One interleaved sample, or silence when out of range.
    pub fn sample_at(&self, frame: usize, channel: usize) -> f32 {
        let channels = self.channels as usize;
        if channels == 0 || frame >= self.frame_count() {
            // Also rejects a frame that only exists as a trailing partial
            // frame (`samples.len()` not a multiple of `channels`).
            return 0.0;
        }
        // `frame * channels` overflows for absurd frames before the bounds
        // check could reject them; an overflowing index is out of range.
        let Some(base) = frame.checked_mul(channels) else {
            return 0.0;
        };
        // The channel offset can overflow too when `base` is near `usize::MAX`
        // (e.g. a 3-channel sound at `usize::MAX / 3`).
        let Some(index) = base.checked_add(channel.min(channels - 1)) else {
            return 0.0;
        };
        self.samples.get(index).copied().unwrap_or(0.0)
    }

    pub fn size_in_bytes(&self) -> usize {
        self.samples.len() * std::mem::size_of::<f32>()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sample_at_saturates_instead_of_overflowing() {
        // AV2-14: `frame * channels` overflowed before the bounds check.
        let sound = Sound::new("x", SoundFormat::PCM16, 48_000, 2)
            .with_samples(vec![0.25, -0.25, 0.5, -0.5]);
        assert_eq!(sound.sample_at(0, 0), 0.25);
        assert_eq!(sound.sample_at(0, 1), -0.25);
        assert_eq!(sound.sample_at(1, 1), -0.5);
        // A channel beyond the layout reads the last channel.
        assert_eq!(sound.sample_at(0, 9), -0.25);
        // Absurd frames are out of range, not a debug-build panic.
        assert_eq!(sound.sample_at(usize::MAX, 0), 0.0);
        assert_eq!(sound.sample_at(usize::MAX / 2 + 1, 1), 0.0);
        assert_eq!(sound.sample_at(2, 0), 0.0);
    }

    #[test]
    fn sample_at_rejects_the_partial_trailing_frame() {
        // `frame_count` drops a trailing partial frame, so it must not be
        // addressable through `sample_at` either.
        let sound = Sound::new("x", SoundFormat::PCM16, 48_000, 2)
            .with_samples(vec![1.0, 2.0, 3.0, 4.0, 5.0]);
        assert_eq!(sound.frame_count(), 2);
        assert_eq!(sound.sample_at(1, 1), 4.0);
        assert_eq!(sound.sample_at(2, 0), 0.0);
        assert_eq!(sound.sample_at(2, 1), 0.0);
    }

    #[test]
    fn sample_at_channel_offset_does_not_overflow() {
        // AV2-14 residual: `frame * channels` was guarded, but `base + channel`
        // still panicked in debug builds for multi-channel sounds.
        let sound = Sound::new("x", SoundFormat::PCM16, 48_000, 3)
            .with_samples(vec![0.1, 0.2, 0.3, 0.4, 0.5, 0.6]);
        assert_eq!(sound.sample_at(1, 2), 0.6);

        // usize::MAX / 3 * 3 == usize::MAX, so the channel offset overflows.
        let frame = usize::MAX / 3;
        assert_eq!(sound.sample_at(frame, 0), 0.0);
        assert_eq!(sound.sample_at(frame, 2), 0.0);
        assert_eq!(sound.sample_at(frame, usize::MAX), 0.0);
    }

    #[test]
    fn distance_range_builder_rejects_non_finite_bounds() {
        // AV2-11: the builders used to store raw values.
        let sound = Sound::new("x", SoundFormat::PCM16, 48_000, 1)
            .with_distance_range(f32::NAN, f32::INFINITY);
        assert_eq!(sound.min_distance, 1.0);
        assert_eq!(sound.max_distance, 100.0);

        let negative = sound.with_distance_range(-5.0, -1.0);
        assert_eq!(negative.min_distance, 0.0);
        assert_eq!(negative.max_distance, 0.0);

        // An inverted range keeps `max >= min` so the max bound stays meaningful.
        let inverted = negative.with_distance_range(10.0, 5.0);
        assert_eq!(inverted.min_distance, 10.0);
        assert_eq!(inverted.max_distance, 10.0);
    }

    #[test]
    fn position_and_velocity_builders_sanitise() {
        let sound = Sound::new("x", SoundFormat::PCM16, 48_000, 1)
            .with_position(Vec3::new(f32::NAN, 1.0, 2.0));
        assert_eq!(sound.position, Vec3::ZERO, "garbage keeps the previous value");

        let sound = sound
            .with_position(Vec3::new(1.0, 2.0, 3.0))
            .with_velocity(Vec3::splat(f32::INFINITY));
        assert_eq!(sound.position, Vec3::new(1.0, 2.0, 3.0));
        assert_eq!(sound.velocity, Vec3::ZERO);

        let sound = sound.with_velocity(Vec3::new(-1.0, 0.5, 2.0));
        assert_eq!(sound.velocity, Vec3::new(-1.0, 0.5, 2.0));
    }
}
