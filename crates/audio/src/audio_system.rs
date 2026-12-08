use std::collections::HashMap;

use parking_lot::RwLock;

use ow_math::Vec3;

use crate::channel::ChannelGroup;
use crate::listener::AudioListener;
use crate::mixer::{distance_attenuation, doppler_pitch, pan_gains, spatial_pan, LowPass, Voice};
use crate::reverb::Reverb;
use crate::sound::{PlaybackMode, Sound, SoundState};

#[derive(Debug, Clone)]
pub struct AudioConfig {
    pub sample_rate: u32,
    pub channels: u16,
    pub buffer_size: u32,
    pub max_voices: usize,
    pub master_volume: f32,
    pub doppler_factor: f32,
    pub speed_of_sound: f32,
}

impl Default for AudioConfig {
    fn default() -> Self {
        Self {
            sample_rate: 48000,
            channels: 2,
            buffer_size: 512,
            max_voices: 256,
            master_volume: 1.0,
            doppler_factor: 1.0,
            speed_of_sound: 343.3,
        }
    }
}

/// Software audio mixer.
///
/// The system owns the registered [`Sound`] assets and a list of active
/// voices. [`AudioSystem::mix_interleaved`] renders the voices into an
/// interleaved `f32` buffer; the platform output backend (for example the
/// prologue's `waveOut` stream) only has to pull buffers and hand them to the
/// device. Nothing here touches the operating system, so the whole mixer is
/// testable on any platform.
pub struct AudioSystem {
    config: AudioConfig,
    sounds: RwLock<HashMap<u32, Sound>>,
    listener: RwLock<AudioListener>,
    voices: RwLock<Vec<Voice>>,
    groups: RwLock<HashMap<ChannelGroup, GroupState>>,
    master_volume: RwLock<f32>,
    reverb: RwLock<Reverb>,
    next_sound_id: RwLock<u32>,
    next_voice_id: RwLock<u32>,
    is_initialized: RwLock<bool>,
}

#[derive(Debug, Clone, Copy)]
struct GroupState {
    volume: f32,
    muted: bool,
    solo: bool,
}

impl Default for GroupState {
    fn default() -> Self {
        Self {
            volume: 1.0,
            muted: false,
            solo: false,
        }
    }
}

impl AudioSystem {
    pub fn new(config: AudioConfig) -> Self {
        let master = config.master_volume;
        let reverb = Reverb::new(config.sample_rate);
        Self {
            config,
            sounds: RwLock::new(HashMap::new()),
            listener: RwLock::new(AudioListener::new()),
            voices: RwLock::new(Vec::new()),
            groups: RwLock::new(HashMap::new()),
            master_volume: RwLock::new(master),
            reverb: RwLock::new(reverb),
            next_sound_id: RwLock::new(0),
            next_voice_id: RwLock::new(0),
            is_initialized: RwLock::new(false),
        }
    }

    pub fn initialize(&self) -> bool {
        *self.is_initialized.write() = true;
        true
    }

    pub fn shutdown(&self) {
        self.stop_all();
        *self.is_initialized.write() = false;
    }

    pub fn is_initialized(&self) -> bool {
        *self.is_initialized.read()
    }

    // -- Assets ------------------------------------------------------------

    pub fn register_sound(&self, sound: Sound) -> u32 {
        let mut next_id = self.next_sound_id.write();
        let id = *next_id;
        *next_id += 1;
        self.sounds.write().insert(id, sound);
        id
    }

    pub fn unregister_sound(&self, id: u32) {
        self.stop_sound(id);
        self.sounds.write().remove(&id);
    }

    pub fn get_sound(&self, id: u32) -> Option<Sound> {
        self.sounds.read().get(&id).cloned()
    }

    // -- Voice control -----------------------------------------------------

    /// Starts a new voice for `id` on the master bus. `position` makes it a
    /// 3D emitter.
    pub fn play_sound(&self, id: u32, position: Option<Vec3>) -> bool {
        self.play_sound_on(id, position, ChannelGroup::Master)
    }

