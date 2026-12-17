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

use ow_audio::{
    wav, AudioConfig, AudioSystem, ChannelGroup, CompressorSettings, EqBand, PlaybackMode,
    ReverbZone,
};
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

/// A tracked source that jumps farther than this (metres) is treated as a new
/// emitter, not as the old one drifting, so its cached ray is discarded.
const OCCLUSION_TELEPORT_DISTANCE: f32 = 10.0;

/// Whether every component of `value` is finite.
fn finite_position(value: Vec3) -> bool {
    value.x.is_finite() && value.y.is_finite() && value.z.is_finite()
}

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
    ///
    /// Non-finite positions are ignored (the mixer treats them as a 2D bed),
    /// and a one-shot always starts a fresh ray slot: its cached factor belongs
    /// to the previous emission, not to the new voice at the new position.
    fn track(&mut self, sound: Sound, position: Vec3, ttl: Option<u32>) {
        if !finite_position(position) {
            return;
        }
        let source = self.sources.entry(sound).or_insert(OcclusionSource {
            position,
            factor: 0.0,
            last_ray_frame: None,
            ttl,
        });
        let moved = (position - source.position).length();
        source.position = position;
        source.ttl = ttl;
        if ttl.is_some() || moved > OCCLUSION_TELEPORT_DISTANCE {
            source.last_ray_frame = None;
        }
    }

    fn untrack(&mut self, sound: Sound) {
        self.sources.remove(&sound);
    }

    fn clear(&mut self) {
        self.sources.clear();
    }

    /// The last factor, but only if it was measured at the tracked position.
    /// A source whose ray slot was invalidated reports `None` until the next
    /// [`Self::advance`] re-raycasts it.
    fn factor(&self, sound: Sound) -> Option<f32> {
        self.sources
            .get(&sound)
            .filter(|source| source.last_ray_frame.is_some())
            .map(|source| source.factor)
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

        // A non-finite listener cannot produce a meaningful ray; keep aging
        // one-shots but skip the raycasts until a real position arrives.
        if !finite_position(listener) {
            return Vec::new();
        }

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

/// Stealing priority of the radio bed. It is a persistent music voice, so
/// ordinary SFX must not evict it while [`Audio::radio_active`] still reports
/// it as playing. The same value is preset for admission, so a bed that was
/// stopped (cap `0`, stealing) wins the steal when it restarts.
const RADIO_PRIORITY: f32 = 10.0;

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

// ---------------------------------------------------------------------------
// Master bus
// ---------------------------------------------------------------------------

/// Limiter threshold used by the prologue's master chain (about -1.9 dBFS).
pub const DEFAULT_LIMITER_THRESHOLD: f32 = 0.8;

/// EQ gain offsets (dB) added while the listener is inside the bank, on top
/// of the outdoor profile: more low-mid, less highs. Indexed by
/// [`EqBand::index`].
const INTERIOR_EQ_DELTA_DB: [f32; 3] = [2.0, 3.0, -3.5];

/// Outdoor EQ profile: a gentle low-shelf rumble cut, a touch less mud and a
/// slightly open top end. `(frequency_hz, gain_db, q)` per band.
const OUTDOOR_EQ: [(f32, f32, f32); 3] = [
    (120.0, -2.5, std::f32::consts::FRAC_1_SQRT_2),
    (450.0, -1.0, 1.0),
    (6_000.0, 0.5, std::f32::consts::FRAC_1_SQRT_2),
];

/// Compressor tuned to keep explosions and gunfire from slamming the output.
const GAME_COMPRESSOR: CompressorSettings = CompressorSettings {
    enabled: true,
    threshold_db: -14.0,
    ratio: 3.0,
    attack_seconds: 0.006,
    release_seconds: 0.15,
    knee_db: 6.0,
    makeup_db: 0.0,
};

/// One EQ band as configured through [`Audio`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct EqBandSettings {
    pub frequency_hz: f32,
    pub gain_db: f32,
    pub q: f32,
    pub enabled: bool,
}

impl EqBandSettings {
    /// Builds a band setting; `enabled` controls whether it processes audio.
    pub const fn new(frequency_hz: f32, gain_db: f32, q: f32, enabled: bool) -> Self {
        Self {
            frequency_hz,
            gain_db,
            q,
            enabled,
        }
    }
}

/// The three-band master EQ, mirroring what the mixer holds.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MasterEq {
    bands: [EqBandSettings; 3],
}

impl Default for MasterEq {
    fn default() -> Self {
        Self {
            bands: [
                EqBandSettings::new(200.0, 0.0, std::f32::consts::FRAC_1_SQRT_2, false),
                EqBandSettings::new(1_000.0, 0.0, std::f32::consts::FRAC_1_SQRT_2, false),
                EqBandSettings::new(4_000.0, 0.0, std::f32::consts::FRAC_1_SQRT_2, false),
            ],
        }
    }
}

impl MasterEq {
    /// Settings of one band.
    pub fn band(&self, band: EqBand) -> EqBandSettings {
        self.bands[band.index()]
    }

