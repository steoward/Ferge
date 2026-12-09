//! Streaming software audio mixer with a `winmm` `waveOut` output.
//!
//! `ow-audio` owns the mixer (voice management, resampling, 3D panning and
//! attenuation, WAV decoding); this module only owns the game-facing sound
//! catalogue and the Windows output stream that pulls mixed buffers. On a
//! machine without a sound device everything degrades to silence and the game
//! keeps running.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use ow_audio::{wav, AudioConfig, AudioSystem, ChannelGroup, PlaybackMode, ReverbZone};
use ow_math::Vec3;

use crate::collision;
use crate::level::{
    Level, CEILING_Y, INTERIOR_MAX_X, INTERIOR_MAX_Z, INTERIOR_MIN_X, INTERIOR_MIN_Z,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Sound {
    Pistol,
    Rifle,
    Explosion,
    Alarm,
    Wind,
    Cash,
    Impact,
    Siren,
    TrainHorn,
    TrainCrash,
}

impl Sound {
    pub fn file_name(self) -> &'static str {
        match self {
            Sound::Pistol => "pistol.wav",
            Sound::Rifle => "rifle.wav",
            Sound::Explosion => "explosion.wav",
            Sound::Alarm => "alarm.wav",
            Sound::Wind => "wind.wav",
            Sound::Cash => "cash.wav",
            Sound::Impact => "impact.wav",
            Sound::Siren => "siren.wav",
            Sound::TrainHorn => "train_horn.wav",
            Sound::TrainCrash => "train_crash.wav",
        }
    }

    pub fn is_loop(self) -> bool {
        matches!(self, Sound::Alarm | Sound::Wind | Sound::Siren)
    }

    /// Distance at which the sound fades out completely, in metres.
    fn max_distance(self) -> f32 {
        match self {
            Sound::Explosion => 220.0,
            Sound::TrainCrash | Sound::TrainHorn => 260.0,
            Sound::Siren => 160.0,
            Sound::Rifle => 90.0,
            Sound::Pistol => 70.0,
            Sound::Alarm => 80.0,
            Sound::Impact => 60.0,
            Sound::Cash => 35.0,
            Sound::Wind => 0.0,
        }
    }

    /// Mixer bus this sound feeds.
    fn group(self) -> ChannelGroup {
        match self {
            Sound::Wind => ChannelGroup::Ambient,
            _ => ChannelGroup::SFX,
        }
    }
}

const ALL: [Sound; 10] = [
    Sound::Pistol,
    Sound::Rifle,
    Sound::Explosion,
    Sound::Alarm,
    Sound::Wind,
    Sound::Cash,
    Sound::Impact,
    Sound::Siren,
    Sound::TrainHorn,
    Sound::TrainCrash,
];

// ---------------------------------------------------------------------------
// Occlusion
// ---------------------------------------------------------------------------

/// A positional source is re-raycast every this many frames (~10 Hz at 60).
pub const OCCLUSION_REFRESH_FRAMES: u32 = 6;

/// One-shot sources stop being considered this many frames after they play.
const OCCLUSION_ONE_SHOT_TTL_FRAMES: u32 = 360;

/// Occlusion reached when the first blocker hugs the source.
const OCCLUSION_MIN: f32 = 0.35;
/// Occlusion reached when the first blocker sits at the listener.
const OCCLUSION_MAX: f32 = 1.0;

/// Cached occlusion state for one positional source.
#[derive(Clone, Copy, Debug)]
struct OcclusionSource {
    position: Vec3,
    /// Last factor handed to the mixer (`0` clear, `1` blocked).
    factor: f32,
    last_ray_frame: Option<u32>,
    /// Frames left before a one-shot source is forgotten (`None` for loops).
    ttl: Option<u32>,
}

/// Per-source occlusion cache driven by [`OcclusionCache::advance`].
///
/// Raycasts are the expensive part, so a source keeps its previous result
/// until its refresh slot comes around again.
#[derive(Default)]
struct OcclusionCache {
    sources: HashMap<Sound, OcclusionSource>,
    frame: u32,
}

impl OcclusionCache {
    /// Records where a source is emitting from and how long it lives.
    fn track(&mut self, sound: Sound, position: Vec3, ttl: Option<u32>) {
        let source = self.sources.entry(sound).or_insert(OcclusionSource {
            position,
            factor: 0.0,
            last_ray_frame: None,
            ttl,
        });
        source.position = position;
        source.ttl = ttl;
    }