    /// Starts a new voice routed to a specific mixer bus.
    pub fn play_sound_on(&self, id: u32, position: Option<Vec3>, group: ChannelGroup) -> bool {
        self.start_voice(id, position, None, group)
    }

    /// Starts a voice that loops regardless of the asset's playback mode.
    pub fn play_looping_sound(&self, id: u32, position: Option<Vec3>) -> bool {
        self.start_voice(id, position, Some(true), ChannelGroup::Master)
    }

    /// Looping variant routed to a specific bus.
    pub fn play_looping_sound_on(
        &self,
        id: u32,
        position: Option<Vec3>,
        group: ChannelGroup,
    ) -> bool {
        self.start_voice(id, position, Some(true), group)
    }

    fn start_voice(
        &self,
        id: u32,
        position: Option<Vec3>,
        force_loop: Option<bool>,
        group: ChannelGroup,
    ) -> bool {
        let mut voices = self.voices.write();
        let sounds = self.sounds.read();
        let Some(sound) = sounds.get(&id) else {
            return false;
        };
        if sound.samples.is_empty() {
            return false;
        }

        if voices.len() >= self.config.max_voices {
            // Steal the oldest voice; looping beds are re-created by the game
            // when needed, and dropping the oldest keeps the newest audible.
            voices.remove(0);
        }

        let voice_id = {
            let mut next = self.next_voice_id.write();
            let v = *next;
            *next += 1;
            v
        };
        voices.push(Voice {
            id: voice_id,
            sound_id: id,
            state: SoundState::Playing,
            cursor: 0.0,
            volume: 1.0,
            pitch: 1.0,
            looping: force_loop.unwrap_or(sound.playback_mode == PlaybackMode::Loop),
            position,
            velocity: Vec3::ZERO,
            group,
            low_pass_hz: 20_000.0,
            filter: LowPass::default(),
        });
        true
    }

    pub fn stop_sound(&self, id: u32) {
        self.voices.write().retain(|v| v.sound_id != id);
    }

    pub fn stop_all(&self) {
        self.voices.write().clear();
    }

    pub fn pause_sound(&self, id: u32) {
        for voice in self.voices.write().iter_mut() {
            if voice.sound_id == id && voice.state == SoundState::Playing {
                voice.state = SoundState::Paused;
            }
        }
    }

    pub fn resume_sound(&self, id: u32) {
        for voice in self.voices.write().iter_mut() {
            if voice.sound_id == id && voice.state == SoundState::Paused {
                voice.state = SoundState::Playing;
            }
        }
    }

    pub fn set_sound_volume(&self, id: u32, volume: f32) {
        let volume = volume.clamp(0.0, 1.0);
        for voice in self.voices.write().iter_mut() {
            if voice.sound_id == id {
                voice.volume = volume;
            }
        }
    }

    pub fn set_sound_pitch(&self, id: u32, pitch: f32) {
        let pitch = pitch.max(0.0);
        for voice in self.voices.write().iter_mut() {
            if voice.sound_id == id {
                voice.pitch = pitch;
            }
        }
    }

    /// Moves every live voice of `id`; `None` turns them back into 2D beds.
    pub fn set_sound_position(&self, id: u32, position: Option<Vec3>) {
        for voice in self.voices.write().iter_mut() {
            if voice.sound_id == id {
                voice.position = position;
            }
        }
    }

    /// Sets the world velocity used by the Doppler shift.
    pub fn set_sound_velocity(&self, id: u32, velocity: Vec3) {
        for voice in self.voices.write().iter_mut() {
            if voice.sound_id == id {
                voice.velocity = velocity;
            }
        }
    }

    /// Sets a one-pole low-pass cutoff (Hz); values at/above Nyquist bypass it.
    pub fn set_sound_low_pass(&self, id: u32, cutoff_hz: f32) {
        let cutoff = if cutoff_hz.is_finite() {
            cutoff_hz.clamp(0.0, 48_000.0)
        } else {
            20_000.0
        };
        for voice in self.voices.write().iter_mut() {
            if voice.sound_id == id {
                voice.low_pass_hz = cutoff;
            }
        }
    }