    /// Mutable access to one band.
    pub fn band_mut(&mut self, band: EqBand) -> &mut EqBandSettings {
        &mut self.bands[band.index()]
    }

    /// Replaces one band.
    pub fn set_band(&mut self, band: EqBand, settings: EqBandSettings) {
        self.bands[band.index()] = settings;
    }

    /// Whether every band is bypassed.
    pub fn is_bypassed(&self) -> bool {
        self.bands.iter().all(|band| !band.enabled)
    }
}

/// Limiter state exposed to the menu.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LimiterSettings {
    /// Whether the limiter shapes peaks at all.
    pub enabled: bool,
    /// Soft-knee threshold in linear amplitude, clamped to `0.05..=0.99`.
    pub threshold: f32,
}

impl Default for LimiterSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            threshold: DEFAULT_LIMITER_THRESHOLD,
        }
    }
}

impl LimiterSettings {
    fn sanitized(self) -> Self {
        Self {
            enabled: self.enabled,
            threshold: if self.threshold.is_finite() {
                self.threshold.clamp(0.05, 0.99)
            } else {
                DEFAULT_LIMITER_THRESHOLD
            },
        }
    }
}

/// The complete master-bus state the app and menu can read and write.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MasterChainSettings {
    /// Three-band EQ (the outdoor profile; the interior offsets are blended in
    /// from the bank reverb zone).
    pub eq: MasterEq,
    /// Compressor settings; disabled by default.
    pub compressor: CompressorSettings,
    /// Limiter settings; disabled by default.
    pub limiter: LimiterSettings,
}

impl Default for MasterChainSettings {
    /// Fully bypassed, matching the audio crate's default bus: bit-identical
    /// to the pre-master-bus mix.
    fn default() -> Self {
        Self {
            eq: MasterEq::default(),
            compressor: CompressorSettings::default(),
            limiter: LimiterSettings::default(),
        }
    }
}

impl MasterChainSettings {
    /// The prologue's tuned chain: outdoor EQ with an interior cross-fade, a
    /// compressor for explosions/gunfire and an always-on limiter.
    pub fn game_default() -> Self {
        let mut eq = MasterEq::default();
        for band in EqBand::ALL {
            let (frequency_hz, gain_db, q) = OUTDOOR_EQ[band.index()];
            eq.set_band(band, EqBandSettings::new(frequency_hz, gain_db, q, true));
        }
        Self {
            eq,
            compressor: GAME_COMPRESSOR,
            limiter: LimiterSettings {
                enabled: true,
                threshold: DEFAULT_LIMITER_THRESHOLD,
            },
        }
    }

    /// Whether every section is bypassed.
    pub fn is_bypassed(&self) -> bool {
        self.eq.is_bypassed() && !self.compressor.enabled && !self.limiter.enabled
    }
}