    fn untrack(&mut self, sound: Sound) {
        self.sources.remove(&sound);
    }

    fn clear(&mut self) {
        self.sources.clear();
    }

    fn factor(&self, sound: Sound) -> Option<f32> {
        self.sources.get(&sound).map(|source| source.factor)
    }

    /// Advances one frame, drops expired one-shots and returns the factors
    /// that changed. `hit_distance` returns where the first blocker sits on
    /// the listener→source ray, if any.
    fn advance(
        &mut self,
        listener: Vec3,
        mut hit_distance: impl FnMut(Vec3, Vec3) -> Option<f32>,
    ) -> Vec<(Sound, f32)> {
        self.frame = self.frame.wrapping_add(1);
        let frame = self.frame;

        self.sources.retain(|_, source| {
            if let Some(ttl) = source.ttl.as_mut() {
                if *ttl == 0 {
                    return false;
                }
                *ttl -= 1;
            }
            true
        });

        let mut updates = Vec::new();
        for (sound, source) in self.sources.iter_mut() {
            if !occlusion_due(source.last_ray_frame, frame, OCCLUSION_REFRESH_FRAMES) {
                continue;
            }
            source.last_ray_frame = Some(frame);
            let distance = (source.position - listener).length();
            let factor = occlusion_from_hit(hit_distance(listener, source.position), distance);
            if (factor - source.factor).abs() > 1.0e-4 {
                source.factor = factor;
                updates.push((*sound, factor));
            }
        }
        updates
    }
}

/// Whether a source may raycast on `frame`, given its last ray.
fn occlusion_due(last_ray_frame: Option<u32>, frame: u32, interval: u32) -> bool {
    match last_ray_frame {
        None => true,
        Some(last) => interval == 0 || frame.wrapping_sub(last) >= interval,
    }
}

/// Maps the first blocker on the listener→source ray to an occlusion factor.
///
/// No blocker is clear (`0`). A blocker at the listener hides the whole path
/// and reaches [`OCCLUSION_MAX`]; one hugging the source still muffles with
/// [`OCCLUSION_MIN`]. Degenerate geometry stays clear.
fn occlusion_from_hit(hit_distance: Option<f32>, source_distance: f32) -> f32 {
    let Some(hit_distance) = hit_distance else {
        return 0.0;
    };
    if !source_distance.is_finite() || source_distance <= 1.0e-3 {
        return 0.0;
    }
    if !hit_distance.is_finite() {
        return OCCLUSION_MAX;
    }
    let blocked = ((source_distance - hit_distance.max(0.0)) / source_distance).clamp(0.0, 1.0);
    (OCCLUSION_MIN + (OCCLUSION_MAX - OCCLUSION_MIN) * blocked).clamp(0.0, 1.0)
}

// ---------------------------------------------------------------------------
// Reverb zones and radio
// ---------------------------------------------------------------------------

/// Reverb send reached inside the bank interior.
pub const BANK_INTERIOR_REVERB_SEND: f32 = 0.6;
/// Cross-fade width of the bank interior zone, in metres.
pub const BANK_INTERIOR_REVERB_FADE: f32 = 2.0;

/// Length of the synthesized radio loop, in seconds.
const RADIO_LOOP_SECONDS: f32 = 4.0;

/// Reverb zone covering the bank interior: a wet AABB that fades out through
/// the walls so the street stays dry.
pub fn bank_interior_zone() -> ReverbZone {
    ReverbZone::aabb(
        Vec3::new(INTERIOR_MIN_X, 0.0, INTERIOR_MIN_Z),
        Vec3::new(INTERIOR_MAX_X, CEILING_Y, INTERIOR_MAX_Z),
        BANK_INTERIOR_REVERB_SEND,
    )
    .with_fade(BANK_INTERIOR_REVERB_FADE)
}

