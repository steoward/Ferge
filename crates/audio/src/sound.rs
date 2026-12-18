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

    const RATES: [u32; 8] = [0, 1, 8, 11, 44_100, 48_000, 192_000, u32::MAX];
    const CHANNELS: [u16; 6] = [0, 1, 2, 3, 8, u16::MAX];

    fn hostile_vec3(rng: &mut Rng) -> Vec3 {
        Vec3::new(rng.pick(&HOSTILE), rng.pick(&HOSTILE), rng.pick(&HOSTILE))
    }

    #[test]
    fn builder_sweep_sanitises_every_documented_field() {
        let mut rng = Rng::new(0x50D0_5EED);
        for _ in 0..20_000 {
            let rate = rng.pick(&RATES);
            let channels = rng.pick(&CHANNELS);
            let frames = (rng.next_u32() % 8) as usize;
            // Cap the materialised data so a u16::MAX layout stays cheap; the
            // layout itself is still the hostile value under test.
            let samples: Vec<f32> = (0..frames * channels.min(8) as usize)
                .map(|_| rng.pick(&HOSTILE))
                .collect();
            let sample_count = samples.len();
            let sound = Sound::new("s", SoundFormat::PCM16, rate, channels)
                .with_samples(samples)
                .with_playback_mode(rng.pick(&[
                    PlaybackMode::Once,
                    PlaybackMode::Loop,
                    PlaybackMode::PingPong,
                ]))
                .with_volume(rng.pick(&HOSTILE))
                .with_pitch(rng.pick(&HOSTILE))
                .with_3d(rng.next_u32() & 1 == 0)
                .with_distance_range(rng.pick(&HOSTILE), rng.pick(&HOSTILE))
                .with_position(hostile_vec3(&mut rng))
                .with_velocity(hostile_vec3(&mut rng));

            assert!(
                sound.volume.is_finite() && (0.0..=1.0).contains(&sound.volume),
                "volume {}",
                sound.volume
            );
            assert!(
                sound.pitch.is_finite()
                    && (Sound::MIN_PITCH..=Sound::MAX_PITCH).contains(&sound.pitch),
                "pitch {}",
                sound.pitch
            );
            assert!(
                sound.min_distance.is_finite() && sound.min_distance >= 0.0,
                "min distance {}",
                sound.min_distance
            );
            assert!(
                sound.max_distance.is_finite() && sound.max_distance >= sound.min_distance,
                "max distance {} below min {}",
                sound.max_distance,
                sound.min_distance
            );
            for vector in [sound.position, sound.velocity] {
                assert!(
                    vector.x.is_finite() && vector.y.is_finite() && vector.z.is_finite(),
                    "non-finite vector {vector:?}"
                );
            }
            assert!(
                sound.duration.is_finite() && sound.duration >= 0.0,
                "duration {}",
                sound.duration
            );
            assert_eq!(sound.sample_count(), sample_count);
            assert_eq!(sound.size_in_bytes(), sample_count * 4);
            assert_eq!(
                sound.frame_count(),
                if channels == 0 {
                    0
                } else {
                    sample_count / channels as usize
                }
            );

            // `sample_at` is total: in range it is exactly the stored sample,
            // out of range (or a zero layout) it is exactly silence.
            for frame in [0usize, 1, frames, frames + 1, usize::MAX / 2, usize::MAX] {
                for channel in [0usize, 1, 7, usize::MAX] {
                    let value = sound.sample_at(frame, channel);
                    if channels == 0 || frame >= sound.frame_count() {
                        assert_eq!(value.to_bits(), 0.0f32.to_bits());
                    } else {
                        let expected = sound.samples
                            [frame * channels as usize + channel.min(channels as usize - 1)];
                        assert_eq!(value.to_bits(), expected.to_bits());
                    }
                }
            }
        }
    }

    #[test]
    fn sample_at_is_total_for_hostile_layouts_and_indices() {
        let mut rng = Rng::new(0x5A11_9A7E);
        for _ in 0..2_000 {
            let channels = rng.pick(&CHANNELS);
            let len = (rng.next_u32() % 64) as usize;
            let sound = Sound::new("s", SoundFormat::PCM16, rng.pick(&RATES), channels)
                .with_samples((0..len).map(|_| rng.pick(&HOSTILE)).collect());
            for _ in 0..32 {
                let frame = rng.pick(&[
                    0usize,
                    1,
                    2,
                    len,
                    len + 1,
                    usize::MAX / 2,
                    usize::MAX / 3,
                    usize::MAX,
                ]);
                let channel = rng.pick(&[0usize, 1, 2, 7, usize::MAX]);
                let value = sound.sample_at(frame, channel);
                if channels == 0 || frame >= sound.frame_count() {
                    assert_eq!(value.to_bits(), 0.0f32.to_bits());
                } else {
                    let expected = sound.samples
                        [frame * channels as usize + channel.min(channels as usize - 1)];
                    assert_eq!(value.to_bits(), expected.to_bits());
                }
            }
        }
    }

    #[test]
    fn the_sound_sweep_replays_bit_exactly() {
        fn run(seed: u32) -> Vec<u32> {
            let mut rng = Rng::new(seed);
            let mut bits = Vec::new();
            for _ in 0..1_000 {
                let sound = Sound::new(
                    "replay",
                    SoundFormat::PCM16,
                    rng.pick(&RATES),
                    rng.pick(&CHANNELS),
                )
                .with_samples((0..32).map(|_| rng.pick(&HOSTILE)).collect())
                .with_volume(rng.pick(&HOSTILE))
                .with_pitch(rng.pick(&HOSTILE))
                .with_distance_range(rng.pick(&HOSTILE), rng.pick(&HOSTILE))
                .with_position(hostile_vec3(&mut rng))
                .with_velocity(hostile_vec3(&mut rng));
                bits.extend([
                    sound.duration.to_bits(),
                    sound.volume.to_bits(),
                    sound.pitch.to_bits(),
                    sound.min_distance.to_bits(),
                    sound.max_distance.to_bits(),
                    sound.position.x.to_bits(),
                    sound.velocity.z.to_bits(),
                ]);
                for frame in [0usize, 1, 7, 8, usize::MAX / 3, usize::MAX] {
                    let channel = (rng.next_u32() % 9) as usize;
                    bits.push(sound.sample_at(frame, channel).to_bits());
                }
            }
            bits
        }
        assert_eq!(run(0x50D0_1234), run(0x50D0_1234), "same seed, same output");
        assert_ne!(run(0x50D0_1234), run(0x1234_50D0), "the seed must matter");
    }
}