    /// Re-routes every live voice of `id` to another bus.
    pub fn set_sound_group(&self, id: u32, group: ChannelGroup) {
        for voice in self.voices.write().iter_mut() {
            if voice.sound_id == id {
                voice.group = group;
            }
        }
    }

    // -- Mixer buses -------------------------------------------------------

    pub fn set_group_volume(&self, group: ChannelGroup, volume: f32) {
        self.groups.write().entry(group).or_default().volume = volume.clamp(0.0, 1.0);
    }

    pub fn set_group_muted(&self, group: ChannelGroup, muted: bool) {
        self.groups.write().entry(group).or_default().muted = muted;
    }

    pub fn set_group_solo(&self, group: ChannelGroup, solo: bool) {
        self.groups.write().entry(group).or_default().solo = solo;
    }

    pub fn group_volume(&self, group: ChannelGroup) -> f32 {
        self.groups.read().get(&group).map_or(1.0, |g| g.volume)
    }

    /// Effective gain of a bus, including mute and solo rules.
    fn group_gain(groups: &HashMap<ChannelGroup, GroupState>, group: ChannelGroup) -> f32 {
        let any_solo = groups.values().any(|g| g.solo);
        match groups.get(&group) {
            Some(g) if g.muted => 0.0,
            Some(g) if any_solo && !g.solo => 0.0,
            Some(g) => g.volume,
            None if any_solo => 0.0,
            None => 1.0,
        }
    }

    pub fn voice_count(&self) -> usize {
        self.voices.read().len()
    }

    pub fn playing_voice_count(&self) -> usize {
        self.voices.read().iter().filter(|v| v.is_playing()).count()
    }

    // -- Listener ----------------------------------------------------------

    pub fn set_listener_position(&self, position: Vec3) {
        self.listener.write().position = position;
    }

    pub fn set_listener_orientation(&self, forward: Vec3, up: Vec3) {
        let mut listener = self.listener.write();
        listener.forward = forward.normalize();
        listener.up = up.normalize();
    }

    pub fn set_listener_velocity(&self, velocity: Vec3) {
        self.listener.write().velocity = velocity;
    }

    pub fn get_listener(&self) -> AudioListener {
        self.listener.read().clone()
    }

    pub fn set_master_volume(&self, volume: f32) {
        *self.master_volume.write() = volume.clamp(0.0, 1.0);
    }

    pub fn master_volume(&self) -> f32 {
        *self.master_volume.read()
    }

    /// Sets the reverb send amount: `0` is fully dry, `1` fully wet.
    pub fn set_reverb_wet(&self, wet: f32) {
        self.reverb.write().set_wet(wet);
    }

    pub fn sound_count(&self) -> usize {
        self.sounds.read().len()
    }

    pub fn config(&self) -> &AudioConfig {
        &self.config
    }

    // -- Mixing ------------------------------------------------------------