/// Synthesizes the looping radio bed registered at startup.
///
/// Eight enveloped notes of a minor arpeggio over a steady bass; each note
/// fades to silence at its edges so the loop point is click-free. It goes
/// through the normal [`AudioSystem::register_sound`] path like any WAV.
fn radio_loop(sample_rate: u32) -> ow_audio::Sound {
    let rate = sample_rate.max(8_000);
    let frames = (rate as f32 * RADIO_LOOP_SECONDS).round() as usize;
    let step = (frames / 8).max(1);
    const NOTES: [f32; 4] = [220.0, 261.63, 329.63, 392.0];

    let mut samples = Vec::with_capacity(frames);
    for i in 0..frames {
        let note = NOTES[(i / step) % NOTES.len()];
        let t = i as f32 / rate as f32;
        let lead = (std::f32::consts::TAU * note * t).sin() * 0.3;
        let bass = (std::f32::consts::TAU * 55.0 * t).sin() * 0.25;
        let local = (i % step) as f32 / step as f32;
        let envelope = (local * std::f32::consts::PI).sin();
        samples.push((lead + bass) * envelope);
    }

    ow_audio::Sound::new("radio", ow_audio::SoundFormat::PCM16, rate, 1)
        .with_samples(samples)
        .with_playback_mode(PlaybackMode::Loop)
        .with_volume(0.5)
}

pub struct Audio {
    root: PathBuf,
    enabled: bool,
    ids: HashMap<Sound, u32>,
    /// Loops currently running, so `play_loop` is idempotent.
    looping: HashMap<Sound, bool>,
    system: Arc<AudioSystem>,
    stream: Option<AudioStream>,
    /// Latest listener position, mirrored for occlusion queries.
    listener_position: Vec3,
    /// Per-source occlusion cache, refreshed at a fixed rate.
    occlusion: OcclusionCache,
    /// Id of the bank interior reverb zone while it is registered.
    bank_zone: Option<u32>,
    /// Synthesized music loop and whether it is currently playing.
    radio_id: u32,
    radio_active: bool,
    /// Sound events requested this run (used by the smoke test log).
    pub played: Vec<&'static str>,
    /// Files that were found at startup.
    pub loaded: Vec<&'static str>,
}

impl Audio {
    /// Scans `root` for the generated WAV files. Missing files simply stay
    /// silent; nothing here can fail the game.
    pub fn new(root: &Path, enabled: bool) -> Self {
        let system = Arc::new(AudioSystem::new(AudioConfig {
            sample_rate: 48_000,
            channels: 2,
            buffer_size: 1024,
            max_voices: 64,
            ..AudioConfig::default()
        }));

        let mut ids = HashMap::new();
        let mut loaded = Vec::new();
        for sound in ALL {
            let path = root.join(sound.file_name());
            if !path.is_file() {
                continue;
            }
            match wav::decode_wav_file(&path) {
                Ok(mut decoded) => {
                    decoded.min_distance = 1.5;
                    decoded.max_distance = sound.max_distance();
                    if sound.is_loop() {
                        decoded.playback_mode = PlaybackMode::Loop;
                    }
                    let id = system.register_sound(decoded);
                    ids.insert(sound, id);
                    loaded.push(sound.file_name());
                }
                Err(e) => eprintln!("[AUDIO] {} rejected: {}", path.display(), e),
            }
        }
        let radio_id = system.register_sound(radio_loop(48_000));
        system.initialize();
        let bank_zone = Some(system.add_reverb_zone(bank_interior_zone()));

        let stream = if enabled && !ids.is_empty() {
            spawn_output(system.clone())
        } else {
            None
        };

        Self {
            root: root.to_path_buf(),
            enabled,
            ids,
            looping: HashMap::new(),
            system,
            stream,
            listener_position: Vec3::ZERO,
            occlusion: OcclusionCache::default(),
            bank_zone,
            radio_id,
            radio_active: false,
            played: Vec::new(),
            loaded,
        }
    }

    /// Audio root used by the launcher: `<assets>/audio`.
    pub fn resolve_root(assets_root: &Path) -> PathBuf {
        let candidate = assets_root.join("audio");
        if candidate.is_dir() {
            candidate
        } else {
            PathBuf::from("assets/audio")
        }
    }

    pub fn is_enabled(&self) -> bool {
        self.enabled
    }

    pub fn set_enabled(&mut self, enabled: bool) {
        self.enabled = enabled;
        if !enabled {
            self.stop_all();
        }
    }

    pub fn has(&self, s: Sound) -> bool {
        self.ids.contains_key(&s)
    }

    /// Updates the listener used by every positional voice.
    pub fn set_listener(&mut self, position: Vec3, forward: Vec3) {
        self.listener_position = position;
        self.system.set_listener_position(position);
        self.system.set_listener_orientation(forward, Vec3::UP);
    }