/// Clamps a band to the same ranges the audio crate applies.
fn sanitize_eq_band(band: EqBand, settings: EqBandSettings, sample_rate: f32) -> EqBandSettings {
    let max_frequency = (sample_rate * 0.45).max(10.0);
    let default_frequency = match band {
        EqBand::LowShelf => 200.0,
        EqBand::Peak => 1_000.0,
        EqBand::HighShelf => 4_000.0,
    };
    EqBandSettings {
        frequency_hz: if settings.frequency_hz.is_finite() {
            settings.frequency_hz.clamp(10.0, max_frequency)
        } else {
            default_frequency
        },
        gain_db: if settings.gain_db.is_finite() {
            settings.gain_db.clamp(-24.0, 24.0)
        } else {
            0.0
        },
        q: if settings.q.is_finite() {
            settings.q.clamp(0.1, 20.0)
        } else {
            std::f32::consts::FRAC_1_SQRT_2
        },
        enabled: settings.enabled,
    }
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
    /// Live master-bus settings, mirrored so the menu can read them back.
    master: MasterChainSettings,
    /// Bank interior EQ cross-fade weight: `0` outdoors, `1` fully inside.
    interior_blend: f32,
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
            master: MasterChainSettings::default(),
            interior_blend: 0.0,
            radio_id,
            radio_active: false,
            played: Vec::new(),
            loaded,
        }
        // The listener is not known during construction (the default origin is
        // not the player's starting spot), so the interior cross-fade starts
        // outdoors and is derived by the first `set_listener` call.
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

    /// Updates the listener used by every positional voice. Also re-derives
    /// the bank interior EQ cross-fade from the same reverb zone.
    pub fn set_listener(&mut self, position: Vec3, forward: Vec3) {
        // Mirror the mixer's own rule: a non-finite position keeps the last
        // good listener instead of poisoning occlusion or the interior blend.
        let position = if finite_position(position) {
            position
        } else {
            self.listener_position
        };
        self.listener_position = position;
        self.system.set_listener_position(position);
        self.system.set_listener_orientation(forward, Vec3::UP);
        self.update_interior_profile();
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

    // -- Master bus --------------------------------------------------------

    /// Applies the prologue's tuned master chain (see
    /// [`MasterChainSettings::game_default`]): outdoor EQ with an interior
    /// cross-fade, a compressor for explosions/gunfire and an always-on
    /// limiter.
    pub fn apply_default_master_chain(&mut self) {
        self.master = MasterChainSettings::game_default();
        self.apply_master_chain();
    }

    /// Disables every master-bus section, restoring the pre-bus mix exactly.
    pub fn bypass_master_chain(&mut self) {
        self.master = MasterChainSettings::default();
        self.apply_master_chain();
    }

    /// Live master-bus settings (the outdoor EQ, before the interior blend).
    pub fn master_chain_settings(&self) -> MasterChainSettings {
        self.master
    }

    /// Replaces the whole master-bus configuration.
    pub fn set_master_chain_settings(&mut self, settings: MasterChainSettings) {
        let sample_rate = self.system.config().sample_rate as f32;
        let mut eq = MasterEq::default();
        for band in EqBand::ALL {
            eq.set_band(
                band,
                sanitize_eq_band(band, settings.eq.band(band), sample_rate),
            );
        }
        self.master = MasterChainSettings {
            eq,
            compressor: settings.compressor.sanitized(),
            limiter: settings.limiter.sanitized(),
        };
        self.apply_master_chain();
    }

    /// Whether any master-bus section is enabled.
    pub fn master_chain_active(&self) -> bool {
        !self.master.is_bypassed()
    }

    /// Configures one EQ band; `settings.enabled` also toggles it.
    pub fn set_eq_band(&mut self, band: EqBand, settings: EqBandSettings) {
        let sample_rate = self.system.config().sample_rate as f32;
        self.master
            .eq
            .set_band(band, sanitize_eq_band(band, settings, sample_rate));
        self.apply_eq();
    }

    /// The configured (outdoor) settings of one EQ band.
    pub fn eq_band(&self, band: EqBand) -> EqBandSettings {
        self.master.eq.band(band)
    }

    /// The EQ band as currently applied, including the interior cross-fade.
    pub fn live_eq_band(&self, band: EqBand) -> EqBandSettings {
        let mut settings = self.master.eq.band(band);
        settings.gain_db = self.blended_eq_gain(band);
        settings
    }

    pub fn set_eq_enabled(&mut self, band: EqBand, enabled: bool) {
        self.master.eq.band_mut(band).enabled = enabled;
        self.apply_eq();
    }

    /// Changes one band's gain without touching its frequency, Q or bypass.
    pub fn set_eq_gain(&mut self, band: EqBand, gain_db: f32) {
        let mut settings = self.master.eq.band(band);
        settings.gain_db = gain_db;
        self.set_eq_band(band, settings);
    }

    /// Replaces the compressor settings; hostile values are sanitised.
    pub fn set_compressor(&mut self, settings: CompressorSettings) {
        self.master.compressor = settings.sanitized();
        self.apply_compressor();
    }

    /// Current compressor settings.
    pub fn compressor(&self) -> CompressorSettings {
        self.master.compressor
    }

    /// Current compressor gain reduction in dB (`0` means none).
    pub fn compressor_gain_reduction_db(&self) -> f32 {
        self.system.compressor_gain_reduction_db()
    }

    /// Enables or disables the limiter and sets its threshold.
    pub fn set_limiter(&mut self, enabled: bool, threshold: f32) {
        self.master.limiter = LimiterSettings { enabled, threshold }.sanitized();
        self.apply_limiter();
    }

    /// Toggles the limiter, keeping its threshold.
    pub fn set_limiter_enabled(&mut self, enabled: bool) {
        self.set_limiter(enabled, self.master.limiter.threshold);
    }

    /// Sets the limiter threshold, keeping its enabled state.
    pub fn set_limiter_threshold(&mut self, threshold: f32) {
        self.set_limiter(self.master.limiter.enabled, threshold);
    }

    /// Current limiter settings.
    pub fn limiter(&self) -> LimiterSettings {
        self.master.limiter
    }

    /// Interior EQ cross-fade weight: `0` outdoors, `1` fully inside the bank.
    pub fn interior_blend(&self) -> f32 {
        self.interior_blend
    }

    fn blended_eq_gain(&self, band: EqBand) -> f32 {
        let base = self.master.eq.band(band).gain_db;
        (base + INTERIOR_EQ_DELTA_DB[band.index()] * self.interior_blend).clamp(-24.0, 24.0)
    }

    fn apply_eq(&self) {
        for band in EqBand::ALL {
            let settings = self.master.eq.band(band);
            self.system.set_eq_section(
                band,
                settings.frequency_hz,
                self.blended_eq_gain(band),
                settings.q,
            );
            self.system.set_eq_enabled(band, settings.enabled);
        }
    }

    fn apply_compressor(&self) {
        self.system.set_compressor(self.master.compressor);
    }

    fn apply_limiter(&self) {
        self.system.set_limiter_enabled(self.master.limiter.enabled);
        self.system
            .set_limiter_threshold(self.master.limiter.threshold);
    }

    fn apply_master_chain(&self) {
        self.apply_eq();
        self.apply_compressor();
        self.apply_limiter();
    }

    /// Re-derives the interior cross-fade from the bank reverb zone. The same
    /// zone that drives the reverb send drives the EQ profile, so the two can
    /// never disagree about where the interior is.
    fn update_interior_profile(&mut self) {
        let target = if self.bank_zone.is_some() {
            bank_interior_zone().weight_at(self.listener_position)
        } else {
            0.0
        };
        if target.is_finite() && (target - self.interior_blend).abs() > 1.0e-4 {
            self.interior_blend = target.clamp(0.0, 1.0);
            self.apply_eq();
        }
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

    /// Whether loop `s` still runs, reconciling the cached flag with the
    /// mixer's live voice table.
    ///
    /// A voice can disappear without this wrapper being told (voice stealing,
    /// [`AudioSystem::set_voice_cap`]`(0)`), so a cached `true` is only a
    /// hint. A stale entry is cleared and its occlusion source forgotten, so
    /// the next [`Self::play_loop`] restarts the loop instead of refusing and
    /// [`Self::set_loop_position`] stops driving a dead voice. A paused voice
    /// still owns its slot and counts as running.
    fn loop_running(&mut self, s: Sound) -> bool {
        let running = self
            .ids
            .get(&s)
            .is_some_and(|&id| self.system.is_sound_active(id));
        let cached = self.looping.get(&s).copied().unwrap_or(false);
        if cached != running {
            self.looping.insert(s, running);
            if !running {
                self.occlusion.untrack(s);
            }
        }
        running
    }

    pub fn play_loop_at(&mut self, s: Sound, position: Option<Vec3>) -> bool {
        if !self.enabled || self.loop_running(s) {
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
    ///
    /// The cached loop flag is reconciled with the live voice table first: a
    /// loop whose voice was stolen or stopped by the mixer is no longer
    /// tracked, and this call is ignored until [`Self::play_loop`] restarts it
    /// (a paused loop is still active and is moved in place).
    pub fn set_loop_position(&mut self, s: Sound, position: Vec3) {
        if !self.loop_running(s) {
            return;
        }
        if let Some(&id) = self.ids.get(&s) {
            self.system.set_sound_position(id, Some(position));
            self.occlusion.track(s, position, None);
        }
    }

    pub fn stop_loop(&mut self, s: Sound) {
        if !self.loop_running(s) {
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

    /// Removes a reverb zone by id; returns whether it existed. Removing the
    /// bank zone also clears its interior EQ profile.
    pub fn remove_reverb_zone(&mut self, id: u32) -> bool {
        let removed = self.system.remove_reverb_zone(id);
        if removed && self.bank_zone == Some(id) {
            self.bank_zone = None;
            self.update_interior_profile();
        }
        removed
    }

    /// Registers or removes the bank interior reverb zone.
    ///
    /// The prologue loads the bank interior with the level, so [`Audio::new`]
    /// registers it up front; this stays idempotent for level reloads. The
    /// interior EQ profile follows the same zone, so registering it also
    /// re-derives the master EQ cross-fade.
    /// Returns whether the registered state changed.
    pub fn set_bank_interior_loaded(&mut self, loaded: bool) -> bool {
        let changed = if loaded {
            if self.bank_zone.is_some() {
                false
            } else {
                self.bank_zone = Some(self.system.add_reverb_zone(bank_interior_zone()));
                true
            }
        } else {
            match self.bank_zone.take() {
                Some(id) => self.system.remove_reverb_zone(id),
                None => false,
            }
        };
        if changed {
            self.update_interior_profile();
        }
        changed
    }

    /// Whether the bank interior reverb zone is currently registered.
    pub fn bank_interior_loaded(&self) -> bool {
        self.bank_zone.is_some()
    }

    // -- Radio -------------------------------------------------------------

    /// Starts the looping radio bed on the `Music` bus. Repeated calls while
    /// it plays are no-ops.
    ///
    /// The cached flag is only a hint: the mixer can stop the bed without
    /// telling this wrapper (for example [`AudioSystem::set_voice_cap`]`(0)`
    /// stops every voice), so the live voice table decides whether the bed is
    /// actually running and needs a restart. A paused bed is resumed rather
    /// than started again, so there is never more than one radio voice.
    pub fn start_radio(&mut self) -> bool {
        if !self.enabled {
            return false;
        }
        if self.system.is_sound_active(self.radio_id) {
            // Playing or paused: a paused voice still owns its slot, so
            // starting another would stack two looping beds that a later
            // resume would both play. `resume_sound` is a no-op when playing.
            self.system.resume_sound(self.radio_id);
            self.radio_active = true;
            return false;
        }
        self.radio_active = false;
        // Preset the priority *before* admission: `set_sound_priority` only
        // raises a live voice, so a restart under a full cap was scored with
        // priority 0 and could be refused by any priority incumbent.
        self.system
            .set_sound_admission_priority(self.radio_id, RADIO_PRIORITY);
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

    /// Stops the radio loop; returns whether a voice was actually playing.
    ///
    /// The cached flag is cleared even when the mixer already stopped the bed,
    /// so a later sync cannot resurrect it from a stale `true`.
    pub fn stop_radio(&mut self) -> bool {
        let was_playing = self.system.is_sound_playing(self.radio_id);
        if !self.radio_active && !was_playing {
            return false;
        }
        self.radio_active = false;
        self.system.stop_sound(self.radio_id);
        was_playing
    }

    /// Whether the radio bed is actually sounding right now.
    ///
    /// Reconciles the cached flag with the mixer's voice table, so a bed that
    /// was stopped behind this wrapper's back reports `false` immediately.
    pub fn radio_playing(&self) -> bool {
        self.radio_active && self.system.is_sound_playing(self.radio_id)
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
        self.stop.store(true, std::sync::atomic::Ordering::Relaxed);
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

    /// A long, audible looping asset for the loop-cache pins.
    fn looping_tone() -> ow_audio::Sound {
        ow_audio::Sound::new("loop", ow_audio::SoundFormat::PCM16, 48_000, 1)
            .with_samples(vec![0.5; 4_800])
            .with_playback_mode(PlaybackMode::Loop)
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

    #[test]
    fn a_paused_radio_bed_is_resumed_instead_of_stacked() {
        // L-09: `is_sound_playing` excludes paused voices, so a paused bed
        // used to look absent and `start_radio` spawned a second voice.
        let mut audio = silent_audio(true);
        assert!(audio.start_radio());
        let voices = audio.system.voice_ids_for_sound(audio.radio_id);
        assert_eq!(voices.len(), 1);

        audio.system.pause_sound(audio.radio_id);
        assert!(!audio.radio_playing(), "a paused bed is not sounding");

        assert!(!audio.start_radio(), "resuming is not a new start");
        assert_eq!(
            audio.system.voice_ids_for_sound(audio.radio_id),
            voices,
            "the paused bed must be resumed, not duplicated"
        );
        assert_eq!(audio.system.playing_voice_count(), 1);
        assert!(audio.radio_playing(), "the resumed bed sounds again");
    }

    #[test]
    fn bypass_default_is_bit_identical_to_the_old_mix() {
        // A fresh Audio has the master chain fully bypassed, so it must render
        // exactly what a bare AudioSystem rendered before the bus existed.
        let mut audio = silent_audio(true);
        assert!(!audio.master_chain_active());
        audio.set_bank_interior_loaded(false);
        assert!(audio.start_radio());

        let reference = AudioSystem::new(AudioConfig {
            sample_rate: 48_000,
            channels: 2,
            buffer_size: 1024,
            max_voices: 64,
            ..AudioConfig::default()
        });
        let radio = reference.register_sound(radio_loop(48_000));
        assert!(reference.play_looping_sound_on(radio, None, ChannelGroup::Music));

        let mut old_mix = vec![0.0; 2048 * 2];
        let mut new_mix = vec![0.0; 2048 * 2];
        reference.mix_interleaved(&mut old_mix);
        audio.system.mix_interleaved(&mut new_mix);
        for (index, (old, new)) in old_mix.iter().zip(&new_mix).enumerate() {
            assert_eq!(old.to_bits(), new.to_bits(), "sample {index} drifted");
        }
        assert!(old_mix.iter().any(|sample| *sample != 0.0));
    }

    #[test]
    fn default_master_chain_matches_the_game_profile() {
        let mut audio = silent_audio(false);
        assert!(!audio.master_chain_active(), "the bus starts bypassed");

        audio.apply_default_master_chain();
        assert!(audio.master_chain_active());
        assert!(audio.limiter().enabled, "the limiter is always on");
        assert_eq!(audio.limiter().threshold, DEFAULT_LIMITER_THRESHOLD);
        assert!(audio.compressor().enabled);
        for band in EqBand::ALL {
            assert!(audio.eq_band(band).enabled, "band {band:?} must be on");
        }
        // Outdoors: rumble cut, slightly open top end.
        assert!(audio.eq_band(EqBand::LowShelf).gain_db < 0.0);
        assert!(audio.eq_band(EqBand::HighShelf).gain_db > 0.0);

        audio.bypass_master_chain();
        assert!(!audio.master_chain_active());
        assert!(!audio.limiter().enabled);
    }

    #[test]
    fn default_compressor_tames_a_loud_mix() {
        let mut audio = silent_audio(true);
        audio.apply_default_master_chain();
        let loud = ow_audio::Sound::new("loud", ow_audio::SoundFormat::PCM16, 48_000, 1)
            .with_samples(vec![1.5; 4_096]);
        let id = audio.system.register_sound(loud);
        assert!(audio.system.play_sound(id, None));
        let mut out = vec![0.0; 512 * 2];
        audio.system.mix_interleaved(&mut out);
        assert!(
            audio.compressor_gain_reduction_db() > 3.0,
            "the compressor must react to a loud mix, meter {}",
            audio.compressor_gain_reduction_db()
        );
    }

    #[test]
    fn interior_profile_switches_with_the_bank_zone() {
        let mut audio = silent_audio(false);
        audio.apply_default_master_chain();

        audio.set_listener(Vec3::new(0.0, 1.0, -30.0), Vec3::FORWARD);
        assert_eq!(audio.interior_blend(), 0.0, "the street is outdoors");
        let outdoor_low = audio.live_eq_band(EqBand::LowShelf).gain_db;
        let outdoor_high = audio.live_eq_band(EqBand::HighShelf).gain_db;

        audio.set_listener(Vec3::new(0.0, CEILING_Y * 0.5, 20.0), Vec3::FORWARD);
        assert!((audio.interior_blend() - 1.0).abs() < 1.0e-6);
        let interior_low = audio.live_eq_band(EqBand::LowShelf).gain_db;
        let interior_high = audio.live_eq_band(EqBand::HighShelf).gain_db;
        assert!(interior_low > outdoor_low, "the interior adds low-mid");
        assert!(interior_high < outdoor_high, "the interior cuts highs");

        // The entrance is inside the zone's cross-fade band.
        audio.set_listener(Vec3::new(0.0, CEILING_Y * 0.5, 1.0), Vec3::FORWARD);
        let fading = audio.interior_blend();
        assert!(fading > 0.0 && fading < 1.0, "fade blend {fading}");

        // Unloading the zone drops the profile even while standing inside:
        // the reverb zone is the single source of truth.
        audio.set_bank_interior_loaded(false);
        assert_eq!(audio.interior_blend(), 0.0);
        assert!((audio.live_eq_band(EqBand::HighShelf).gain_db - outdoor_high).abs() < 1.0e-6);
    }

    #[test]
    fn limiter_bounds_a_loud_impulse_mix() {
        fn peak_with_limiter(enabled: bool) -> f32 {
            let mut audio = silent_audio(true);
            audio.set_limiter(enabled, 0.7);
            let loud = ow_audio::Sound::new("loud", ow_audio::SoundFormat::PCM16, 48_000, 1)
                .with_samples(vec![1.5; 256]);
            let id = audio.system.register_sound(loud);
            assert!(audio.system.play_sound(id, None));
            let mut out = vec![0.0; 1024 * 2];
            audio.system.mix_interleaved(&mut out);
            out.iter().fold(0.0f32, |peak, sample| {
                assert!(sample.is_finite());
                assert!(sample.abs() <= 1.0);
                peak.max(sample.abs())
            })
        }

        let limited = peak_with_limiter(true);
        let clipped = peak_with_limiter(false);
        assert!(limited > 0.7, "the limiter must pass audio, peak {limited}");
        assert!(
            limited < clipped,
            "the soft knee must stay below the hard clamp: limited {limited}, clipped {clipped}"
        );
        assert!(limited < 1.0);
        assert_eq!(clipped, 1.0, "without the limiter the hard clamp wins");
    }

    #[test]
    fn eq_settings_round_trip() {
        let mut audio = silent_audio(false);
        let wanted = EqBandSettings::new(1_200.0, 4.5, 1.6, true);
        audio.set_eq_band(EqBand::Peak, wanted);
        assert_eq!(audio.eq_band(EqBand::Peak), wanted);
        assert_eq!(
            audio.master_chain_settings().eq.band(EqBand::Peak),
            wanted,
            "the mirror must survive a whole-settings read"
        );

        audio.set_eq_enabled(EqBand::Peak, false);
        assert!(!audio.eq_band(EqBand::Peak).enabled);
        audio.set_eq_gain(EqBand::Peak, -6.0);
        assert_eq!(audio.eq_band(EqBand::Peak).gain_db, -6.0);

        // Hostile values are clamped exactly like the bus clamps them.
        audio.set_eq_band(EqBand::Peak, EqBandSettings::new(1.0e9, 100.0, 0.0, true));
        let clamped = audio.eq_band(EqBand::Peak);
        assert!(clamped.frequency_hz <= 48_000.0 * 0.45 + 1.0e-3);
        assert_eq!(clamped.gain_db, 24.0);
        assert_eq!(clamped.q, 0.1);
    }

    #[test]
    fn one_shot_reemission_does_not_reuse_the_previous_occlusion() {
        let mut cache = OcclusionCache::default();
        cache.track(Sound::Explosion, Vec3::new(10.0, 0.0, 0.0), Some(60));
        cache.advance(Vec3::ZERO, |_, _| Some(0.0));
        assert_eq!(cache.factor(Sound::Explosion), Some(OCCLUSION_MAX));

        // The same Sound fired from a new spot is a new emitter: the old
        // factor must not be applied to the new voice.
        let second = Vec3::new(-12.0, 0.0, 0.0);
        cache.track(Sound::Explosion, second, Some(60));
        assert_eq!(
            cache.factor(Sound::Explosion),
            None,
            "the cached factor belongs to the previous emission"
        );

        let mut ray_target = None;
        cache.advance(Vec3::ZERO, |_, to| {
            ray_target = Some(to);
            None
        });
        assert_eq!(ray_target, Some(second), "the next ray uses the new spot");
        assert_eq!(cache.factor(Sound::Explosion), Some(0.0));
    }

    #[test]
    fn occlusion_track_ignores_non_finite_positions() {
        let mut cache = OcclusionCache::default();
        cache.track(Sound::Siren, Vec3::new(f32::NAN, 0.0, 0.0), None);
        assert!(cache.sources.is_empty(), "a NaN emitter is not tracked");

        let good = Vec3::new(4.0, 0.0, 0.0);
        cache.track(Sound::Siren, good, None);
        cache.track(Sound::Siren, Vec3::new(f32::INFINITY, 0.0, 0.0), None);
        assert_eq!(cache.sources[&Sound::Siren].position, good);
    }

    #[test]
    fn loop_teleport_invalidates_the_cached_ray() {
        let mut cache = OcclusionCache::default();
        cache.track(Sound::Siren, Vec3::new(10.0, 0.0, 0.0), None);
        cache.advance(Vec3::ZERO, |_, _| None);
        assert_eq!(cache.factor(Sound::Siren), Some(0.0));

        // Ordinary drift keeps the refresh slot.
        cache.track(Sound::Siren, Vec3::new(11.0, 0.0, 0.0), None);
        assert_eq!(cache.factor(Sound::Siren), Some(0.0));

        // A teleport is a different source, not the old one moving.
        cache.track(Sound::Siren, Vec3::new(500.0, 0.0, 0.0), None);
        assert_eq!(cache.factor(Sound::Siren), None);
    }

    #[test]
    fn a_stolen_loop_restarts_and_still_follows_position() {
        // The loop cache is a hint: a Siren evicted by voice stealing used to
        // stay cached as running, so `play_loop` refused forever and
        // `set_loop_position` kept driving a dead voice.
        let mut audio = silent_audio(true);
        audio.system.set_listener_orientation(Vec3::FORWARD, Vec3::UP);
        audio.system.set_voice_cap(1);

        let siren = audio.system.register_sound(looping_tone());
        audio.ids.insert(Sound::Siren, siren);
        assert!(audio.play_loop(Sound::Siren));

        // An equally audible second voice steals the only slot.
        let stolen_by = audio.system.register_sound(looping_tone());
        assert!(audio.system.play_sound(stolen_by, None));
        assert!(!audio.system.is_sound_active(siren), "the loop was evicted");

        // A position update while the loop is dead must not keep tracking it.
        audio.set_loop_position(Sound::Siren, Vec3::new(500.0, 0.0, 0.0));
        assert!(
            !audio.occlusion.sources.contains_key(&Sound::Siren),
            "a dead loop must not keep an occlusion source"
        );

        // The live voice table wins over the stale cache: the loop restarts.
        assert!(audio.play_loop(Sound::Siren), "a stolen loop must restart");
        assert!(audio.system.is_sound_active(siren));

        // The restarted loop follows position updates: facing +Z puts right
        // at -X, so +X pans hard left.
        audio.set_loop_position(Sound::Siren, Vec3::new(10.0, 0.0, 0.0));
        let mut out = vec![0.0; 480 * 2];
        audio.system.mix_interleaved(&mut out);
        let rms = |channel: usize| {
            let samples: Vec<f32> = out.iter().skip(channel).step_by(2).copied().collect();
            (samples.iter().map(|s| s * s).sum::<f32>() / samples.len() as f32).sqrt()
        };
        assert!(rms(0) > rms(1) * 4.0, "left {} right {}", rms(0), rms(1));

        // A paused loop still owns its slot, so play_loop must not stack.
        audio.system.pause_sound(siren);
        assert!(!audio.play_loop(Sound::Siren));
        assert_eq!(audio.system.voice_ids_for_sound(siren).len(), 1);
    }

    #[test]
    fn non_finite_listener_is_ignored() {
        let mut audio = silent_audio(false);
        let inside = Vec3::new(0.0, CEILING_Y * 0.5, 20.0);
        audio.set_listener(inside, Vec3::FORWARD);
        assert_eq!(audio.listener_position, inside);
        assert!((audio.interior_blend() - 1.0).abs() < 1.0e-6);

        audio.set_listener(Vec3::new(f32::NAN, 0.0, 0.0), Vec3::FORWARD);
        assert_eq!(audio.listener_position, inside);
        assert_eq!(audio.system.get_listener().position, inside);
        assert!(
            (audio.interior_blend() - 1.0).abs() < 1.0e-6,
            "a garbage position must not move the listener out of the bank"
        );

        audio.set_listener(Vec3::new(0.0, f32::INFINITY, 0.0), Vec3::FORWARD);
        assert_eq!(audio.listener_position, inside);
        assert_eq!(audio.system.get_listener().position, inside);
    }

    #[test]
    fn new_audio_starts_outdoors_until_a_listener_is_set() {
        // The default listener origin sits on the bank AABB's faces, but it is
        // not the player's starting spot, so it must not seed the EQ.
        assert!((bank_interior_zone().weight_at(Vec3::ZERO) - 0.5).abs() < 1.0e-6);
        let mut audio = silent_audio(false);
        assert_eq!(audio.interior_blend(), 0.0);

        audio.set_listener(Vec3::new(0.0, CEILING_Y * 0.5, 20.0), Vec3::FORWARD);
        assert!((audio.interior_blend() - 1.0).abs() < 1.0e-6);
    }

    #[test]
    fn radio_bed_survives_voice_stealing() {
        let mut audio = silent_audio(true);
        audio.system.set_voice_cap(1);
        assert!(audio.start_radio());

        let loud = ow_audio::Sound::new("loud", ow_audio::SoundFormat::PCM16, 48_000, 1)
            .with_samples(vec![1.0; 64]);
        let id = audio.system.register_sound(loud);
        assert!(
            !audio.system.play_sound_on(id, None, ChannelGroup::SFX),
            "ordinary SFX must not evict the music bed"
        );
        assert_eq!(audio.system.voice_count(), 1);
        assert!(audio.radio_playing());
    }

    #[test]
    fn radio_wins_admission_against_a_priority_incumbent() {
        // AV2-7 edge 3: RADIO_PRIORITY used to protect the bed only after it
        // was admitted, so a restart under a full cap was scored with
        // priority 0 and could be refused by a priority incumbent.
        let mut audio = silent_audio(true);
        audio.system.set_voice_cap(1);

        let sfx = audio.system.register_sound(
            ow_audio::Sound::new("sfx", ow_audio::SoundFormat::PCM16, 48_000, 1)
                .with_samples(vec![1.0; 64]),
        );
        assert!(audio.system.play_sound_on(sfx, None, ChannelGroup::SFX));
        // Priority 4 leaves the SFX at 5.0 audibility: above the radio's
        // un-preset 0.5 (volume 0.5), below its 5.5 with RADIO_PRIORITY 10.
        audio.system.set_sound_priority(sfx, 4.0);

        assert!(
            audio.start_radio(),
            "the music bed must win the steal, not be refused"
        );
        assert!(audio.radio_playing());
        assert!(
            !audio.system.is_sound_active(sfx),
            "the lower-priority SFX is the victim"
        );
    }

    /// Emulates the app's per-frame `sync_radio`: the stage decides whether
    /// the bed should run.
    fn sync_radio(audio: &mut Audio, want: bool) {
        if want {
            audio.start_radio();
        } else {
            audio.stop_radio();
        }
    }

    #[test]
    fn zero_voice_cap_stops_the_radio_and_drops_the_flag() {
        let mut audio = silent_audio(true);
        assert!(audio.start_radio());
        assert!(audio.radio_playing());

        audio.system.set_voice_cap(0);
        assert!(
            !audio.radio_playing(),
            "the flag must follow the live voice table, not a stale cache"
        );
        sync_radio(&mut audio, true);
        assert!(!audio.radio_playing(), "cap 0 refuses the restart");
        assert_eq!(
            audio.system.voice_count(),
            1,
            "the stopped voice is only reclaimed by a mix"
        );
        let mut out = vec![0.0; 480 * 2];
        audio.system.mix_interleaved(&mut out);
        assert_eq!(audio.system.voice_count(), 0);
    }

    #[test]
    fn radio_restarts_on_the_next_sync_only_while_the_stage_wants_it() {
        let mut audio = silent_audio(true);
        assert!(audio.start_radio());
        audio.system.set_voice_cap(0);
        assert!(!audio.radio_playing());

        // Reclaim the stopped voice so the voice count below is unambiguous.
        let mut out = vec![0.0; 480 * 2];
        audio.system.mix_interleaved(&mut out);
        audio.system.set_voice_cap(64);

        // The stage still wants the bed: the next sync restarts it.
        sync_radio(&mut audio, true);
        assert!(audio.radio_playing());
        assert_eq!(audio.system.voice_count(), 1);
        // Already running: another sync is a no-op, not a second voice.
        sync_radio(&mut audio, true);
        assert_eq!(audio.system.voice_count(), 1);
        assert!(audio.radio_playing());
    }

    #[test]
    fn radio_is_not_resurrected_on_the_end_screens() {
        // Failed and Passed both make `radio_stage` false, so the sync only
        // ever stops; a forced stop must stay stopped.
        let mut audio = silent_audio(true);
        assert!(audio.start_radio());
        audio.system.set_voice_cap(0);
        assert!(!audio.radio_playing());
        audio.system.set_voice_cap(64);

        for _ in 0..10 {
            sync_radio(&mut audio, false);
            assert!(!audio.radio_playing());
        }
        assert!(!audio.system.is_sound_playing(audio.radio_id));
        assert_eq!(audio.system.voice_count(), 0);
    }
}