    /// Renders active voices into an interleaved `f32` buffer and returns the
    /// number of frames written. The mixer never allocates.
    pub fn mix_interleaved(&self, out: &mut [f32]) -> usize {
        let channels = self.config.channels.max(1) as usize;
        let frames = out.len() / channels;
        out.fill(0.0);
        if frames == 0 {
            return 0;
        }

        let listener = self.listener.read().clone();
        let right = listener.get_right();
        let master = *self.master_volume.read() * listener.volume;
        let groups = self.groups.read();

        let mut voices = self.voices.write();
        let sounds = self.sounds.read();

        for voice in voices.iter_mut() {
            if !voice.is_playing() {
                continue;
            }
            let Some(sound) = sounds.get(&voice.sound_id) else {
                voice.state = SoundState::Stopped;
                continue;
            };
            let sound_frames = sound.frame_count();
            if sound_frames == 0 {
                voice.state = SoundState::Stopped;
                continue;
            }

            let mut gain = voice.volume * sound.volume * master;
            gain *= Self::group_gain(&groups, voice.group);
            let (mut gain_left, mut gain_right) = (1.0f32, 1.0f32);
            let mut doppler = 1.0f32;
            if let Some(position) = voice.position {
                let relative = position - listener.position;
                let distance = relative.length();
                gain *= distance_attenuation(distance, sound.min_distance, sound.max_distance);
                let (l, r) = pan_gains(spatial_pan(relative, right));
                gain_left = l;
                gain_right = r;
                doppler = doppler_pitch(
                    position,
                    voice.velocity,
                    listener.position,
                    listener.velocity,
                    self.config.speed_of_sound,
                    self.config.doppler_factor,
                );
            }

            let step = sound.sample_rate as f64
                / self.config.sample_rate.max(1) as f64
                * (voice.pitch * doppler) as f64;

            if gain <= 1.0e-6 {
                // Still advance the cursor so a paused-until-audible source
                // does not restart from the beginning every frame.
                voice.cursor += step * frames as f64;
                if !voice.looping && voice.cursor >= sound_frames as f64 {
                    voice.state = SoundState::Stopped;
                } else if voice.looping {
                    voice.cursor %= sound_frames as f64;
                }
                continue;
            }

            let source_channels = sound.channels.max(1) as usize;

            for frame in 0..frames {
                if voice.cursor >= sound_frames as f64 {
                    if voice.looping {
                        voice.cursor %= sound_frames as f64;
                    } else {
                        voice.state = SoundState::Stopped;
                        break;
                    }
                }
                let index = voice.cursor as usize;
                let frac = (voice.cursor - index as f64) as f32;
                let next = if index + 1 < sound_frames {
                    index + 1
                } else if voice.looping {
                    0
                } else {
                    index
                };

                let left0 = sound.sample_at(index, 0);
                let left1 = sound.sample_at(next, 0);
                let left = left0 + (left1 - left0) * frac;
                let right_sample = if source_channels >= 2 {
                    let right0 = sound.sample_at(index, 1);
                    let right1 = sound.sample_at(next, 1);
                    right0 + (right1 - right0) * frac
                } else {
                    left
                };
                let (left, right_sample) = voice.filter.process(
                    voice.low_pass_hz,
                    self.config.sample_rate as f32,
                    left,
                    right_sample,
                );

                if channels == 1 {
                    out[frame] += (left + right_sample) * 0.5 * gain;
                } else {
                    out[frame * channels] += left * gain * gain_left;
                    out[frame * channels + 1] += right_sample * gain * gain_right;
                }
                voice.cursor += step;
            }
        }

        voices.retain(|v| v.state != SoundState::Stopped);
        drop(sounds);
        drop(voices);

        let mut reverb = self.reverb.write();
        if reverb.wet() > 0.0 {
            if channels == 1 {
                for sample in out.iter_mut() {
                    let (left, right) = reverb.process(*sample, *sample);
                    *sample = (left + right) * 0.5;
                }
            } else {
                for frame in out.chunks_mut(channels) {
                    if frame.len() < 2 {
                        break;
                    }
                    let (left, right) = reverb.process(frame[0], frame[1]);
                    frame[0] = left;
                    frame[1] = right;
                }
            }
        }
        drop(reverb);

        for sample in out.iter_mut() {
            *sample = sample.clamp(-1.0, 1.0);
        }
        frames
    }
}