    /// Refreshes occlusion for positional sources from the listener.
    ///
    /// Each source is re-raycast every [`OCCLUSION_REFRESH_FRAMES`] frames
    /// against `level`, so this is cheap enough to call once per frame after
    /// [`Self::set_listener`].
    pub fn update_occlusion(&mut self, level: &Level) {
        if !self.enabled {
            return;
        }
        let listener = self.listener_position;
        let updates = self.occlusion.advance(listener, |from, to| {
            let delta = to - from;
            let distance = delta.length();
            if distance <= 1.0e-3 {
                return None;
            }
            collision::raycast_level(level, from, delta / distance, distance).map(|hit| hit.t)
        });
        for (sound, factor) in updates {
            if let Some(&id) = self.ids.get(&sound) {
                self.system.set_sound_occlusion(id, factor);
            }
        }
    }

    pub fn set_master_volume(&mut self, volume: f32) {
        self.system.set_master_volume(volume);
    }

    /// Plays a one-shot sound in 2D. Returns false when the file is missing.
    pub fn play(&mut self, s: Sound) -> bool {
        self.play_at(s, None)
    }

    /// Plays a one-shot at a world position (3D attenuation and panning).
    pub fn play_at(&mut self, s: Sound, position: Option<Vec3>) -> bool {
        if !self.enabled {
            return false;
        }
        let Some(&id) = self.ids.get(&s) else {
            return false;
        };
        self.played.push(s.file_name());
        let started = self.system.play_sound_on(id, position, s.group());
        if started {
            if let Some(position) = position {
                let ttl = if s.is_loop() {
                    None
                } else {
                    Some(OCCLUSION_ONE_SHOT_TTL_FRAMES)
                };
                self.occlusion.track(s, position, ttl);
                if let Some(factor) = self.occlusion.factor(s) {
                    self.system.set_sound_occlusion(id, factor);
                }
            }
        }
        started
    }

    /// Starts a looping bed (wind, alarm, siren). Repeated calls are no-ops.
    pub fn play_loop(&mut self, s: Sound) -> bool {
        self.play_loop_at(s, None)
    }

    pub fn play_loop_at(&mut self, s: Sound, position: Option<Vec3>) -> bool {
        if !self.enabled || self.looping.get(&s).copied().unwrap_or(false) {
            return false;
        }
        let Some(&id) = self.ids.get(&s) else {
            return false;
        };
        if self.system.play_looping_sound_on(id, position, s.group()) {
            self.looping.insert(s, true);
            if let Some(position) = position {
                self.occlusion.track(s, position, None);
                if let Some(factor) = self.occlusion.factor(s) {
                    self.system.set_sound_occlusion(id, factor);
                }
            }
            self.played.push(s.file_name());
            true
        } else {
            false
        }
    }

    /// Moves an active loop (for example the siren following the police car).
    pub fn set_loop_position(&mut self, s: Sound, position: Vec3) {
        if !self.looping.get(&s).copied().unwrap_or(false) {
            return;
        }
        if let Some(&id) = self.ids.get(&s) {
            self.system.set_sound_position(id, Some(position));
            self.occlusion.track(s, position, None);
        }
    }

    pub fn stop_loop(&mut self, s: Sound) {
        if !self.looping.get(&s).copied().unwrap_or(false) {
            return;
        }
        self.looping.insert(s, false);
        self.occlusion.untrack(s);
        if let Some(&id) = self.ids.get(&s) {
            self.system.stop_sound(id);
        }
    }

    pub fn stop_all(&mut self) {
        for v in self.looping.values_mut() {
            *v = false;
        }
        self.occlusion.clear();
        self.radio_active = false;
        self.system.stop_all();
    }

    // -- Reverb zones ------------------------------------------------------

    /// Adds a reverb zone and returns its id.
    pub fn add_reverb_zone(&mut self, zone: ReverbZone) -> u32 {
        self.system.add_reverb_zone(zone)
    }

    /// Removes a reverb zone by id; returns whether it existed.
    pub fn remove_reverb_zone(&mut self, id: u32) -> bool {
        self.system.remove_reverb_zone(id)
    }

