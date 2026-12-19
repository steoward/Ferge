//! Software audio mixer: voices, buses, spatialisation and reverb.
//!
//! # Intentional behaviour changes
//!
//! - Playback pitch is clamped to `0.01..=8.0` (non-finite values are
//!   neutral). A zero pitch used to freeze the voice cursor forever.
//! - Distance attenuation uses at least a one metre reference distance. That
//!   fixes `min_distance = 0` (previously silence everywhere) and also
//!   slightly raises the curve for `0 < min_distance < 1`.
//! - At a full voice cap, a newcomer less audible than the least audible
//!   incumbent is refused (`play_sound*` returns `false`) instead of
//!   evicting it.
//!
//! # Lock order
//!
//! Shared snapshot locks are always taken before the voice lock:
//! `sounds`/`listener`/`groups` -> `voices`. `start_voice` builds its steal
//! snapshot first, `mix_interleaved` holds `groups` across its `voices`
//! acquisition, and only leaf counters are locked while `voices` is held.
//! `lock_acquisition_order_is_pinned` and
//! `start_voice_never_holds_the_voice_lock_while_snapshotting` enforce this.

use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};

use parking_lot::RwLock;

use ow_math::Vec3;

use crate::channel::ChannelGroup;
use crate::listener::AudioListener;
use crate::master_bus::{CompressorSettings, EqBand, MasterBus};
use crate::mixer::{
    distance_attenuation, doppler_pitch, pan_gains, sanitize_direction, sanitize_vec3, spatial_pan,
    LowPass, OcclusionParams, Voice,
};
use crate::reverb::Reverb;
use crate::reverb_zone::{blend_reverb_send, ReverbZone};
use crate::sound::{PlaybackMode, Sound, SoundState};

#[derive(Debug, Clone)]
pub struct AudioConfig {
    pub sample_rate: u32,
    /// Output channel count. Panned voices fill channels 0 (left) and
    /// 1 (right); any further channels receive the centre (mono) mix, so
    /// surround layouts are not silent.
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
    reverb_zones: RwLock<Vec<(u32, ReverbZone)>>,
    /// Master-bus DSP (EQ, compressor, limiter); bypassed by default.
    master_bus: RwLock<MasterBus>,
    next_sound_id: RwLock<u32>,
    next_voice_id: RwLock<u32>,
    next_zone_id: RwLock<u32>,
    /// Priority preset for future voices of a sound id, applied at admission
    /// (see [`AudioSystem::set_sound_admission_priority`]). Read before the
    /// `voices` lock, like the other per-sound state.
    admission_priorities: RwLock<HashMap<u32, f32>>,
    /// Live voice cap; starts at [`AudioConfig::max_voices`].
    voice_cap: AtomicUsize,
    is_initialized: RwLock<bool>,
    /// Test-only count of audibility snapshots, proving the map is only built
    /// when a steal is actually possible. Per system, so tests running in
    /// parallel cannot observe each other's counts.
    #[cfg(test)]
    audibility_snapshots: AtomicUsize,
}

#[derive(Debug, Clone, Copy)]
struct GroupState {
    volume: f32,
    muted: bool,
    solo: bool,
}