impl Default for AudioSystem {
    fn default() -> Self {
        Self::new(AudioConfig::default())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sound::SoundFormat;
    use std::f32::consts::TAU;

    fn tone(rate: u32, seconds: f32, freq: f32) -> Sound {
        let count = (rate as f32 * seconds) as usize;
        let samples = (0..count)
            .map(|i| (i as f32 / rate as f32 * freq * TAU).sin() * 0.5)
            .collect();
        Sound::new("tone", SoundFormat::PCM16, rate, 1).with_samples(samples)
    }

    fn impulse(rate: u32) -> Sound {
        Sound::new("impulse", SoundFormat::PCM16, rate, 1).with_samples(vec![1.0])
    }

    fn rms(samples: &[f32]) -> f32 {
        (samples.iter().map(|s| s * s).sum::<f32>() / samples.len().max(1) as f32).sqrt()
    }

    #[test]
    fn mixes_a_registered_sound() {
        let system = AudioSystem::new(AudioConfig {
            sample_rate: 48000,
            channels: 2,
            ..Default::default()
        });
        let id = system.register_sound(tone(48000, 1.0, 440.0));
        assert!(system.play_sound(id, None));
        assert_eq!(system.playing_voice_count(), 1);

        let mut out = vec![0.0; 480 * 2];
        assert_eq!(system.mix_interleaved(&mut out), 480);
        assert!(rms(&out) > 0.1, "expected audible output");
        assert_eq!(system.playing_voice_count(), 1);
    }

    #[test]
    fn one_shot_stops_at_the_end() {
        let system = AudioSystem::default();
        let id = system.register_sound(tone(48000, 0.01, 440.0));
        assert!(system.play_sound(id, None));
        let mut out = vec![0.0; 4800 * 2];
        system.mix_interleaved(&mut out);
        assert_eq!(system.voice_count(), 0);
    }

    #[test]
    fn looping_voice_wraps() {
        let system = AudioSystem::default();
        let id = system.register_sound(tone(48000, 0.01, 440.0));
        assert!(system.play_looping_sound(id, None));
        let mut out = vec![0.0; 48000 * 2];
        system.mix_interleaved(&mut out);
        assert_eq!(system.playing_voice_count(), 1);
    }

    #[test]
    fn panning_puts_a_right_source_in_the_right_channel() {
        let system = AudioSystem::new(AudioConfig {
            sample_rate: 48000,
            channels: 2,
            ..Default::default()
        });
        system.set_listener_orientation(Vec3::FORWARD, Vec3::UP);
        let id = system.register_sound(tone(48000, 0.5, 300.0));
        // The listener's right vector when facing +Z is -X, so -X is "right".
        assert!(system.play_sound(id, Some(Vec3::new(-10.0, 0.0, 0.0))));

        let mut out = vec![0.0; 2400 * 2];
        system.mix_interleaved(&mut out);
        let left: Vec<f32> = out.iter().step_by(2).copied().collect();
        let right: Vec<f32> = out.iter().skip(1).step_by(2).copied().collect();
        assert!(rms(&right) > rms(&left) * 4.0, "right {} left {}", rms(&right), rms(&left));
    }

    #[test]
    fn distance_falls_off_to_silence() {
        let system = AudioSystem::default();
        let mut sound = tone(48000, 0.5, 300.0);
        sound.min_distance = 1.0;
        sound.max_distance = 20.0;
        let id = system.register_sound(sound);
        assert!(system.play_sound(id, Some(Vec3::new(500.0, 0.0, 0.0))));
        let mut out = vec![0.0; 480 * 2];
        system.mix_interleaved(&mut out);
        assert_eq!(rms(&out), 0.0);
    }

    #[test]
    fn pause_resume_and_volume() {
        let system = AudioSystem::default();
        let id = system.register_sound(tone(48000, 1.0, 440.0));
        system.play_sound(id, None);
        system.pause_sound(id);
        assert_eq!(system.playing_voice_count(), 0);
        let mut out = vec![0.0; 480 * 2];
        system.mix_interleaved(&mut out);
        assert_eq!(rms(&out), 0.0);
        system.resume_sound(id);
        assert_eq!(system.playing_voice_count(), 1);
        system.set_sound_volume(id, 0.0);
        system.mix_interleaved(&mut out);
        assert_eq!(rms(&out), 0.0);
    }

    #[test]
    fn master_volume_scales_output() {
        let system = AudioSystem::default();
        let id = system.register_sound(tone(48000, 1.0, 440.0));
        system.play_sound(id, None);
        let mut loud = vec![0.0; 480 * 2];
        system.mix_interleaved(&mut loud);

        system.set_master_volume(0.25);
        system.play_sound(id, None);
        let mut quiet = vec![0.0; 480 * 2];
        system.mix_interleaved(&mut quiet);
        assert!(rms(&quiet) < rms(&loud));
    }

    #[test]
    fn group_buses_mute_and_solo() {
        use crate::channel::ChannelGroup;

        let system = AudioSystem::default();
        let id = system.register_sound(tone(48000, 1.0, 440.0));
        system.play_sound_on(id, None, ChannelGroup::SFX);
        system.set_group_volume(ChannelGroup::SFX, 0.0);
        let mut out = vec![0.0; 480 * 2];
        system.mix_interleaved(&mut out);
        assert_eq!(rms(&out), 0.0);

        system.set_group_volume(ChannelGroup::SFX, 1.0);
        system.set_group_muted(ChannelGroup::SFX, true);
        system.play_sound_on(id, None, ChannelGroup::SFX);
        system.mix_interleaved(&mut out);
        assert_eq!(rms(&out), 0.0);

        system.set_group_muted(ChannelGroup::SFX, false);
        system.set_group_solo(ChannelGroup::Music, true);
        system.play_sound_on(id, None, ChannelGroup::SFX);
        system.mix_interleaved(&mut out);
        assert_eq!(rms(&out), 0.0, "a solo elsewhere silences non-solo buses");

        system.set_group_solo(ChannelGroup::Music, false);
        system.play_sound_on(id, None, ChannelGroup::SFX);
        system.mix_interleaved(&mut out);
        assert!(rms(&out) > 0.1);
    }

    #[test]
    fn low_pass_dampens_a_high_tone() {
        let system = AudioSystem::default();
        let id = system.register_sound(tone(48000, 1.0, 10_000.0));
        system.play_sound(id, None);
        let mut full = vec![0.0; 480 * 2];
        system.mix_interleaved(&mut full);

        system.stop_sound(id);
        system.play_sound(id, None);
        system.set_sound_low_pass(id, 300.0);
        let mut filtered = vec![0.0; 480 * 2];
        system.mix_interleaved(&mut filtered);
        assert!(
            rms(&filtered) < rms(&full) * 0.5,
            "filtered {} vs full {}",
            rms(&filtered),
            rms(&full)
        );
    }

    #[test]
    fn reverb_wet_extends_the_tail() {
        let dry_system = AudioSystem::default();
        let dry_id = dry_system.register_sound(impulse(48000));
        assert!(dry_system.play_sound(dry_id, None));
        let mut dry = vec![0.0; 8192 * 2];
        dry_system.mix_interleaved(&mut dry);

        let wet_system = AudioSystem::default();
        wet_system.set_reverb_wet(1.0);
        let wet_id = wet_system.register_sound(impulse(48000));
        assert!(wet_system.play_sound(wet_id, None));
        let mut wet = vec![0.0; 8192 * 2];
        wet_system.mix_interleaved(&mut wet);

        // A one-frame impulse leaves the dry mix silent after the first frame.
        assert!(dry.iter().skip(2).all(|s| *s == 0.0));
        // The reverb tail keeps ringing long after the source is gone.
        assert!(wet.iter().all(|s| s.is_finite()));
        let last_dry = dry.iter().rposition(|s| *s != 0.0).unwrap();
        let last_wet = wet.iter().rposition(|s| *s != 0.0).unwrap();
        assert!(
            last_wet > last_dry + 1000,
            "wet tail ends at {last_wet}, dry at {last_dry}"
        );
        assert_ne!(dry, wet);
    }

    #[test]
    fn doppler_slows_a_receding_voice() {
        fn crossings(buf: &[f32]) -> usize {
            // Left channel only.
            buf.iter()
                .step_by(2)
                .collect::<Vec<_>>()
                .windows(2)
                .filter(|w| *w[0] <= 0.0 && *w[1] > 0.0)
                .count()
        }

        let system = AudioSystem::default();
        system.set_listener_orientation(Vec3::FORWARD, Vec3::UP);
        let id = system.register_sound(tone(48000, 2.0, 440.0));

        system.play_sound(id, Some(Vec3::new(0.0, 0.0, 10.0)));
        let mut still = vec![0.0; 9600 * 2];
        system.mix_interleaved(&mut still);

        system.stop_sound(id);
        system.play_sound(id, Some(Vec3::new(0.0, 0.0, 10.0)));
        system.set_sound_velocity(id, Vec3::new(0.0, 0.0, 80.0));
        let mut receding = vec![0.0; 9600 * 2];
        system.mix_interleaved(&mut receding);

        assert!(
            crossings(&receding) < crossings(&still),
            "receding {} vs still {}",
            crossings(&receding),
            crossings(&still)
        );
    }
}