    /// Registers or removes the bank interior reverb zone.
    ///
    /// The prologue loads the bank interior with the level, so [`Audio::new`]
    /// registers it up front; this stays idempotent for level reloads.
    /// Returns whether the registered state changed.
    pub fn set_bank_interior_loaded(&mut self, loaded: bool) -> bool {
        if loaded {
            if self.bank_zone.is_some() {
                return false;
            }
            self.bank_zone = Some(self.system.add_reverb_zone(bank_interior_zone()));
            true
        } else {
            match self.bank_zone.take() {
                Some(id) => self.system.remove_reverb_zone(id),
                None => false,
            }
        }
    }

    /// Whether the bank interior reverb zone is currently registered.
    pub fn bank_interior_loaded(&self) -> bool {
        self.bank_zone.is_some()
    }

    // -- Radio -------------------------------------------------------------

    /// Starts the looping radio bed on the `Music` bus. Repeated calls while
    /// it plays are no-ops.
    pub fn start_radio(&mut self) -> bool {
        if !self.enabled || self.radio_active {
            return false;
        }
        if self
            .system
            .play_looping_sound_on(self.radio_id, None, ChannelGroup::Music)
        {
            self.radio_active = true;
            self.played.push("radio");
            true
        } else {
            false
        }
    }

    /// Stops the radio loop; returns whether it was playing.
    pub fn stop_radio(&mut self) -> bool {
        if !self.radio_active {
            return false;
        }
        self.radio_active = false;
        self.system.stop_sound(self.radio_id);
        true
    }