/// The sound properties that matter when ranking voices for stealing.
#[derive(Debug, Clone, Copy)]
struct Audibility {
    volume: f32,
    min_distance: f32,
    max_distance: f32,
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

/// Clamps a caller-supplied factor to `0..=1`; non-finite values are clear.
fn sanitize_unit(value: f32) -> f32 {
    if value.is_finite() {
        value.clamp(0.0, 1.0)
    } else {
        0.0
    }
}

/// Priority is a non-negative weight; garbage becomes neutral.
fn sanitize_priority(priority: f32) -> f32 {
    if priority.is_finite() {
        priority.max(0.0)
    } else {
        0.0
    }
}

/// Playback pitch: finite and strictly positive, otherwise the mixer would
/// freeze the voice cursor. Non-finite values are neutral.
fn sanitize_pitch(pitch: f32) -> f32 {
    Sound::sanitize_pitch(pitch)
}

/// Takes the next id from a monotonic counter.
///
/// Ids are never reused, so a wrapped counter would hand out an id that is
/// still live: a sound registration would silently overwrite the existing
/// sound, a reverb-zone removal would delete both aliases, and a voice id
/// would collide in the public `voice_ids`/`set_voice_*` surface. Once the
/// counter reaches `u32::MAX` this panics instead of wrapping (the panic
/// happens before the id is used, so no live entry is clobbered); `u32::MAX`
/// itself is therefore never handed out.
fn allocate_id(counter: &RwLock<u32>, what: &str) -> u32 {
    let mut next = counter.write();
    let id = *next;
    match id.checked_add(1) {
        Some(next_id) => *next = next_id,
        None => panic!("AudioSystem: {what} id space exhausted"),
    }
    id
}

impl AudioSystem {
    pub fn new(config: AudioConfig) -> Self {
        let master = sanitize_unit(config.master_volume);
        let reverb = Reverb::new(config.sample_rate);
        let master_bus = MasterBus::new(config.sample_rate as f32);
        let voice_cap = config.max_voices;
        Self {
            config,
            sounds: RwLock::new(HashMap::new()),
            listener: RwLock::new(AudioListener::new()),
            voices: RwLock::new(Vec::new()),
            groups: RwLock::new(HashMap::new()),
            master_volume: RwLock::new(master),
            reverb: RwLock::new(reverb),
            reverb_zones: RwLock::new(Vec::new()),
            master_bus: RwLock::new(master_bus),
            next_sound_id: RwLock::new(0),
            next_voice_id: RwLock::new(0),
            next_zone_id: RwLock::new(0),
            admission_priorities: RwLock::new(HashMap::new()),
            voice_cap: AtomicUsize::new(voice_cap),
            is_initialized: RwLock::new(false),
            #[cfg(test)]
            audibility_snapshots: AtomicUsize::new(0),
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

    /// Registers a sound and returns its id.
    ///
    /// Ids are never reused; at the `u32` ceiling this panics rather than
    /// handing out an id that would overwrite a live sound (see
    /// [`allocate_id`]).
    pub fn register_sound(&self, sound: Sound) -> u32 {
        let id = allocate_id(&self.next_sound_id, "sound");
        self.sounds.write().insert(id, sound);
        id
    }

    pub fn unregister_sound(&self, id: u32) {
        self.stop_sound(id);
        self.sounds.write().remove(&id);
        self.admission_priorities.write().remove(&id);
    }

    pub fn get_sound(&self, id: u32) -> Option<Sound> {
        self.sounds.read().get(&id).cloned()
    }

    // -- Voice control -----------------------------------------------------

    /// Starts a new voice for `id` on the master bus. `position` makes it a
    /// 3D emitter; a non-finite position is rejected (`false`) rather than
    /// being admitted as a full-volume 2D bed.
    ///
    /// When the voice cap is full the newcomer is scored as a fresh voice
    /// (volume `1`, no occlusion, priority from
    /// [`Self::set_sound_admission_priority`], `0` by default):
    /// [`Self::set_sound_priority`] only raises live voices, so an incumbent
    /// keeps its priority advantage over a future voice unless the caller
    /// presets one. A paused incumbent scores zero audibility and can be
    /// evicted by any newcomer, which frees its slot.
    pub fn play_sound(&self, id: u32, position: Option<Vec3>) -> bool {
        self.play_sound_on(id, position, ChannelGroup::Master)
    }

    /// Starts a new voice routed to a specific mixer bus.
    ///
    /// Shares [`Self::play_sound`]'s admission contract: a non-finite
    /// `position` is rejected (`false`) and a full voice cap may refuse a
    /// newcomer that is less audible than the voices already playing.
    pub fn play_sound_on(&self, id: u32, position: Option<Vec3>, group: ChannelGroup) -> bool {
        self.start_voice(id, position, None, group)
    }

    /// Starts a voice that loops regardless of the asset's playback mode.
    ///
    /// Shares [`Self::play_sound`]'s admission contract: a non-finite
    /// `position` is rejected (`false`) and a full voice cap may refuse a
    /// newcomer that is less audible than the voices already playing.
    pub fn play_looping_sound(&self, id: u32, position: Option<Vec3>) -> bool {
        self.start_voice(id, position, Some(true), ChannelGroup::Master)
    }

    /// Looping variant routed to a specific bus.
    ///
    /// Shares [`Self::play_sound`]'s admission contract: a non-finite
    /// `position` is rejected (`false`) and a full voice cap may refuse a
    /// newcomer that is less audible than the voices already playing.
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
        let cap = self.voice_cap();
        if cap == 0 {
            return false;
        }

        // A non-finite position is garbage, not a request for a 2D bed:
        // `set_sound_position` also ignores it. Reject the play instead of
        // admitting the voice as a full-volume bed that can evict a real one.
        let position = match position {
            Some(p) if p.x.is_finite() && p.y.is_finite() && p.z.is_finite() => Some(p),
            Some(_) => return false,
            None => None,
        };

        let (playback_mode, sound_audibility) = {
            let sounds = self.sounds.read();
            let Some(sound) = sounds.get(&id) else {
                return false;
            };
            // A zero sample rate would make the playback step zero and freeze
            // the voice forever; a zero frame count (empty samples or
            // `channels == 0`) would only be stopped again on the first mix,
            // so it must not be admitted in the first place.
            if sound.sample_rate == 0 || sound.frame_count() == 0 {
                return false;
            }
            (
                sound.playback_mode,
                Audibility {
                    volume: sound.volume,
                    min_distance: sound.min_distance,
                    max_distance: sound.max_distance,
                },
            )
        };

        // A caller can preset the priority of a future voice (for example the
        // radio bed restarting under a full cap). Unlike `set_sound_priority`,
        // which only raises live voices, this preset is part of the admission
        // score below and of the voice that is created. It is read before the
        // `voices` lock, so lock order is unchanged.
        let admission_priority = self
            .admission_priorities
            .read()
            .get(&id)
            .copied()
            .unwrap_or(0.0);

        // Laziness (AU-10): only snapshot the shared state when the cap is
        // full. Snapshot before taking the voice lock so building it never
        // stalls the mixer, and so lock order stays
        // `sounds/listener/groups` -> `voices`, matching `mix_interleaved`.
        let steal_state = if self.voices.read().len() >= cap {
            #[cfg(test)]
            self.audibility_snapshots.fetch_add(1, Ordering::SeqCst);
            let audibility: HashMap<u32, Audibility> = {
                let sounds = self.sounds.read();
                sounds
                    .iter()
                    .map(|(sound_id, sound)| {
                        (
                            *sound_id,
                            Audibility {
                                volume: sound.volume,
                                min_distance: sound.min_distance,
                                max_distance: sound.max_distance,
                            },
                        )
                    })
                    .collect()
            };
            let listener_position = self.listener.read().position;
            let groups = self.groups.read().clone();
            Some((audibility, listener_position, groups))
        } else {
            None
        };

        let mut voices = self.voices.write();
        // The cap may have changed while the snapshot was built; a stale
        // snapshot is harmless, but a zero cap must still refuse admission.
        if self.voice_cap() == 0 {
            return false;
        }
        match steal_state {
            Some((audibility, listener_position, groups)) if voices.len() >= cap => {
                // The newcomer is scored exactly like an incumbent: a silent
                // far voice must not evict an audible near one.
                let candidate = Self::audibility_score(
                    1.0,
                    Some(&sound_audibility),
                    position,
                    admission_priority,
                    1.0,
                    group,
                    listener_position,
                    &groups,
                );

                // Admission: only steal when the newcomer would be missed at
                // least as much as the least audible incumbent.
                let victim_score = Self::least_audible_voice(
                    &voices,
                    &audibility,
                    listener_position,
                    &groups,
                )
                .map(|index| {
                    let victim = &voices[index];
                    Self::voice_audibility(
                        victim,
                        audibility.get(&victim.sound_id),
                        listener_position,
                        &groups,
                    )
                })
                .unwrap_or(0.0);
                if candidate < victim_score {
                    return false;
                }

                // Enforce the cap (it may have been lowered since the last mix).
                while voices.len() >= cap {
                    let Some(index) = Self::least_audible_voice(
                        &voices,
                        &audibility,
                        listener_position,
                        &groups,
                    ) else {
                        break;
                    };
                    voices.remove(index);
                }
            }
            Some(_) => {}
            // The cap shrank between the pre-check and the lock; refuse
            // rather than exceed it. The next call steals with fresh state.
            None if voices.len() >= cap => return false,
            None => {}
        }

        // Never reuse a voice id: the public `voice_ids`/`set_voice_*` surface
        // keys on it. At the `u32` ceiling this panics instead of aliasing a
        // live voice (see `allocate_id`).
        let voice_id = allocate_id(&self.next_voice_id, "voice");
        voices.push(Voice {
            id: voice_id,
            sound_id: id,
            state: SoundState::Playing,
            cursor: 0.0,
            volume: 1.0,
            pitch: 1.0,
            looping: force_loop.unwrap_or(playback_mode == PlaybackMode::Loop),
            position,
            velocity: Vec3::ZERO,
            group,
            low_pass_hz: 20_000.0,
            occlusion: 0.0,
            occlusion_params: OcclusionParams::default(),
            priority: admission_priority,
            filter: LowPass::default(),
        });
        true
    }

    /// Audibility shared by incumbents and new candidates: distance
    /// attenuation, mixer gains, occlusion and priority all scale it.
    #[allow(clippy::too_many_arguments)]
    fn audibility_score(
        volume: f32,
        sound: Option<&Audibility>,
        position: Option<Vec3>,
        priority: f32,
        occlusion_gain: f32,
        group: ChannelGroup,
        listener_position: Vec3,
        groups: &HashMap<ChannelGroup, GroupState>,
    ) -> f32 {
        let Some(sound) = sound else {
            return 0.0;
        };
        let volume = if volume.is_finite() { volume } else { 0.0 };
        let sound_volume = if sound.volume.is_finite() {
            sound.volume
        } else {
            0.0
        };
        let mut score = volume * sound_volume * Self::group_gain(groups, group);
        if let Some(position) = position {
            let distance = (position - listener_position).length();
            score *= distance_attenuation(distance, sound.min_distance, sound.max_distance);
        }
        score *= if occlusion_gain.is_finite() {
            occlusion_gain.max(0.0)
        } else {
            0.0
        };
        score *= 1.0 + priority.max(0.0);
        if score.is_finite() {
            score.max(0.0)
        } else {
            0.0
        }
    }

    /// Audibility used for voice stealing. Non-playing voices score zero.
    fn voice_audibility(
        voice: &Voice,
        sound: Option<&Audibility>,
        listener_position: Vec3,
        groups: &HashMap<ChannelGroup, GroupState>,
    ) -> f32 {
        if !voice.is_playing() {
            return 0.0;
        }
        Self::audibility_score(
            voice.volume,
            sound,
            voice.position,
            voice.priority,
            voice.occlusion_gain_and_cutoff().0,
            voice.group,
            listener_position,
            groups,
        )
    }

    /// Index of the voice that would be missed least. Ties break on priority
    /// and then on the lower (older) voice id, so stealing is deterministic.
    fn least_audible_voice(
        voices: &[Voice],
        sounds: &HashMap<u32, Audibility>,
        listener_position: Vec3,
        groups: &HashMap<ChannelGroup, GroupState>,
    ) -> Option<usize> {
        voices
            .iter()
            .enumerate()
            .min_by(|(_, a), (_, b)| {
                let score_a =
                    Self::voice_audibility(a, sounds.get(&a.sound_id), listener_position, groups);
                let score_b =
                    Self::voice_audibility(b, sounds.get(&b.sound_id), listener_position, groups);
                score_a
                    .total_cmp(&score_b)
                    .then(a.priority.total_cmp(&b.priority))
                    .then(a.id.cmp(&b.id))
            })
            .map(|(index, _)| index)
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

    /// Sets the per-sound volume; non-finite values silence it.
    pub fn set_sound_volume(&self, id: u32, volume: f32) {
        let volume = sanitize_unit(volume);
        for voice in self.voices.write().iter_mut() {
            if voice.sound_id == id {
                voice.volume = volume;
            }
        }
    }

    /// Sets the playback pitch for every live voice of `id`.
    ///
    /// The supported range is `0.01..=8.0` (0.01 = two octaves down, 8.0 =
    /// three octaves up): finite values outside it are clamped to the bound, so
    /// a rate above 8x plays at 8x rather than running away, and a zero or
    /// negative rate becomes the lower bound. A non-finite value restores 1.0
    /// instead of silencing the voice.
    pub fn set_sound_pitch(&self, id: u32, pitch: f32) {
        let pitch = sanitize_pitch(pitch);
        for voice in self.voices.write().iter_mut() {
            if voice.sound_id == id {
                voice.pitch = pitch;
            }
        }
    }

    /// Moves every live voice of `id`; `None` turns them back into 2D beds.
    /// Non-finite positions are ignored.
    pub fn set_sound_position(&self, id: u32, position: Option<Vec3>) {
        for voice in self.voices.write().iter_mut() {
            if voice.sound_id != id {
                continue;
            }
            match position {
                Some(p) if p.x.is_finite() && p.y.is_finite() && p.z.is_finite() => {
                    voice.position = Some(p)
                }
                Some(_) => {}
                None => voice.position = None,
            }
        }
    }

    /// Sets the world velocity used by the Doppler shift; non-finite values
    /// become zero.
    pub fn set_sound_velocity(&self, id: u32, velocity: Vec3) {
        let velocity = sanitize_vec3(velocity, Vec3::ZERO);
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

    /// Sets the caller-supplied occlusion factor for every voice of `id`
    /// (`0` clear, `1` fully blocked).
    pub fn set_sound_occlusion(&self, id: u32, factor: f32) {
        let factor = sanitize_unit(factor);
        for voice in self.voices.write().iter_mut() {
            if voice.sound_id == id {
                voice.occlusion = factor;
            }
        }
    }

    /// Sets the occlusion mapping for every voice of `id`; hostile values are
    /// sanitised to the same ranges the mix uses.
    pub fn set_sound_occlusion_params(&self, id: u32, params: OcclusionParams) {
        let params = params.sanitized();
        for voice in self.voices.write().iter_mut() {
            if voice.sound_id == id {
                voice.occlusion_params = params;
            }
        }
    }

    /// Sets the occlusion factor of a single voice (see [`Self::voice_ids`]).
    pub fn set_voice_occlusion(&self, voice_id: u32, factor: f32) {
        let factor = sanitize_unit(factor);
        for voice in self.voices.write().iter_mut() {
            if voice.id == voice_id {
                voice.occlusion = factor;
            }
        }
    }

    /// Sets the stealing priority for every voice of `id`; higher survives
    /// longer when the voice cap is reached.
    pub fn set_sound_priority(&self, id: u32, priority: f32) {
        let priority = sanitize_priority(priority);
        for voice in self.voices.write().iter_mut() {
            if voice.sound_id == id {
                voice.priority = priority;
            }
        }
    }

    /// Presets the stealing priority of `id`'s future voices.
    ///
    /// [`Self::set_sound_priority`] only raises voices that already exist, so
    /// a sound that is started (or restarted) while the voice cap is full is
    /// otherwise scored as a fresh voice with priority `0` and can be refused
    /// even though it is meant to outrank ordinary SFX. The preset is part of
    /// the newcomer's admission score and becomes the priority of the voice it
    /// creates. The default is `0`, which keeps admission identical to the
    /// behaviour before this API existed. Values are sanitised like
    /// [`Self::set_sound_priority`]: non-finite becomes `0` and negative is
    /// clamped to `0`.
    pub fn set_sound_admission_priority(&self, id: u32, priority: f32) {
        self.admission_priorities
            .write()
            .insert(id, sanitize_priority(priority));
    }

    /// Sets the stealing priority of a single voice.
    pub fn set_voice_priority(&self, voice_id: u32, priority: f32) {
        let priority = sanitize_priority(priority);
        for voice in self.voices.write().iter_mut() {
            if voice.id == voice_id {
                voice.priority = priority;
            }
        }
    }

    /// Live voice ids in creation order (oldest first).
    pub fn voice_ids(&self) -> Vec<u32> {
        self.voices.read().iter().map(|v| v.id).collect()
    }

    /// Voice ids currently held for one sound, in creation order (oldest
    /// first).
    ///
    /// Voices that were stopped but not yet reclaimed by a mix (for example
    /// right after [`Self::set_voice_cap`]`(0)`) are still listed; use
    /// [`Self::is_sound_playing`] for liveness.
    pub fn voice_ids_for_sound(&self, id: u32) -> Vec<u32> {
        self.voices
            .read()
            .iter()
            .filter(|v| v.sound_id == id)
            .map(|v| v.id)
            .collect()
    }

    /// Whether any voice of `id` is currently playing.
    ///
    /// Reads the live voice table under the lock, so it turns false
    /// immediately after [`Self::set_voice_cap`]`(0)` stops the voices, even
    /// before the next mix reclaims them. A paused voice is not playing; use
    /// [`Self::is_sound_active`] when paused voices also count as present.
    pub fn is_sound_playing(&self, id: u32) -> bool {
        self.voices
            .read()
            .iter()
            .any(|v| v.sound_id == id && v.is_playing())
    }

    /// Whether any voice of `id` is still live, i.e. playing or paused.
    ///
    /// Unlike [`Self::is_sound_playing`], a paused voice counts: it still
    /// holds its slot and can be resumed, so a caller deciding whether to
    /// start a voice must not treat it as absent. Stopped voices awaiting
    /// reclamation by a mix (see [`Self::set_voice_cap`]) do not count.
    pub fn is_sound_active(&self, id: u32) -> bool {
        self.voices
            .read()
            .iter()
            .any(|v| v.sound_id == id && v.state != SoundState::Stopped)
    }

    /// Current voice cap; `0` means no new voice can start and existing ones
    /// are stopped (see [`Self::set_voice_cap`]).
    pub fn voice_cap(&self) -> usize {
        self.voice_cap.load(Ordering::Relaxed)
    }

    /// Changes the voice cap at runtime. Excess voices are stolen, least
    /// audible first, when the next voice starts.
    ///
    /// A cap of `0` stops every existing voice immediately (they are dropped
    /// from the list on the next mix) instead of leaving them mixing forever.
    pub fn set_voice_cap(&self, cap: usize) {
        self.voice_cap.store(cap, Ordering::Relaxed);
        if cap == 0 {
            for voice in self.voices.write().iter_mut() {
                voice.state = SoundState::Stopped;
            }
        }
    }

    // -- Mixer buses -------------------------------------------------------

    /// Sets a bus volume; non-finite values mute the bus.
    pub fn set_group_volume(&self, group: ChannelGroup, volume: f32) {
        self.groups.write().entry(group).or_default().volume = sanitize_unit(volume);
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

    /// Moves the listener; non-finite positions are ignored.
    pub fn set_listener_position(&self, position: Vec3) {
        let mut listener = self.listener.write();
        listener.position = sanitize_vec3(position, listener.position);
    }

    /// Re-orients the listener; degenerate directions keep the previous ones.
    pub fn set_listener_orientation(&self, forward: Vec3, up: Vec3) {
        let mut listener = self.listener.write();
        listener.forward = sanitize_direction(forward, listener.forward);
        listener.up = sanitize_direction(up, listener.up);
    }

    /// Sets the listener velocity for Doppler; non-finite values become zero.
    pub fn set_listener_velocity(&self, velocity: Vec3) {
        self.listener.write().velocity = sanitize_vec3(velocity, Vec3::ZERO);
    }

    pub fn get_listener(&self) -> AudioListener {
        self.listener.read().clone()
    }

    /// Sets the master volume; non-finite values mute the output.
    ///
    /// The fader is applied to the finished mix, *after* the master bus
    /// (EQ, compressor and limiter), so bus dynamics and the gain-reduction
    /// meter do not depend on it.
    pub fn set_master_volume(&self, volume: f32) {
        *self.master_volume.write() = sanitize_unit(volume);
    }

    pub fn master_volume(&self) -> f32 {
        *self.master_volume.read()
    }

    /// Sets the reverb send amount: `0` is fully dry, `1` fully wet.
    pub fn set_reverb_wet(&self, wet: f32) {
        self.reverb.write().set_wet(wet);
    }

    // -- Master bus DSP ----------------------------------------------------

    /// Configures one EQ section (frequency in Hz, gain in dB, Q). The
    /// section stays bypassed until [`Self::set_eq_enabled`] turns it on.
    ///
    /// Hostile values are clamped: frequency to `10 Hz..=0.45 * sample_rate`,
    /// gain to `-24..=24 dB` and Q to `0.1..=20` (the shelves cap Q at `2`,
    /// where it acts as the shelf slope).
    pub fn set_eq_section(&self, band: EqBand, frequency_hz: f32, gain_db: f32, q: f32) {
        self.master_bus
            .write()
            .eq_mut(band)
            .configure(frequency_hz, gain_db, q);
    }

    /// Turns one EQ section on or off.
    pub fn set_eq_enabled(&self, band: EqBand, enabled: bool) {
        self.master_bus.write().eq_mut(band).set_enabled(enabled);
    }

    pub fn eq_enabled(&self, band: EqBand) -> bool {
        self.master_bus.read().eq(band).enabled()
    }

    /// Replaces the master compressor settings; hostile values are sanitised
    /// when applied.
    pub fn set_compressor(&self, settings: CompressorSettings) {
        self.master_bus
            .write()
            .compressor_mut()
            .set_settings(settings);
    }

    pub fn compressor_settings(&self) -> CompressorSettings {
        self.master_bus.read().compressor().settings()
    }

    /// Current compressor gain reduction in dB (`0` means none; the meter
    /// reads zero while the compressor is bypassed and excludes makeup gain).
    pub fn compressor_gain_reduction_db(&self) -> f32 {
        self.master_bus.read().compressor().gain_reduction_db()
    }

    /// Turns the soft limiter on or off. Off (the default) leaves the final
    /// hard clamp as the only guard.
    pub fn set_limiter_enabled(&self, enabled: bool) {
        self.master_bus.write().limiter_mut().set_enabled(enabled);
    }

    pub fn limiter_enabled(&self) -> bool {
        self.master_bus.read().limiter().enabled()
    }

    /// Sets the limiter's soft-knee threshold, clamped to `0.05..=0.99`.
    pub fn set_limiter_threshold(&self, threshold: f32) {
        self.master_bus
            .write()
            .limiter_mut()
            .set_threshold(threshold);
    }

    /// Clears every master-bus filter and envelope state without changing
    /// its settings.
    pub fn reset_master_bus(&self) {
        self.master_bus.write().reset();
    }

    // -- Reverb zones ------------------------------------------------------

    /// Adds a reverb zone and returns its id.
    ///
    /// Ids are never reused; at the `u32` ceiling this panics rather than
    /// handing out an id whose removal would delete a live zone too (see
    /// [`allocate_id`]).
    pub fn add_reverb_zone(&self, zone: ReverbZone) -> u32 {
        let id = allocate_id(&self.next_zone_id, "reverb zone");
        self.reverb_zones.write().push((id, zone));
        id
    }

    /// Removes a zone by id; returns whether it existed.
    pub fn remove_reverb_zone(&self, id: u32) -> bool {
        let mut zones = self.reverb_zones.write();
        let before = zones.len();
        zones.retain(|(zone_id, _)| *zone_id != id);
        zones.len() != before
    }

    pub fn clear_reverb_zones(&self) {
        self.reverb_zones.write().clear();
    }

    pub fn reverb_zone_count(&self) -> usize {
        self.reverb_zones.read().len()
    }

    /// Reverb send at a world position: `1` when no zones are registered (the
    /// master wet control alone), otherwise the cross-faded zone blend.
    pub fn reverb_send_at(&self, position: Vec3) -> f32 {
        let zones = self.reverb_zones.read();
        if zones.is_empty() {
            1.0
        } else {
            blend_reverb_send(zones.iter().map(|(_, zone)| zone), position)
        }
    }

    pub fn sound_count(&self) -> usize {
        self.sounds.read().len()
    }

    /// The configuration as it was supplied.
    ///
    /// Fields are stored raw: `master_volume`, `doppler_factor` and
    /// `speed_of_sound` are sanitised at the point of use in the mix, so this
    /// getter can still report a non-finite value a caller wrote into the
    /// config before construction.
    pub fn config(&self) -> &AudioConfig {
        &self.config
    }

    // -- Mixing ------------------------------------------------------------

    /// Renders active voices into an interleaved `f32` buffer and returns the
    /// number of frames written. The mixer never allocates.
    ///
    /// Voices are resampled by `sound.sample_rate / config.sample_rate` and a
    /// source with more than two channels is down-mixed: channels past the
    /// first two are folded into both front channels at -3 dB. A source is
    /// never double-counted and never silenced by a layout mismatch.
    ///
    /// The reverb tail decays per *rendered frame*: an empty or sub-frame
    /// buffer renders no frames, so it does not advance the tail (sample-clock
    /// time, not wall-clock).
    pub fn mix_interleaved(&self, out: &mut [f32]) -> usize {
        let channels = self.config.channels.max(1) as usize;
        let frames = out.len() / channels;
        out.fill(0.0);
        if frames == 0 {
            return 0;
        }

        let listener = self.listener.read().clone();
        let right = listener.get_right();
        // Fields are public, so sanitize again at the point of use. The
        // master fader is applied after the bus, at the end of the mix.
        let master = sanitize_unit(*self.master_volume.read());
        let listener_gain = sanitize_unit(listener.volume);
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

            let mut gain = voice.volume * sound.volume * listener_gain;
            gain *= Self::group_gain(&groups, voice.group);
            let (occlusion_gain, occlusion_cutoff) = voice.occlusion_gain_and_cutoff();
            gain *= occlusion_gain;
            let cutoff_hz = voice.low_pass_hz.min(occlusion_cutoff);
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

            // The pitch is sanitized again here: `Voice` fields are public and
            // a zero/NaN pitch would freeze the cursor forever.
            let step = sound.sample_rate.max(1) as f64
                / self.config.sample_rate.max(1) as f64
                * (sanitize_pitch(voice.pitch) * doppler) as f64;
            let step = if step.is_finite() && step > 0.0 {
                step
            } else {
                1.0
            };
            if !gain.is_finite() {
                gain = 0.0;
            }

            // NaN must take the silent path too.
            if gain.is_nan() || gain <= 1.0e-6 {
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
                // A quad/5.1 source is down-mixed: channels past the first two
                // are folded into both front channels at -3 dB, the usual
                // surround fold. Reading only the first pair would silently
                // drop the rear and centre content of a multichannel asset.
                let mut rear = 0.0;
                if source_channels > 2 {
                    let mut sum = 0.0;
                    for channel in 2..source_channels {
                        let first = sound.sample_at(index, channel);
                        let second = sound.sample_at(next, channel);
                        sum += first + (second - first) * frac;
                    }
                    rear = sum / (source_channels - 2) as f32 * std::f32::consts::FRAC_1_SQRT_2;
                }
                let (left, right_sample) = (left + rear, right_sample + rear);
                let (left, right_sample) = voice.filter.process(
                    cutoff_hz,
                    self.config.sample_rate as f32,
                    left,
                    right_sample,
                );

                if channels == 1 {
                    // Halve before adding: `(left + right) * 0.5` overflows to
                    // infinity for same-sign samples above f32::MAX / 2, and
                    // the final clamp would turn that into silence.
                    out[frame] += (left * 0.5 + right_sample * 0.5) * gain;
                } else {
                    let base = frame * channels;
                    out[base] += left * gain * gain_left;
                    out[base + 1] += right_sample * gain * gain_right;
                    // Surround/multichannel layouts still get the programme:
                    // the centre content is mirrored into the extra channels
                    // instead of leaving them silent.
                    let centre = (left * 0.5 + right_sample * 0.5) * gain;
                    for channel in out[base + 2..base + channels].iter_mut() {
                        *channel += centre;
                    }
                }
                voice.cursor += step;
            }
        }

        voices.retain(|v| v.state != SoundState::Stopped);
        drop(sounds);
        drop(voices);

        // The listener's position selects how much of the mix feeds the
        // reverb; with no zones the master wet control is the whole story.
        let zone_send = self.reverb_send_at(listener.position);

        // Always called: with `wet == 0` the reverb itself is a no-op unless a
        // tail is still decaying, which it advances so the tail cannot
        // resurface stale when the wet control returns. Only whole frames are
        // processed: a partial trailing chunk is not part of the returned
        // frame count and must not advance the reverb or the bus.
        let rendered = &mut out[..frames * channels];
        let mut reverb = self.reverb.write();
        if channels == 1 {
            for sample in rendered.iter_mut() {
                let (left, right) = reverb.process_with_send(*sample, *sample, zone_send);
                *sample = left * 0.5 + right * 0.5;
            }
        } else {
            for frame in rendered.chunks_mut(channels) {
                if frame.len() < 2 {
                    break;
                }
                let (left, right) = reverb.process_with_send(frame[0], frame[1], zone_send);
                frame[0] = left;
                frame[1] = right;
                for channel in frame.iter_mut().skip(2) {
                    *channel = left * 0.5 + right * 0.5;
                }
            }
        }
        drop(reverb);

        // Master bus (EQ -> compressor -> limiter), applied post-mix and
        // pre-output. The whole wet reverb return is part of the bus input by
        // design (the send amount is position-driven and unaffected). The bus
        // always runs so its filters keep tracking the signal while bypassed
        // and their toggle fades complete; a fully bypassed chain returns its
        // input bit-exactly, so the default output is unchanged.
        {
            let mut bus = self.master_bus.write();
            if channels == 1 {
                for sample in rendered.iter_mut() {
                    *sample = bus.process_frame(*sample, *sample).0;
                }
            } else {
                for frame in rendered.chunks_mut(channels) {
                    if frame.len() < 2 {
                        break;
                    }
                    let (left, right) = bus.process_frame(frame[0], frame[1]);
                    frame[0] = left;
                    frame[1] = right;
                    for channel in frame.iter_mut().skip(2) {
                        *channel = left * 0.5 + right * 0.5;
                    }
                }
            }
        }

        // Master fader, then the final hard clamp as the last guard. With the
        // default master of 1.0 the multiply is exact, so the bypassed path
        // is bit-identical.
        for sample in out.iter_mut() {
            let scaled = *sample * master;
            *sample = if scaled.is_finite() {
                scaled.clamp(-1.0, 1.0)
            } else {
                0.0
            };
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
    fn occlusion_attenuates_and_darkens_only_its_voice() {
        fn render(occlusion: f32) -> (Vec<f32>, Vec<f32>) {
            let system = AudioSystem::new(AudioConfig {
                sample_rate: 48000,
                channels: 2,
                ..Default::default()
            });
            system.set_listener_orientation(Vec3::FORWARD, Vec3::UP);
            let clear = system.register_sound(tone(48000, 0.5, 440.0));
            let blocked = system.register_sound(tone(48000, 0.5, 10_000.0));
            // This orientation's right vector is -X, so +X pans hard left
            // and -X hard right; each voice owns one channel.
            assert!(system.play_sound(clear, Some(Vec3::new(2.0, 0.0, 0.0))));
            assert!(system.play_sound(blocked, Some(Vec3::new(-2.0, 0.0, 0.0))));
            system.set_sound_occlusion(blocked, occlusion);
            let mut out = vec![0.0; 4800 * 2];
            system.mix_interleaved(&mut out);
            (
                out.iter().step_by(2).copied().collect(),
                out.iter().skip(1).step_by(2).copied().collect(),
            )
        }

        let (clear_dry, blocked_dry) = render(0.0);
        let (clear_occluded, blocked_occluded) = render(1.0);

        let drift = clear_dry
            .iter()
            .zip(&clear_occluded)
            .map(|(dry, occluded)| (dry - occluded).abs())
            .fold(0.0f32, f32::max);
        assert!(
            drift < 1.0e-5,
            "occluding one voice must not change another (drift {drift})"
        );
        assert!(rms(&blocked_dry) > 0.05);
        assert!(
            rms(&blocked_occluded) < rms(&blocked_dry) * 0.5,
            "occluded {} vs clear {}",
            rms(&blocked_occluded),
            rms(&blocked_dry)
        );
    }

    #[test]
    fn occlusion_darkens_high_frequencies_more_than_low_ones() {
        fn attenuation(frequency: f32) -> f32 {
            fn render(frequency: f32, occlusion: f32) -> f32 {
                let system = AudioSystem::default();
                let id = system.register_sound(tone(48000, 0.5, frequency));
                assert!(system.play_sound(id, None));
                system.set_sound_occlusion(id, occlusion);
                let mut out = vec![0.0; 4800 * 2];
                system.mix_interleaved(&mut out);
                rms(&out)
            }
            render(frequency, 1.0) / render(frequency, 0.0)
        }

        let low = attenuation(300.0);
        let high = attenuation(10_000.0);
        assert!(
            high < low * 0.5,
            "the high tone must lose more than the low one: high {high}, low {low}"
        );
    }

    #[test]
    fn reverb_zones_cross_fade_with_the_listener() {
        use crate::reverb_zone::ReverbZone;

        let system = AudioSystem::default();
        assert_eq!(system.reverb_send_at(Vec3::ZERO), 1.0);

        let a = system.add_reverb_zone(
            ReverbZone::aabb(
                Vec3::new(-10.0, -1.0, -10.0),
                Vec3::new(0.0, 1.0, 10.0),
                0.2,
            )
            .with_fade(1.0),
        );
        let b = system.add_reverb_zone(
            ReverbZone::aabb(Vec3::new(0.0, -1.0, -10.0), Vec3::new(10.0, 1.0, 10.0), 0.8)
                .with_fade(1.0),
        );
        assert_eq!((a, b), (0, 1));
        assert_eq!(system.reverb_zone_count(), 2);

        assert!((system.reverb_send_at(Vec3::new(-5.0, 0.0, 0.0)) - 0.2).abs() < 1.0e-5);
        assert!((system.reverb_send_at(Vec3::new(5.0, 0.0, 0.0)) - 0.8).abs() < 1.0e-5);
        let boundary = system.reverb_send_at(Vec3::ZERO);
        assert!((boundary - 0.5).abs() < 1.0e-5, "boundary {boundary}");
        assert_eq!(system.reverb_send_at(Vec3::new(50.0, 0.0, 0.0)), 0.0);

        assert!(system.remove_reverb_zone(b));
        assert!(!system.remove_reverb_zone(b));
        assert_eq!(system.reverb_zone_count(), 1);

        system.clear_reverb_zones();
        assert_eq!(system.reverb_send_at(Vec3::new(50.0, 0.0, 0.0)), 1.0);
    }

    #[test]
    fn reverb_zone_send_scales_the_tail() {
        use crate::reverb_zone::ReverbZone;

        fn tail(send: f32) -> usize {
            let system = AudioSystem::default();
            system.set_reverb_wet(1.0);
            system.add_reverb_zone(ReverbZone::sphere(Vec3::ZERO, 5.0, send).with_fade(0.0));
            let id = system.register_sound(impulse(48000));
            assert!(system.play_sound(id, None));
            let mut out = vec![0.0; 8192 * 2];
            system.mix_interleaved(&mut out);
            out.iter().rposition(|s| *s != 0.0).unwrap_or(0)
        }

        let full = tail(1.0);
        let muted = tail(0.0);
        assert!(full > muted + 1000, "full {full}, muted {muted}");
    }

    #[test]
    fn voice_cap_steals_the_least_audible_voice() {
        let system = AudioSystem::new(AudioConfig {
            max_voices: 2,
            ..Default::default()
        });
        let near = system.register_sound(tone(48000, 1.0, 440.0));
        let far = system.register_sound(tone(48000, 1.0, 440.0));
        let mid = system.register_sound(tone(48000, 1.0, 440.0));

        assert!(system.play_sound(near, Some(Vec3::new(2.0, 0.0, 0.0))));
        assert!(system.play_sound(far, Some(Vec3::new(90.0, 0.0, 0.0))));
        assert_eq!(system.voice_ids(), vec![0, 1]);

        assert!(system.play_sound(mid, Some(Vec3::new(10.0, 0.0, 0.0))));
        assert_eq!(
            system.voice_ids(),
            vec![0, 2],
            "the far voice is the least audible and must be stolen"
        );
    }

    #[test]
    fn priority_protects_a_voice_from_stealing() {
        let system = AudioSystem::new(AudioConfig {
            max_voices: 2,
            ..Default::default()
        });
        let low = system.register_sound(tone(48000, 1.0, 440.0));
        let high = system.register_sound(tone(48000, 1.0, 440.0));
        let extra = system.register_sound(tone(48000, 1.0, 440.0));

        // The high-priority voice is the older one, so stealing by age would
        // drop the wrong voice.
        assert!(system.play_sound(high, Some(Vec3::new(10.0, 0.0, 0.0))));
        assert!(system.play_sound(low, Some(Vec3::new(10.0, 0.0, 0.0))));
        system.set_sound_priority(high, 5.0);

        assert!(system.play_sound(extra, Some(Vec3::new(10.0, 0.0, 0.0))));
        assert_eq!(
            system.voice_ids(),
            vec![0, 2],
            "the low-priority voice must be stolen first"
        );
    }

    #[test]
    fn admission_priority_applies_to_a_future_voice() {
        // AV2-7 edge 3: the candidate was always scored with priority 0, so a
        // priority incumbent refused a newcomer no matter how important the
        // newcomer's sound was meant to be.
        let system = AudioSystem::new(AudioConfig {
            max_voices: 1,
            ..Default::default()
        });
        let incumbent = system.register_sound(tone(48000, 1.0, 440.0));
        let candidate = system.register_sound(tone(48000, 1.0, 440.0));

        assert!(system.play_sound(incumbent, Some(Vec3::new(10.0, 0.0, 0.0))));
        system.set_sound_priority(incumbent, 5.0);

        // No preset: the equal newcomer still loses, exactly as before.
        assert!(!system.play_sound(candidate, Some(Vec3::new(10.0, 0.0, 0.0))));
        assert_eq!(system.voice_ids(), vec![0]);

        // The preset is part of the admission score...
        system.set_sound_admission_priority(candidate, 6.0);
        assert!(system.play_sound(candidate, Some(Vec3::new(10.0, 0.0, 0.0))));
        assert_eq!(system.voice_ids(), vec![1]);

        // ...and of the voice it created: an equal newcomer cannot evict it.
        assert!(!system.play_sound(incumbent, Some(Vec3::new(10.0, 0.0, 0.0))));
        assert_eq!(system.voice_ids(), vec![1]);
    }

    #[test]
    fn admission_priority_is_sanitised_like_a_live_priority() {
        let system = AudioSystem::new(AudioConfig {
            max_voices: 1,
            ..Default::default()
        });
        let incumbent = system.register_sound(tone(48000, 1.0, 440.0));
        let candidate = system.register_sound(tone(48000, 1.0, 440.0));
        assert!(system.play_sound(incumbent, Some(Vec3::new(10.0, 0.0, 0.0))));
        system.set_sound_priority(incumbent, 5.0);

        for garbage in [f32::NAN, f32::INFINITY, -5.0] {
            system.set_sound_admission_priority(candidate, garbage);
            assert!(
                !system.play_sound(candidate, Some(Vec3::new(10.0, 0.0, 0.0))),
                "{garbage} must sanitise to priority 0"
            );
        }
        assert_eq!(system.voice_ids(), vec![0]);
    }

    #[test]
    fn equal_voices_steal_the_oldest_deterministically() {
        let system = AudioSystem::new(AudioConfig {
            max_voices: 2,
            ..Default::default()
        });
        let id = system.register_sound(tone(48000, 1.0, 440.0));
        for _ in 0..3 {
            assert!(system.play_sound(id, Some(Vec3::new(10.0, 0.0, 0.0))));
        }
        assert_eq!(system.voice_ids(), vec![1, 2]);
    }

    #[test]
    fn voice_cap_is_adjustable_at_runtime() {
        let system = AudioSystem::default();
        assert_eq!(system.voice_cap(), 256);
        system.set_voice_cap(1);
        let id = system.register_sound(tone(48000, 1.0, 440.0));
        assert!(system.play_sound(id, None));
        assert!(system.play_sound(id, None));
        assert_eq!(system.voice_count(), 1);

        system.set_voice_cap(0);
        assert!(!system.play_sound(id, None));
        assert_eq!(system.voice_count(), 1);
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

    #[test]
    fn non_finite_controls_never_poison_the_mix() {
        let system = AudioSystem::default();
        let id = system.register_sound(tone(48000, 1.0, 440.0));
        assert!(system.play_sound(id, None));

        system.set_sound_volume(id, f32::NAN);
        system.set_group_volume(ChannelGroup::Master, f32::NAN);
        system.set_master_volume(f32::NAN);
        system.set_sound_position(id, Some(Vec3::new(f32::NAN, 0.0, 0.0)));
        system.set_sound_velocity(id, Vec3::splat(f32::NAN));
        system.set_listener_position(Vec3::new(f32::NAN, 0.0, 0.0));
        system.set_listener_velocity(Vec3::splat(f32::NAN));
        system.set_listener_orientation(Vec3::splat(f32::NAN), Vec3::ZERO);

        let mut out = vec![0.0; 480 * 2];
        system.mix_interleaved(&mut out);
        assert!(out.iter().all(|s| s.is_finite()), "the mix must stay finite");

        // Recovery: sane values must produce sound again.
        system.set_master_volume(1.0);
        system.set_group_volume(ChannelGroup::Master, 1.0);
        system.set_sound_volume(id, 1.0);
        system.play_sound(id, None);
        system.mix_interleaved(&mut out);
        assert!(rms(&out) > 0.01, "the mix must recover after the garbage is replaced");
    }

    #[test]
    fn a_nan_config_master_volume_is_sanitised() {
        let system = AudioSystem::new(AudioConfig {
            master_volume: f32::NAN,
            ..Default::default()
        });
        assert_eq!(system.master_volume(), 0.0);
        let id = system.register_sound(tone(48000, 1.0, 440.0));
        assert!(system.play_sound(id, None));
        let mut out = vec![0.0; 480 * 2];
        system.mix_interleaved(&mut out);
        assert!(out.iter().all(|s| s.is_finite()));
    }

    #[test]
    fn absurd_sample_rate_with_low_pass_does_not_panic() {
        // 8 Hz puts nyquist below the filter's 5 Hz floor; mixing must not
        // hit the empty clamp range.
        let system = AudioSystem::new(AudioConfig {
            sample_rate: 8,
            ..Default::default()
        });
        let id = system.register_sound(tone(48000, 0.5, 440.0));
        assert!(system.play_sound(id, None));
        system.set_sound_low_pass(id, 0.0);
        let mut out = vec![0.0; 32 * 2];
        system.mix_interleaved(&mut out);
        assert!(out.iter().all(|s| s.is_finite()));
    }

    #[test]
    fn non_finite_source_samples_are_filtered_out() {
        let system = AudioSystem::default();
        let id = system.register_sound(
            Sound::new("bad", SoundFormat::PCM16, 48000, 1)
                .with_samples(vec![f32::NAN, 1.0, f32::NAN, 0.5]),
        );
        assert!(system.play_sound(id, None));
        let mut out = vec![0.0; 480 * 2];
        system.mix_interleaved(&mut out);
        assert!(out.iter().all(|s| s.is_finite()), "bad samples must not reach the output");
    }

    #[test]
    fn a_less_audible_newcomer_does_not_evict_an_audible_voice() {
        let system = AudioSystem::new(AudioConfig {
            max_voices: 1,
            ..Default::default()
        });
        let near = system.register_sound(tone(48000, 1.0, 440.0));
        let far = system.register_sound(tone(48000, 1.0, 440.0));
        assert!(system.play_sound(near, Some(Vec3::new(2.0, 0.0, 0.0))));
        assert!(
            !system.play_sound(far, Some(Vec3::new(5000.0, 0.0, 0.0))),
            "a fully attenuated newcomer must not steal the only voice"
        );
        assert_eq!(system.voice_ids(), vec![0]);
    }

    #[test]
    fn a_zero_voice_cap_stops_existing_voices() {
        let system = AudioSystem::default();
        let id = system.register_sound(tone(48000, 1.0, 440.0));
        assert!(system.play_sound(id, None));
        system.set_voice_cap(0);
        let mut out = vec![0.0; 480 * 2];
        system.mix_interleaved(&mut out);
        assert_eq!(rms(&out), 0.0, "cap 0 must silence the existing voices");
        assert_eq!(system.voice_count(), 0);
    }

    #[test]
    fn is_sound_playing_tracks_the_live_voice_table() {
        let system = AudioSystem::default();
        let id = system.register_sound(tone(48000, 1.0, 440.0));
        assert!(!system.is_sound_playing(id));
        assert!(system.voice_ids_for_sound(id).is_empty());

        assert!(system.play_sound(id, None));
        assert!(system.is_sound_playing(id));
        assert_eq!(system.voice_ids_for_sound(id).len(), 1);

        system.pause_sound(id);
        assert!(!system.is_sound_playing(id), "a paused voice is not playing");
        assert_eq!(
            system.voice_ids_for_sound(id).len(),
            1,
            "but its slot still exists"
        );

        system.resume_sound(id);
        assert!(system.is_sound_playing(id));

        system.stop_sound(id);
        assert!(!system.is_sound_playing(id));
        assert!(system.voice_ids_for_sound(id).is_empty());
    }

    #[test]
    fn is_sound_playing_is_false_immediately_after_a_zero_cap() {
        let system = AudioSystem::default();
        let id = system.register_sound(tone(48000, 1.0, 440.0));
        assert!(system.play_sound(id, None));
        system.set_voice_cap(0);

        // No mix has run yet: the stopped voice is still in the table, so
        // liveness must look at its state, not merely at its presence.
        assert_eq!(system.voice_count(), 1);
        assert!(!system.is_sound_playing(id));

        system.set_voice_cap(8);
        assert!(
            !system.is_sound_playing(id),
            "restoring the cap must not revive a stopped voice"
        );
        assert!(system.play_sound(id, None));
        assert!(system.is_sound_playing(id));
    }

    #[test]
    fn is_sound_active_counts_paused_and_excludes_stopped_voices() {
        let system = AudioSystem::default();
        let id = system.register_sound(tone(48000, 1.0, 440.0));
        assert!(!system.is_sound_active(id));

        assert!(system.play_sound(id, None));
        assert!(system.is_sound_active(id));

        system.pause_sound(id);
        assert!(!system.is_sound_playing(id));
        assert!(
            system.is_sound_active(id),
            "a paused voice still holds its slot and must count as active"
        );

        system.resume_sound(id);
        assert!(system.is_sound_active(id));

        system.set_voice_cap(0);
        assert!(!system.is_sound_playing(id));
        assert!(
            !system.is_sound_active(id),
            "a stopped voice awaiting reclamation is not active"
        );
        assert_eq!(system.voice_count(), 1, "the mix has not reclaimed it yet");
    }

    #[test]
    #[should_panic(expected = "sound id space exhausted")]
    fn sound_ids_panic_instead_of_wrapping() {
        let system = AudioSystem::default();
        *system.next_sound_id.write() = u32::MAX;
        system.register_sound(tone(48000, 1.0, 440.0));
    }

    #[test]
    #[should_panic(expected = "voice id space exhausted")]
    fn voice_ids_panic_instead_of_wrapping() {
        let system = AudioSystem::default();
        let id = system.register_sound(tone(48000, 1.0, 440.0));
        *system.next_voice_id.write() = u32::MAX;
        system.play_sound(id, None);
    }

    #[test]
    #[should_panic(expected = "reverb zone id space exhausted")]
    fn reverb_zone_ids_panic_instead_of_wrapping() {
        use crate::reverb_zone::ReverbZone;

        let system = AudioSystem::default();
        *system.next_zone_id.write() = u32::MAX;
        system.add_reverb_zone(ReverbZone::sphere(Vec3::ZERO, 5.0, 1.0));
    }

    #[test]
    fn degenerate_pitch_cannot_freeze_a_voice() {
        let system = AudioSystem::default();
        let id = system.register_sound(tone(48000, 0.01, 440.0));
        assert!(system.play_sound(id, None));
        system.set_sound_pitch(id, f32::NAN);
        let mut out = vec![0.0; 481 * 2];
        system.mix_interleaved(&mut out);
        assert_eq!(system.voice_count(), 0, "NaN pitch must fall back to 1.0 and finish");

        assert!(system.play_sound(id, None));
        system.set_sound_pitch(id, 0.0);
        let mut out = vec![0.0; 4800 * 2];
        system.mix_interleaved(&mut out);
        let first = out[0];
        assert!(
            out.iter().any(|s| (*s - first).abs() > 1.0e-4),
            "a zero pitch must not freeze on one sample"
        );
    }

    #[test]
    fn a_zero_sample_rate_sound_is_rejected() {
        let system = AudioSystem::default();
        let id = system.register_sound(
            Sound::new("bad", SoundFormat::PCM16, 0, 1).with_samples(vec![0.5; 64]),
        );
        assert!(!system.play_sound(id, None));
        assert_eq!(system.voice_count(), 0);
    }

    #[test]
    fn a_zero_channel_sound_is_rejected() {
        // AV2-8: `channels = 0` used to be admitted and then stopped on the
        // first mix, so `play_sound` lied about starting a voice.
        let system = AudioSystem::default();
        let id = system.register_sound(
            Sound::new("bad", SoundFormat::PCM16, 48_000, 0).with_samples(vec![0.5; 64]),
        );
        assert!(!system.play_sound(id, None));
        assert_eq!(system.voice_count(), 0);
    }

    #[test]
    fn a_partial_trailing_chunk_is_not_rendered() {
        // AV2-10: a buffer whose length is not a multiple of `channels` used
        // to run the reverb (and the master bus) over the trailing samples as
        // an extra frame, advancing state for samples that are not returned.
        let system = AudioSystem::new(AudioConfig {
            channels: 4,
            ..Default::default()
        });
        system.set_reverb_wet(1.0);
        let id = system.register_sound(tone(48_000, 2.0, 440.0));
        assert!(system.play_sound(id, None));
        // Prime a strong tail so the extra frame would definitely be nonzero.
        let mut prime = vec![0.0; 4_096 * 4];
        system.mix_interleaved(&mut prime);

        let mut partial = vec![0.0; 6];
        assert_eq!(
            system.mix_interleaved(&mut partial),
            1,
            "6 samples at 4 channels is one frame"
        );
        assert_ne!(partial[0], 0.0, "the rendered frame must be audible");
        assert_eq!(
            &partial[4..],
            &[0.0, 0.0],
            "the partial trailing chunk must stay untouched"
        );
    }

    #[test]
    fn four_channel_output_gets_audible_extra_channels() {
        let system = AudioSystem::new(AudioConfig {
            channels: 4,
            ..Default::default()
        });
        let id = system.register_sound(tone(48000, 1.0, 440.0));
        assert!(system.play_sound(id, None));
        let mut out = vec![0.0; 480 * 4];
        system.mix_interleaved(&mut out);
        let channel_rms = |channel: usize| {
            rms(&out.iter().skip(channel).step_by(4).copied().collect::<Vec<_>>())
        };
        for channel in 0..4 {
            assert!(
                channel_rms(channel) > 0.05,
                "channel {channel} is silent: {}",
                channel_rms(channel)
            );
        }
    }

    /// A quad source whose front pair is silent and whose rear pair carries
    /// the programme: the stereo down-mix must fold the rear channels in
    /// instead of silently discarding every channel past the first two.
    #[test]
    fn a_surround_source_is_downmixed_instead_of_dropped() {
        let system = AudioSystem::new(AudioConfig {
            channels: 2,
            ..Default::default()
        });
        let rate = 48_000u32;
        let mut samples = Vec::new();
        for index in 0..480 {
            let value = (index as f32 / rate as f32 * 440.0 * TAU).sin() * 0.5;
            // Quad layout: front-left, front-right, rear-left, rear-right.
            samples.extend_from_slice(&[0.0, 0.0, value, value]);
        }
        let id = system
            .register_sound(Sound::new("quad", SoundFormat::PCM16, rate, 4).with_samples(samples));
        assert!(system.play_sound(id, None));

        let mut out = vec![0.0; 480 * 2];
        assert_eq!(system.mix_interleaved(&mut out), 480);
        let peak = out
            .iter()
            .fold(0.0f32, |peak, sample| peak.max(sample.abs()));
        assert!(
            peak > 0.1,
            "the rear channels were dropped: stereo peak {peak}"
        );
    }

    /// The playback step is `sound_rate / config_rate`, so a 0.1 s sound
    /// authored at 44.1 kHz must cover 4800 frames of a 48 kHz mix. A step
    /// that ignored the ratio would truncate it at 4410 frames; one that
    /// applied the ratio twice would stretch it to ~5228.
    #[test]
    fn a_sound_at_another_sample_rate_is_resampled_over_its_real_duration() {
        let system = AudioSystem::new(AudioConfig {
            sample_rate: 48_000,
            channels: 2,
            ..Default::default()
        });
        // 4410 frames at 44.1 kHz is exactly 0.1 s. A constant level makes the
        // audible frame count exact (no zero crossings to lose).
        let id = system.register_sound(
            Sound::new("dc", SoundFormat::PCM16, 44_100, 1).with_samples(vec![0.5; 4_410]),
        );
        assert!(system.play_sound(id, None));

        let mut out = vec![0.0; 6_000 * 2];
        assert_eq!(system.mix_interleaved(&mut out), 6_000);
        let last_audible = out
            .chunks(2)
            .rposition(|frame| frame[0].abs() > 1.0e-4 || frame[1].abs() > 1.0e-4);
        // 4800 cursor steps of `147/160` end a hair under 4410 in f64, so the
        // 4801st frame is the last one with a sample left to read.
        assert_eq!(
            last_audible,
            Some(4_800),
            "0.1 s at 44.1 kHz must cover 4800 frames of a 48 kHz mix"
        );
        assert_eq!(out[5_999 * 2], 0.0, "the resampled tail must be silent");
    }

    /// `mix_interleaved` documents that the whole wet reverb return is part of
    /// the master bus input (`qa-master-bus.md` F11). Engaging the compressor
    /// must therefore duck the tail: if the wet return bypassed the bus, the
    /// compressed and bypassed renders would be identical.
    #[test]
    fn the_reverb_return_is_processed_by_the_master_bus() {
        let tail_peak = |compressed: bool| {
            let system = AudioSystem::new(AudioConfig {
                channels: 2,
                ..Default::default()
            });
            system.set_reverb_wet(0.9);
            if compressed {
                system.set_compressor(CompressorSettings {
                    enabled: true,
                    threshold_db: -60.0,
                    ratio: 20.0,
                    attack_seconds: 1.0e-4,
                    knee_db: 0.0,
                    ..Default::default()
                });
            }
            let id = system.register_sound(impulse(48_000));
            assert!(system.play_sound(id, None));
            let mut out = vec![0.0; 9_600 * 2];
            system.mix_interleaved(&mut out);
            // Skip the dry impulse and the first comb delay (~30 ms).
            out.chunks(2).skip(2_000).fold(0.0f32, |peak, frame| {
                peak.max(frame[0].abs()).max(frame[1].abs())
            })
        };

        let bypassed = tail_peak(false);
        let compressed = tail_peak(true);
        assert!(bypassed > 0.05, "the tail must be audible: {bypassed}");
        assert!(
            compressed < bypassed * 0.25,
            "the wet return bypassed the master bus: compressed {compressed} vs bypassed {bypassed}"
        );
    }

    #[test]
    fn audibility_snapshot_is_only_built_when_stealing_is_possible() {
        let system = AudioSystem::new(AudioConfig {
            max_voices: 4,
            ..Default::default()
        });
        for _ in 0..64 {
            system.register_sound(tone(48000, 1.0, 440.0));
        }
        let id = system.register_sound(tone(48000, 1.0, 440.0));
        // The counter is per system: other tests running in parallel build
        // their own systems and can no longer perturb this one.
        let other = AudioSystem::new(AudioConfig {
            max_voices: 4,
            ..Default::default()
        });

        assert!(system.play_sound(id, Some(Vec3::new(1.0, 0.0, 0.0))));
        assert_eq!(
            system.audibility_snapshots.load(Ordering::SeqCst),
            0,
            "no steal is possible below the cap, so no snapshot may be built"
        );
        assert_eq!(other.audibility_snapshots.load(Ordering::SeqCst), 0);

        system.set_voice_cap(1);
        assert!(system.play_sound(id, Some(Vec3::new(1.0, 0.0, 0.0))));
        assert!(
            system.audibility_snapshots.load(Ordering::SeqCst) > 0,
            "stealing needs the audibility snapshot"
        );
        assert_eq!(
            other.audibility_snapshots.load(Ordering::SeqCst),
            0,
            "a sibling system must not share the snapshot counter"
        );
    }

    /// Waits up to `timeout` for `condition`, returning whether it became true.
    fn wait_until(timeout: std::time::Duration, mut condition: impl FnMut() -> bool) -> bool {
        let deadline = std::time::Instant::now() + timeout;
        while std::time::Instant::now() < deadline {
            if condition() {
                return true;
            }
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        condition()
    }

    /// Holds `hold`'s write lock, starts a real steal-path `play_sound`, and
    /// checks the voice lock stays free while that thread waits for the held
    /// lock. The pre-AV2-2 order (`voices.write()` before the snapshot) fails
    /// here; the waits are bounded so a regression cannot hang the suite.
    fn probe_snapshot_lock_order<G>(
        system: &std::sync::Arc<AudioSystem>,
        id: u32,
        lock_name: &str,
        guard: G,
    ) {
        let baseline = system.audibility_snapshots.load(Ordering::SeqCst);
        let done = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let worker_done = std::sync::Arc::clone(&done);
        let worker_system = std::sync::Arc::clone(system);
        let worker = std::thread::spawn(move || {
            let _ = worker_system.play_sound(id, None);
            worker_done.store(true, Ordering::SeqCst);
        });

        assert!(
            wait_until(std::time::Duration::from_secs(5), || {
                system.audibility_snapshots.load(Ordering::SeqCst) > baseline
            }),
            "{lock_name}: the steal snapshot was never built"
        );
        // The snapshot thread is now waiting for the held lock. If it took
        // `voices` first, `try_write` fails; poll briefly to close the gap
        // between the counter and the lock acquisition.
        let deadline = std::time::Instant::now() + std::time::Duration::from_millis(200);
        while std::time::Instant::now() < deadline {
            assert!(
                system.voices.try_write().is_some(),
                "{lock_name}: start_voice holds the voice lock while waiting for it \
                 (inverted lock order)"
            );
            std::thread::sleep(std::time::Duration::from_millis(1));
        }

        drop(guard);
        assert!(
            wait_until(std::time::Duration::from_secs(5), || {
                done.load(Ordering::SeqCst)
            }),
            "{lock_name}: the steal path never finished after the lock was released"
        );
        worker.join().expect("the steal-path thread panicked");
    }

    /// AV2-2 / W26-16: regression pin for the inverted lock order. `start_voice`
    /// must take `sounds`/`listener`/`groups` before `voices.write()`, so a
    /// thread waiting for one of those locks never holds the voice lock.
    #[test]
    fn start_voice_never_holds_the_voice_lock_while_snapshotting() {
        use std::sync::Arc;

        let system = Arc::new(AudioSystem::new(AudioConfig {
            max_voices: 1,
            ..Default::default()
        }));
        let id = system.register_sound(tone(48_000, 1.0, 440.0));
        assert!(system.play_sound(id, None), "fill the cap with one voice");

        probe_snapshot_lock_order(&system, id, "listener", system.listener.write());
        probe_snapshot_lock_order(&system, id, "groups", system.groups.write());
    }

    /// Returns the body of the first function whose signature starts with
    /// `signature`, brace-matched. Only used to pin lock order in this file.
    fn function_body<'a>(source: &'a str, signature: &str) -> &'a str {
        let start = source
            .find(signature)
            .unwrap_or_else(|| panic!("{signature} is present"));
        let open = start + source[start..].find('{').expect("a function body");
        let mut depth = 0usize;
        for (offset, character) in source[open..].char_indices() {
            match character {
                '{' => depth += 1,
                '}' => {
                    depth -= 1;
                    if depth == 0 {
                        return &source[open..open + offset + 1];
                    }
                }
                _ => {}
            }
        }
        panic!("unbalanced body for {signature}");
    }

    /// AV2-2 / W26-16: documents the required order in one place and enforces
    /// it on the source text, so a reorder cannot quietly return.
    ///
    /// Canonical order: `sounds`/`listener`/`groups` -> `voices` (-> leaf
    /// counters only). `start_voice` snapshots before locking voices;
    /// `mix_interleaved` holds `groups` across `voices` and then `sounds`.
    #[test]
    fn lock_acquisition_order_is_pinned() {
        const CANONICAL: &str = "sounds/listener/groups -> voices";
        let source = include_str!("audio_system.rs");

        let start_voice = function_body(source, "fn start_voice(");
        let voice_write = start_voice
            .find("self.voices.write()")
            .expect("start_voice takes the voice write lock");
        for snapshot in [
            "self.sounds.read()",
            "self.listener.read()",
            "self.groups.read()",
        ] {
            let last = start_voice
                .rfind(snapshot)
                .unwrap_or_else(|| panic!("start_voice reads {snapshot}"));
            assert!(
                last < voice_write,
                "{CANONICAL} is violated: start_voice takes {snapshot} after self.voices.write()"
            );
        }
        let while_locked = &start_voice[voice_write + "self.voices.write()".len()..];
        for lock in [".read()", ".write()"] {
            assert!(
                !while_locked.contains(lock),
                "{CANONICAL} is violated: start_voice calls {lock} while holding voices"
            );
        }

        let mix = function_body(source, "pub fn mix_interleaved(");
        let groups = mix.find("self.groups.read()").expect("mix reads groups");
        let voices = mix.find("self.voices.write()").expect("mix locks voices");
        let sounds = mix.find("self.sounds.read()").expect("mix reads sounds");
        assert!(
            groups < voices,
            "{CANONICAL} is violated: mix_interleaved locks voices before reading groups"
        );
        assert!(
            voices < sounds,
            "{CANONICAL} is violated: mix_interleaved reads sounds before locking voices"
        );
    }

    #[test]
    fn a_non_finite_position_is_rejected_instead_of_admitted_loud() {
        // AV2-7 (1): a NaN position used to sanitise to a 2D bed, score at full
        // volume and evict a real positional voice.
        let system = AudioSystem::new(AudioConfig {
            max_voices: 1,
            ..Default::default()
        });
        let near = system.register_sound(tone(48000, 1.0, 440.0));
        let bad = system.register_sound(tone(48000, 1.0, 440.0));
        assert!(system.play_sound(near, Some(Vec3::new(10.0, 0.0, 0.0))));

        assert!(!system.play_sound(bad, Some(Vec3::new(f32::NAN, 0.0, 0.0))));
        assert!(!system.play_sound(bad, Some(Vec3::new(0.0, f32::INFINITY, 0.0))));
        assert_eq!(
            system.voice_ids(),
            vec![0],
            "garbage positions must not evict the audible incumbent"
        );

        // `None` still means a 2D bed, and a finite position still works.
        assert!(system.play_sound(bad, None));
        assert!(system.play_sound(near, Some(Vec3::new(1.0, 0.0, 0.0))));
    }

    #[test]
    fn a_zero_cap_race_cannot_leave_a_playing_voice() {
        // AV2-6: `start_voice` used to read the cap before taking the voices
        // lock, so a play racing `set_voice_cap(0)` could push a Playing voice
        // after the stop sweep. Once `set_voice_cap(0)` returns, nothing may be
        // playing any more.
        use std::sync::atomic::{AtomicBool, Ordering as AtomicOrdering};
        use std::sync::Arc;

        let system = Arc::new(AudioSystem::new(AudioConfig {
            max_voices: 8,
            ..Default::default()
        }));
        let id = system.register_sound(tone(48000, 1.0, 440.0));
        let stop = Arc::new(AtomicBool::new(false));
        let workers: Vec<_> = (0..4)
            .map(|_| {
                let system = Arc::clone(&system);
                let stop = Arc::clone(&stop);
                std::thread::spawn(move || {
                    while !stop.load(AtomicOrdering::Relaxed) {
                        let _ = system.play_sound(id, None);
                    }
                })
            })
            .collect();

        for _ in 0..200 {
            system.set_voice_cap(0);
            assert_eq!(
                system.playing_voice_count(),
                0,
                "a voice admitted concurrently survived the cap=0 sweep"
            );
            system.set_voice_cap(8);
        }

        stop.store(true, AtomicOrdering::Relaxed);
        for worker in workers {
            worker.join().expect("the worker panicked");
        }
    }

    // -- Master bus --------------------------------------------------------

    #[test]
    fn the_master_bus_is_bypassed_by_default() {
        use crate::master_bus::{CompressorSettings, EqBand};

        fn render(configure: impl Fn(&AudioSystem)) -> Vec<f32> {
            let system = AudioSystem::default();
            let id = system.register_sound(tone(48000, 1.0, 440.0));
            assert!(system.play_sound(id, None));
            configure(&system);
            let mut out = vec![0.0; 4_800 * 2];
            system.mix_interleaved(&mut out);
            out
        }

        let plain = render(|_| {});
        let toggled = render(|system| {
            system.set_eq_section(EqBand::Peak, 1_000.0, 12.0, 1.0);
            system.set_eq_enabled(EqBand::Peak, true);
            system.set_compressor(CompressorSettings {
                enabled: true,
                ..Default::default()
            });
            system.set_limiter_enabled(true);
            system.set_eq_enabled(EqBand::Peak, false);
            system.set_compressor(CompressorSettings::default());
            system.set_limiter_enabled(false);
        });
        assert!(
            plain
                .iter()
                .zip(&toggled)
                .all(|(a, b)| a.to_bits() == b.to_bits()),
            "a bypassed master bus must not change a single bit"
        );
        assert!(!AudioSystem::default().eq_enabled(EqBand::LowShelf));
        assert!(!AudioSystem::default().limiter_enabled());
    }

    #[test]
    fn eq_sections_shape_the_master_output() {
        use crate::master_bus::EqBand;

        fn render(configure: impl Fn(&AudioSystem)) -> f32 {
            let system = AudioSystem::default();
            let id = system.register_sound(tone(48000, 1.0, 100.0));
            assert!(system.play_sound(id, None));
            configure(&system);
            let mut out = vec![0.0; 4_800 * 2];
            system.mix_interleaved(&mut out);
            rms(&out)
        }

        let flat = render(|_| {});
        let boosted = render(|system| {
            system.set_eq_section(EqBand::LowShelf, 100.0, 12.0, 0.707);
            system.set_eq_enabled(EqBand::LowShelf, true);
        });
        let cut = render(|system| {
            system.set_eq_section(EqBand::LowShelf, 100.0, -12.0, 0.707);
            system.set_eq_enabled(EqBand::LowShelf, true);
        });
        assert!(boosted > flat * 1.5, "boosted {boosted} flat {flat}");
        assert!(cut < flat * 0.75, "cut {cut} flat {flat}");
    }

    #[test]
    fn the_compressor_tames_the_master_output_and_meters_it() {
        use crate::master_bus::CompressorSettings;

        fn render(enabled: bool) -> (f32, f32) {
            let system = AudioSystem::default();
            let id = system.register_sound(tone(48000, 1.0, 440.0));
            assert!(system.play_sound(id, None));
            if enabled {
                system.set_compressor(CompressorSettings {
                    enabled: true,
                    threshold_db: -24.0,
                    ratio: 8.0,
                    attack_seconds: 0.001,
                    release_seconds: 0.1,
                    knee_db: 0.0,
                    makeup_db: 0.0,
                });
            }
            let mut out = vec![0.0; 24_000 * 2];
            system.mix_interleaved(&mut out);
            (rms(&out), system.compressor_gain_reduction_db())
        }

        let (plain, _) = render(false);
        let (compressed, meter) = render(true);
        assert!(
            compressed < plain * 0.7,
            "compressed {compressed} vs plain {plain}"
        );
        assert!(meter > 3.0, "meter {meter}");
    }

    #[test]
    fn the_soft_limiter_replaces_the_hard_clip() {
        use crate::master_bus::EqBand;

        fn render(limiter: bool) -> Vec<f32> {
            let system = AudioSystem::default();
            let id = system.register_sound(tone(48000, 1.0, 1_000.0));
            assert!(system.play_sound(id, None));
            system.set_eq_section(EqBand::Peak, 1_000.0, 12.0, 1.0);
            system.set_eq_enabled(EqBand::Peak, true);
            if limiter {
                system.set_limiter_enabled(true);
            }
            let mut out = vec![0.0; 9_600 * 2];
            system.mix_interleaved(&mut out);
            out
        }

        let peak = |buffer: &[f32]| buffer.iter().fold(0.0f32, |max, s| max.max(s.abs()));
        let hard = render(false);
        let soft = render(true);
        assert_eq!(peak(&hard), 1.0, "without the limiter the clamp flat-tops");
        assert!(
            peak(&soft) < 1.0,
            "the soft knee must stay below the guard: {}",
            peak(&soft)
        );
        assert!(peak(&soft) > 0.9);

        // A much hotter signal must still not plateau at exactly 1.0.
        let mut limiter = crate::master_bus::Limiter::new();
        limiter.set_enabled(true);
        assert!(limiter.process(f32::MAX) < 1.0);
        assert!(limiter.process(1.0e30) < 1.0);
    }

    #[test]
    fn the_master_fader_is_applied_after_the_bus() {
        use crate::master_bus::CompressorSettings;

        // The compressor's detector sees the same signal whatever the fader
        // does, so the gain-reduction meter is identical for any master.
        fn meter(master: f32) -> f32 {
            let system = AudioSystem::default();
            let id = system.register_sound(tone(48000, 1.0, 440.0));
            assert!(system.play_sound(id, None));
            system.set_master_volume(master);
            system.set_compressor(CompressorSettings {
                enabled: true,
                threshold_db: -24.0,
                ratio: 8.0,
                attack_seconds: 0.001,
                release_seconds: 0.1,
                knee_db: 0.0,
                makeup_db: 0.0,
            });
            let mut out = vec![0.0; 24_000 * 2];
            system.mix_interleaved(&mut out);
            system.compressor_gain_reduction_db()
        }

        let full = meter(1.0);
        let quiet = meter(0.1);
        assert!(
            (full - quiet).abs() < 1.0e-6,
            "the fader must not change bus dynamics: {full} vs {quiet}"
        );
    }

    #[test]
    fn the_master_bus_works_in_mono() {
        use crate::master_bus::EqBand;

        let system = AudioSystem::new(AudioConfig {
            channels: 1,
            ..Default::default()
        });
        let id = system.register_sound(tone(48000, 1.0, 440.0));
        assert!(system.play_sound(id, None));
        system.set_eq_section(EqBand::Peak, 440.0, 12.0, 1.0);
        system.set_eq_enabled(EqBand::Peak, true);
        system.set_limiter_enabled(true);
        let mut out = vec![0.0; 4_800];
        system.mix_interleaved(&mut out);
        assert!(out.iter().all(|s| s.is_finite() && s.abs() <= 1.0));
        assert!(rms(&out) > 0.1);
    }

    #[test]
    fn hostile_master_bus_parameters_never_poison_the_mix() {
        use crate::master_bus::{CompressorSettings, EqBand};

        let system = AudioSystem::default();
        let id = system.register_sound(tone(48000, 1.0, 440.0));
        assert!(system.play_sound(id, None));
        system.set_eq_section(EqBand::LowShelf, f32::NAN, f32::INFINITY, -1.0);
        system.set_eq_enabled(EqBand::LowShelf, true);
        system.set_eq_section(EqBand::Peak, -1.0e9, f32::NAN, f32::NAN);
        system.set_eq_enabled(EqBand::Peak, true);
        system.set_eq_section(EqBand::HighShelf, 1.0e9, -1.0e9, 1.0e9);
        system.set_eq_enabled(EqBand::HighShelf, true);
        system.set_compressor(CompressorSettings {
            enabled: true,
            threshold_db: f32::NAN,
            ratio: f32::INFINITY,
            attack_seconds: -1.0,
            release_seconds: f32::NAN,
            knee_db: f32::NAN,
            makeup_db: f32::NAN,
        });
        system.set_limiter_enabled(true);
        system.set_limiter_threshold(f32::NAN);

        let mut out = vec![0.0; 4_800 * 2];
        system.mix_interleaved(&mut out);
        assert!(out.iter().all(|s| s.is_finite() && s.abs() <= 1.0));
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

    /// Rates around the buffer-sizing edges plus absurd ones.
    const MIX_RATES: [u32; 9] = [0, 1, 8, 11, 44_100, 48_000, 96_000, 768_000, u32::MAX];

    fn hostile_vec3(rng: &mut Rng) -> Vec3 {
        Vec3::new(rng.pick(&HOSTILE), rng.pick(&HOSTILE), rng.pick(&HOSTILE))
    }

    fn hostile_zone(rng: &mut Rng) -> ReverbZone {
        use crate::reverb_zone::ZoneShape;

        let mut zone = if rng.next_u32() & 1 == 0 {
            ReverbZone::aabb(hostile_vec3(rng), hostile_vec3(rng), rng.pick(&HOSTILE))
        } else {
            ReverbZone::sphere(hostile_vec3(rng), rng.pick(&HOSTILE), rng.pick(&HOSTILE))
        };
        // Raw public-field writes on top of the sanitising constructors.
        zone.send = rng.pick(&HOSTILE);
        zone.fade_distance = rng.pick(&HOSTILE);
        if rng.next_u32() & 3 == 0 {
            zone.shape = if rng.next_u32() & 1 == 0 {
                ZoneShape::Aabb {
                    min: hostile_vec3(rng),
                    max: hostile_vec3(rng),
                }
            } else {
                ZoneShape::Sphere {
                    center: hostile_vec3(rng),
                    radius: rng.pick(&HOSTILE),
                }
            };
        }
        zone
    }

    /// A system built entirely from hostile values: config, listener, zones,
    /// sounds, voices and bus controls.
    fn hostile_system(rng: &mut Rng, channels: u16) -> AudioSystem {
        let system = AudioSystem::new(AudioConfig {
            sample_rate: rng.pick(&MIX_RATES),
            channels,
            buffer_size: rng.next_u32(),
            max_voices: 8 + (rng.next_u32() % 8) as usize,
            master_volume: rng.pick(&HOSTILE),
            doppler_factor: rng.pick(&HOSTILE),
            speed_of_sound: rng.pick(&HOSTILE),
        });
        system.set_master_volume(rng.pick(&HOSTILE));
        system.set_listener_position(hostile_vec3(rng));
        system.set_listener_orientation(hostile_vec3(rng), hostile_vec3(rng));
        system.set_listener_velocity(hostile_vec3(rng));
        system.set_reverb_wet(rng.pick(&HOSTILE));
        for _ in 0..(rng.next_u32() % 3) {
            system.add_reverb_zone(hostile_zone(rng));
        }
        let groups = [
            ChannelGroup::Master,
            ChannelGroup::Music,
            ChannelGroup::SFX,
            ChannelGroup::Voice,
            ChannelGroup::Ambient,
            ChannelGroup::UI,
        ];
        for _ in 0..1 + (rng.next_u32() % 4) {
            let source_channels = 1 + (rng.next_u32() % 8) as u16;
            let source_frames = (rng.next_u32() % 32) as usize;
            let samples: Vec<f32> = (0..source_frames * source_channels as usize)
                .map(|_| rng.pick(&HOSTILE))
                .collect();
            let mut sound = Sound::new(
                "hostile",
                SoundFormat::PCM16,
                rng.pick(&MIX_RATES),
                source_channels,
            )
            .with_samples(samples)
            .with_playback_mode(rng.pick(&[
                PlaybackMode::Once,
                PlaybackMode::Loop,
                PlaybackMode::PingPong,
            ]))
            .with_volume(rng.pick(&HOSTILE))
            .with_pitch(rng.pick(&HOSTILE))
            .with_distance_range(rng.pick(&HOSTILE), rng.pick(&HOSTILE))
            .with_position(hostile_vec3(rng))
            .with_velocity(hostile_vec3(rng));
            // Raw public-field writes on top of the builders.
            sound.volume = rng.pick(&HOSTILE);
            sound.min_distance = rng.pick(&HOSTILE);
            sound.max_distance = rng.pick(&HOSTILE);

            let id = system.register_sound(sound);
            let position = if rng.next_u32() & 1 == 0 {
                Some(hostile_vec3(rng))
            } else {
                None
            };
            system.play_sound_on(id, position, rng.pick(&groups));
            system.set_sound_volume(id, rng.pick(&HOSTILE));
            system.set_sound_pitch(id, rng.pick(&HOSTILE));
            system.set_sound_position(id, Some(hostile_vec3(rng)));
            system.set_sound_velocity(id, hostile_vec3(rng));
            system.set_sound_low_pass(id, rng.pick(&HOSTILE));
            system.set_sound_occlusion(id, rng.pick(&HOSTILE));
            system.set_sound_occlusion_params(
                id,
                OcclusionParams {
                    max_attenuation: rng.pick(&HOSTILE),
                    min_cutoff_hz: rng.pick(&HOSTILE),
                },
            );
            system.set_sound_priority(id, rng.pick(&HOSTILE));
            system.set_sound_admission_priority(id, rng.pick(&HOSTILE));
            system.set_sound_group(id, rng.pick(&groups));
        }
        system.set_group_volume(rng.pick(&groups), rng.pick(&HOSTILE));
        system.set_group_muted(rng.pick(&groups), rng.next_u32() & 1 == 0);
        system.set_group_solo(rng.pick(&groups), rng.next_u32() & 1 == 0);
        if rng.next_u32() & 3 == 0 {
            system.set_voice_cap((rng.next_u32() % 5) as usize);
        }
        system
    }

    #[test]
    fn mix_sweep_stays_finite_and_bounded_for_one_to_eight_channels() {
        let mut cases = 0usize;
        for channels in 1..=8u16 {
            let mut rng = Rng::new(0x4D49_5800 ^ channels as u32);
            for _ in 0..250 {
                let system = hostile_system(&mut rng, channels);
                let send = system.reverb_send_at(hostile_vec3(&mut rng));
                assert!(
                    send.is_finite() && (0.0..=1.0).contains(&send),
                    "channels {channels}: zone send {send}"
                );

                // Full frames, plus a partial trailing chunk every other case.
                let frames = 1 + (rng.next_u32() % 64) as usize;
                let mut len = frames * channels as usize;
                if rng.next_u32() & 1 == 0 {
                    len += (rng.next_u32() % channels as u32) as usize;
                }
                let mut out = vec![0.0f32; len];
                let rendered = system.mix_interleaved(&mut out);
                assert_eq!(rendered, len / channels as usize);
                for (index, sample) in out.iter().enumerate() {
                    assert!(
                        sample.is_finite() && sample.abs() <= 1.0,
                        "channels {channels}: sample {index} is {sample}"
                    );
                }

                // A second mix over the advanced state must stay bounded too.
                let mut again = vec![0.0f32; len];
                assert_eq!(system.mix_interleaved(&mut again), rendered);
                assert!(again.iter().all(|s| s.is_finite() && s.abs() <= 1.0));
                cases += 2;
            }
        }
        assert_eq!(cases, 8 * 250 * 2);
    }

    #[test]
    fn channel_count_zero_is_mono_and_huge_render_nothing() {
        // `channels` is a `u16`; zero is coerced to mono, never a division by
        // zero. The whole buffer is one frame per sample.
        let mono = AudioSystem::new(AudioConfig {
            channels: 1,
            ..Default::default()
        });
        let zero = AudioSystem::new(AudioConfig {
            channels: 0,
            ..Default::default()
        });
        for system in [&mono, &zero] {
            let id = system.register_sound(tone(48_000, 0.5, 440.0));
            assert!(system.play_sound(id, None));
        }
        let mut mono_out = vec![0.0f32; 64];
        let mut zero_out = vec![0.0f32; 64];
        assert_eq!(mono.mix_interleaved(&mut mono_out), 64);
        assert_eq!(zero.mix_interleaved(&mut zero_out), 64);
        assert_eq!(mono_out, zero_out, "channels=0 must render exactly like mono");

        // The largest count is one full frame of a u16::MAX buffer; anything
        // shorter is zero frames and still clears the caller's buffer.
        let huge = AudioSystem::new(AudioConfig {
            channels: u16::MAX,
            ..Default::default()
        });
        let id = huge.register_sound(tone(48_000, 0.5, 440.0));
        assert!(huge.play_sound(id, None));
        let mut short = vec![7.0f32; u16::MAX as usize - 1];
        assert_eq!(huge.mix_interleaved(&mut short), 0);
        assert!(
            short.iter().all(|s| *s == 0.0),
            "a zero-frame render still clears the buffer"
        );

        let mut one = vec![0.0f32; u16::MAX as usize];
        assert_eq!(huge.mix_interleaved(&mut one), 1);
        assert!(one.iter().all(|s| s.is_finite() && s.abs() <= 1.0));
    }

    #[test]
    fn distance_fade_is_bounded_and_monotone_through_the_mixer() {
        // The "fade" of a source is its distance attenuation. Every range is
        // swept through the public mix, including raw hostile field writes.
        let ranges = [
            (0.0f32, 0.0f32),
            (0.0, 1.0),
            (1.0, 100.0),
            (10.0, 5.0),
            (0.5, f32::MAX),
            (f32::MAX, f32::MAX),
            (f32::NAN, 100.0),
            (1.0, f32::NAN),
            (f32::INFINITY, f32::INFINITY),
            (-5.0, -1.0),
        ];
        for (min, max) in ranges {
            let system = AudioSystem::new(AudioConfig {
                channels: 1,
                sample_rate: 48_000,
                ..Default::default()
            });
            let mut sound = Sound::new("dc", SoundFormat::PCM16, 48_000, 1)
                .with_samples(vec![1.0; 4_800]);
            sound.min_distance = min;
            sound.max_distance = max;
            let id = system.register_sound(sound);
            let mut previous = 1.0f32;
            for step in 0..=200 {
                let distance = step as f32 * 0.5;
                system.stop_sound(id);
                assert!(system.play_sound(id, Some(Vec3::new(distance, 0.0, 0.0))));
                let mut out = [0.0f32; 1];
                assert_eq!(system.mix_interleaved(&mut out), 1);
                let gain = out[0];
                assert!(
                    gain.is_finite() && (0.0..=1.0).contains(&gain),
                    "min {min} max {max} distance {distance}: {gain}"
                );
                assert!(
                    gain <= previous + 1.0e-6,
                    "the fade must not rise with distance: min {min} max {max} \
                     distance {distance}: {gain} > {previous}"
                );
                previous = gain.max(0.0);
            }
        }
    }

    #[test]
    fn zero_input_is_exact_silence_across_every_channel_count() {
        for channels in 1..=8u16 {
            let system = AudioSystem::new(AudioConfig {
                channels,
                ..Default::default()
            });
            system.set_reverb_wet(1.0);
            system.add_reverb_zone(ReverbZone::sphere(Vec3::ZERO, 10.0, 1.0));
            let id = system.register_sound(
                Sound::new("silence", SoundFormat::PCM16, 48_000, 2)
                    .with_samples(vec![0.0; 4_800]),
            );
            assert!(system.play_sound(id, Some(Vec3::new(5.0, 0.0, 0.0))));
            let mut out = vec![0.0f32; 64 * channels as usize];
            assert_eq!(system.mix_interleaved(&mut out), 64);
            assert!(
                out.iter().all(|s| *s == 0.0),
                "channels {channels}: zero input must stay exact silence"
            );

            // A pre-filled buffer is cleared even when nothing renders.
            let mut nothing = vec![f32::NAN; channels as usize - 1];
            assert_eq!(system.mix_interleaved(&mut nothing), 0);
            assert!(nothing.iter().all(|s| *s == 0.0));
        }
    }

    #[test]
    fn huge_finite_samples_survive_the_mono_and_centre_downmix() {
        // Failing-first pin: `(left + right) * 0.5` overflows to infinity for
        // same-sign samples above f32::MAX / 2; the final clamp then turns the
        // overflow into silence, dropping a finite signal entirely.
        let huge = f32::MAX;

        let mono = AudioSystem::new(AudioConfig {
            channels: 1,
            ..Default::default()
        });
        let id = mono.register_sound(
            Sound::new("huge", SoundFormat::PCM16, 48_000, 1).with_samples(vec![huge; 64]),
        );
        assert!(mono.play_sound(id, None));
        let mut out = vec![0.0f32; 16];
        mono.mix_interleaved(&mut out);
        assert!(
            out.iter().any(|sample| *sample != 0.0),
            "a huge finite mono source was silenced by the downmix overflow"
        );
        assert!(out.iter().all(|sample| sample.is_finite()));

        // Surround layouts fold the centre into the extra channels the same way.
        let surround = AudioSystem::new(AudioConfig {
            channels: 4,
            ..Default::default()
        });
        let id = surround.register_sound(
            Sound::new("huge", SoundFormat::PCM16, 48_000, 1).with_samples(vec![huge; 64]),
        );
        assert!(surround.play_sound(id, None));
        let mut out = vec![0.0f32; 16 * 4];
        surround.mix_interleaved(&mut out);
        for channel in 0..4 {
            assert!(
                out.iter()
                    .skip(channel)
                    .step_by(4)
                    .any(|sample| *sample != 0.0),
                "channel {channel} was silenced by the centre downmix overflow"
            );
        }
    }

    #[test]
    fn exhausted_id_spaces_panic_without_clobbering_live_entries() {
        let system = AudioSystem::default();
        assert_eq!(system.register_sound(tone(48_000, 0.5, 440.0)), 0);
        *system.next_sound_id.write() = u32::MAX;
        let panic = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            system.register_sound(tone(48_000, 0.5, 440.0))
        }));
        assert!(panic.is_err(), "the exhausted id space must panic, not wrap");
        assert_eq!(system.sound_count(), 1);
        assert!(system.get_sound(0).is_some(), "the live sound must survive");
        *system.next_sound_id.write() = 1;

        assert_eq!(
            system.add_reverb_zone(ReverbZone::sphere(Vec3::ZERO, 1.0, 1.0)),
            0
        );
        *system.next_zone_id.write() = u32::MAX;
        let panic = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            system.add_reverb_zone(ReverbZone::sphere(Vec3::ZERO, 1.0, 1.0))
        }));
        assert!(panic.is_err(), "the exhausted zone space must panic");
        assert_eq!(system.reverb_zone_count(), 1);
        assert!(system.remove_reverb_zone(0));
        *system.next_zone_id.write() = 1;

        let id = system.register_sound(tone(48_000, 0.5, 440.0));
        *system.next_voice_id.write() = u32::MAX;
        let panic = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            system.play_sound(id, None)
        }));
        assert!(panic.is_err(), "the exhausted voice space must panic");
        assert_eq!(system.voice_count(), 0, "no half-created voice may remain");
    }

    #[test]
    fn the_audio_system_sweep_replays_bit_exactly() {
        fn run(seed: u32) -> Vec<u32> {
            let mut rng = Rng::new(seed);
            let mut bits = Vec::new();
            for _ in 0..20 {
                let channels = 1 + (rng.next_u32() % 8) as u16;
                let system = hostile_system(&mut rng, channels);
                let frames = 1 + (rng.next_u32() % 16) as usize;
                let mut out = vec![0.0f32; frames * channels as usize];
                system.mix_interleaved(&mut out);
                bits.extend(out.iter().map(|sample| sample.to_bits()));
                let mut again = vec![0.0f32; frames * channels as usize];
                system.mix_interleaved(&mut again);
                bits.extend(again.iter().map(|sample| sample.to_bits()));
            }
            bits
        }
        assert_eq!(run(0xA0D1_0F00), run(0xA0D1_0F00), "same seed, same output");
        assert_ne!(run(0xA0D1_0F00), run(0x0F00_A0D1), "the seed must matter");
    }
}