    pub fn radio_playing(&self) -> bool {
        self.radio_active
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// One-line summary for the startup log.
    pub fn report(&self) -> String {
        if self.loaded.is_empty() {
            format!("audio: silent (no WAV files in {})", self.root.display())
        } else {
            format!(
                "audio: {} of {} sounds loaded from {} ({} voices mixed)",
                self.loaded.len(),
                ALL.len(),
                self.root.display(),
                self.system.config().max_voices
            )
        }
    }
}

// ---------------------------------------------------------------------------
// Output stream
// ---------------------------------------------------------------------------

struct AudioStream {
    stop: Arc<std::sync::atomic::AtomicBool>,
    handle: Option<std::thread::JoinHandle<()>>,
}

impl Drop for AudioStream {
    fn drop(&mut self) {
        self.stop
            .store(true, std::sync::atomic::Ordering::Relaxed);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

fn spawn_output(system: Arc<AudioSystem>) -> Option<AudioStream> {
    #[cfg(windows)]
    {
        waveout::spawn(system)
    }
    #[cfg(not(windows))]
    {
        let _ = system;
        None
    }
}

#[cfg(windows)]
mod waveout {
    use std::ffi::c_void;
    use std::ptr::null_mut;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;
    use std::time::Duration;

    use ow_audio::AudioSystem;

    const WAVE_MAPPER: u32 = 0xFFFF_FFFF;
    const WAVE_FORMAT_PCM: u16 = 1;
    const CALLBACK_NULL: u32 = 0;
    const WHDR_DONE: u32 = 0x0000_0001;
    const WHDR_PREPARED: u32 = 0x0000_0002;
    const WHDR_INQUEUE: u32 = 0x0000_0010;
    const FRAMES: usize = 1024;
    const BUFFERS: usize = 4;

    type WaveOutHandle = *mut c_void;

    #[repr(C)]
    struct WaveFormatEx {
        w_format_tag: u16,
        n_channels: u16,
        n_samples_per_sec: u32,
        n_avg_bytes_per_sec: u32,
        n_block_align: u16,
        w_bits_per_sample: u16,
        cb_size: u16,
    }

    #[repr(C)]
    struct WaveHdr {
        lp_data: *mut u8,
        dw_buffer_length: u32,
        dw_bytes_recorded: u32,
        dw_user: usize,
        dw_flags: u32,
        dw_loops: u32,
        lp_next: *mut WaveHdr,
        reserved: usize,
    }

    #[link(name = "winmm")]
    extern "system" {
        fn waveOutGetNumDevs() -> u32;
        fn waveOutOpen(
            phwo: *mut WaveOutHandle,
            u_device_id: u32,
            pwfx: *const WaveFormatEx,
            dw_callback: usize,
            dw_instance: usize,
            fdw_open: u32,
        ) -> u32;
        fn waveOutPrepareHeader(hwo: WaveOutHandle, pwh: *mut WaveHdr, cbwh: u32) -> u32;
        fn waveOutUnprepareHeader(hwo: WaveOutHandle, pwh: *mut WaveHdr, cbwh: u32) -> u32;
        fn waveOutWrite(hwo: WaveOutHandle, pwh: *mut WaveHdr, cbwh: u32) -> u32;
        fn waveOutReset(hwo: WaveOutHandle) -> u32;
        fn waveOutClose(hwo: WaveOutHandle) -> u32;
    }

    struct Block {
        data: Vec<i16>,
        header: WaveHdr,
    }

    impl Block {
        fn new(frames: usize, channels: u16) -> Self {
            let mut data = vec![0i16; frames * channels as usize];
            let header = WaveHdr {
                lp_data: data.as_mut_ptr() as *mut u8,
                dw_buffer_length: (data.len() * 2) as u32,
                dw_bytes_recorded: 0,
                dw_user: 0,
                dw_flags: 0,
                dw_loops: 0,
                lp_next: null_mut(),
                reserved: 0,
            };
            Self { data, header }
        }

        fn fill(&mut self, mixed: &[f32]) {
            for (dst, src) in self.data.iter_mut().zip(mixed) {
                *dst = (src.clamp(-1.0, 1.0) * 32767.0) as i16;
            }
        }
    }

    pub fn spawn(system: Arc<AudioSystem>) -> Option<super::AudioStream> {
        unsafe {
            if waveOutGetNumDevs() == 0 {
                return None;
            }
        }
        let stop = Arc::new(AtomicBool::new(false));
        let stop_thread = stop.clone();
        let handle = std::thread::Builder::new()
            .name("ferge-audio".into())
            .spawn(move || run(system, stop_thread))
            .ok()?;
        Some(super::AudioStream {
            stop,
            handle: Some(handle),
        })
    }

    fn run(system: Arc<AudioSystem>, stop: Arc<AtomicBool>) {
        let config = system.config();
        let channels = config.channels.max(1);
        let sample_rate = config.sample_rate.max(8000);
        let format = WaveFormatEx {
            w_format_tag: WAVE_FORMAT_PCM,
            n_channels: channels,
            n_samples_per_sec: sample_rate,
            n_avg_bytes_per_sec: sample_rate * channels as u32 * 2,
            n_block_align: channels * 2,
            w_bits_per_sample: 16,
            cb_size: 0,
        };
        let mut device: WaveOutHandle = null_mut();
        let rc = unsafe { waveOutOpen(&mut device, WAVE_MAPPER, &format, 0, 0, CALLBACK_NULL) };
        if rc != 0 {
            eprintln!("[AUDIO] waveOutOpen failed ({rc}); output disabled");
            return;
        }

        let mut blocks: Vec<Block> = (0..BUFFERS).map(|_| Block::new(FRAMES, channels)).collect();
        let header_size = std::mem::size_of::<WaveHdr>() as u32;
        for block in blocks.iter_mut() {
            unsafe {
                waveOutPrepareHeader(device, &mut block.header, header_size);
            }
        }

        let mut mixed = vec![0f32; FRAMES * channels as usize];
        while !stop.load(Ordering::Relaxed) {
            for block in blocks.iter_mut() {
                let flags = block.header.dw_flags;
                if flags & WHDR_PREPARED != 0 && flags & WHDR_INQUEUE == 0 {
                    system.mix_interleaved(&mut mixed);
                    block.fill(&mixed);
                    block.header.dw_flags &= !WHDR_DONE;
                    block.header.dw_buffer_length = (block.data.len() * 2) as u32;
                    unsafe {
                        waveOutWrite(device, &mut block.header, header_size);
                    }
                }
            }
            std::thread::sleep(Duration::from_millis(2));
        }

        unsafe {
            waveOutReset(device);
            for block in blocks.iter_mut() {
                waveOutUnprepareHeader(device, &mut block.header, header_size);
            }
            waveOutClose(device);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn silent_audio(enabled: bool) -> Audio {
        Audio::new(Path::new("__missing_audio_assets__"), enabled)
    }

    #[test]
    fn occlusion_mapping_is_strongest_at_the_listener() {
        assert_eq!(occlusion_from_hit(None, 10.0), 0.0);

        let at_source = occlusion_from_hit(Some(9.5), 10.0);
        let middle = occlusion_from_hit(Some(5.0), 10.0);
        let at_listener = occlusion_from_hit(Some(0.0), 10.0);
        assert!(at_source > 0.0);
        assert!(at_source < middle);
        assert!(middle < at_listener);
        assert_eq!(at_listener, OCCLUSION_MAX);

        // Degenerate distances and garbage hits stay safe.
        assert_eq!(occlusion_from_hit(Some(1.0), 0.0), 0.0);
        assert_eq!(occlusion_from_hit(Some(f32::NAN), 10.0), OCCLUSION_MAX);
        assert_eq!(occlusion_from_hit(Some(1.0), f32::NAN), 0.0);
    }

    #[test]
    fn occlusion_cache_refreshes_at_the_rate_limit() {
        let mut cache = OcclusionCache::default();
        cache.track(Sound::Siren, Vec3::new(10.0, 0.0, 0.0), None);

        let mut rays = 0;
        for _ in 0..OCCLUSION_REFRESH_FRAMES {
            cache.advance(Vec3::ZERO, |_, _| {
                rays += 1;
                Some(5.0)
            });
        }
        assert_eq!(rays, 1, "only the first frame is due");
        let cached = cache.factor(Sound::Siren).unwrap();
        assert!((cached - occlusion_from_hit(Some(5.0), 10.0)).abs() < 1.0e-6);

        cache.advance(Vec3::ZERO, |_, _| {
            rays += 1;
            Some(5.0)
        });
        assert_eq!(rays, 2, "the source is due again after the interval");
    }

    #[test]
    fn occlusion_cache_forgets_expired_one_shots() {
        let mut cache = OcclusionCache::default();
        cache.track(Sound::Pistol, Vec3::new(3.0, 0.0, 0.0), Some(2));

        cache.advance(Vec3::ZERO, |_, _| None);
        cache.advance(Vec3::ZERO, |_, _| None);
        assert_eq!(
            cache.sources.len(),
            1,
            "ttl reaches zero on the second frame"
        );

        cache.advance(Vec3::ZERO, |_, _| None);
        assert!(cache.sources.is_empty());
        assert!(cache.factor(Sound::Pistol).is_none());
    }

    #[test]
    fn bank_interior_zone_covers_the_interior() {
        let zone = bank_interior_zone();
        assert_eq!(zone.send, BANK_INTERIOR_REVERB_SEND);
        assert_eq!(zone.fade_distance, BANK_INTERIOR_REVERB_FADE);

        let center = Vec3::new(
            (INTERIOR_MIN_X + INTERIOR_MAX_X) * 0.5,
            CEILING_Y * 0.5,
            (INTERIOR_MIN_Z + INTERIOR_MAX_Z) * 0.5,
        );
        assert_eq!(zone.weight_at(center), 1.0);
        assert_eq!(
            zone.weight_at(Vec3::new(INTERIOR_MAX_X + 50.0, 1.0, 20.0)),
            0.0
        );
    }

    #[test]
    fn bank_interior_zone_registration_is_idempotent() {
        let mut audio = silent_audio(false);
        assert!(audio.bank_interior_loaded());
        assert_eq!(audio.system.reverb_zone_count(), 1);

        assert!(!audio.set_bank_interior_loaded(true));
        assert_eq!(audio.system.reverb_zone_count(), 1);

        assert!(audio.set_bank_interior_loaded(false));
        assert!(!audio.bank_interior_loaded());
        assert_eq!(audio.system.reverb_zone_count(), 0);

        assert!(audio.set_bank_interior_loaded(true));
        assert_eq!(audio.system.reverb_zone_count(), 1);
    }

    #[test]
    fn radio_plays_and_stops_on_the_music_bus() {
        let mut audio = silent_audio(true);
        assert!(!audio.radio_playing());
        assert!(audio.start_radio());
        assert!(audio.radio_playing());
        assert_eq!(audio.system.voice_count(), 1);
        assert!(!audio.start_radio(), "repeated starts are no-ops");

        let mut out = vec![0.0; 480 * 2];
        audio.system.mix_interleaved(&mut out);
        assert!(out.iter().any(|sample| sample.abs() > 1.0e-4));
        assert!(audio.radio_playing(), "the loop must keep playing");

        assert!(audio.stop_radio());
        assert!(!audio.radio_playing());
        assert_eq!(audio.system.voice_count(), 0);
    }
}
