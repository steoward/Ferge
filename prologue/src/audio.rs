//! Streaming software audio mixer with a `winmm` `waveOut` output.
//!
//! `ow-audio` owns the mixer (voice management, resampling, 3D panning and
//! attenuation, WAV decoding); this module only owns the game-facing sound
//! catalogue and the Windows output stream that pulls mixed buffers. On a
//! machine without a sound device everything degrades to silence and the game
//! keeps running.
//!
//! On top of the mixer sits a music/ambience director: dynamic music states
//! (explore, combat, chase, pass, fail) cross-fade through [`StreamingSource`],
//! ambient beds follow the same fade, short stingers accent events, and a
//! dialogue player owns its voice plus the subtitle events it emits.
//!
//! # Hostile input policy
//!
//! The director never panics on garbage input; every entry point follows the
//! same rules:
//!
//! - Unknown state or ambience names are ignored and the current state stays.
//! - Non-finite or out-of-range volumes are silent (`0`), matching the mixer's
//!   own `sanitize_unit`; a non-finite cross-fade time falls back to
//!   [`DEFAULT_CROSSFADE_SECONDS`].
//! - A track that fails to decode is rejected by `load_*`; a state whose track
//!   is missing still switches and simply fades to silence.
//! - Zero-length stingers and dialogue voices are refused, never admitted; the
//!   subtitle still runs for the line's declared (or fallback) length.
//! - Dialogue is preemptive: a new line hides the previous subtitle first, so
//!   there is never more than one line and one dialogue voice active.

use std::collections::{HashMap, VecDeque};
use std::fmt;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use ow_audio::{
    wav, AudioConfig, AudioSystem, ChannelGroup, CompressorSettings, EqBand, LoopRegion,
    PlaybackMode, ReverbZone, SoundFormat, StreamingConfig, StreamingSource, WavStream,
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

// ---------------------------------------------------------------------------
// Music director
// ---------------------------------------------------------------------------

/// Cross-fade used until the app picks one, in seconds.
pub const DEFAULT_CROSSFADE_SECONDS: f32 = 1.5;
/// Longest cross-fade the director accepts, in seconds.
pub const MAX_CROSSFADE_SECONDS: f32 = 8.0;
/// Frames decoded per streaming block.
const STREAM_BLOCK_FRAMES: usize = 1024;
/// Decoded blocks kept resident per streaming bed.
const STREAM_RESIDENT_BLOCKS: usize = 4;
/// Admission priority of a streamed music block: above ordinary SFX, below
/// dialogue (9) and the radio bed (10).
const MUSIC_BLOCK_PRIORITY: f32 = 8.0;
/// Admission priority of a dialogue voice.
const DIALOGUE_PRIORITY: f32 = 9.0;
/// Dialogue length when neither the line nor its voice declares one.
const DEFAULT_DIALOGUE_SECONDS: f32 = 1.0;
/// Beds that may fade out at once; a newer transition pushes the oldest out.
const MAX_FADING_BEDS: usize = 4;
/// Mix calls a spent block voice may linger before it is force-reclaimed.
const BLOCK_REAP_GRACE: u32 = 4;

/// Clamps a mixer gain: finite values to `0..=1`, garbage to silence.
fn sanitize_volume(volume: f32) -> f32 {
    if volume.is_finite() {
        volume.clamp(0.0, 1.0)
    } else {
        0.0
    }
}

/// Clamps a cross-fade time to `0..=`[`MAX_CROSSFADE_SECONDS`]; garbage falls
/// back to [`DEFAULT_CROSSFADE_SECONDS`].
fn sanitize_fade(seconds: f32) -> f32 {
    if seconds.is_finite() {
        seconds.clamp(0.0, MAX_CROSSFADE_SECONDS)
    } else {
        DEFAULT_CROSSFADE_SECONDS
    }
}

/// Dynamic music state driven by gameplay.
///
/// [`MusicState::from_name`] is the scripted entry point; an unknown name
/// returns `None` and the director keeps its current state.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum MusicState {
    Explore,
    Combat,
    Chase,
    Pass,
    Fail,
}

impl MusicState {
    /// Every state, in a stable order.
    pub const ALL: [MusicState; 5] = [
        MusicState::Explore,
        MusicState::Combat,
        MusicState::Chase,
        MusicState::Pass,
        MusicState::Fail,
    ];

    /// Scripted name (lower case).
    pub fn name(self) -> &'static str {
        match self {
            MusicState::Explore => "explore",
            MusicState::Combat => "combat",
            MusicState::Chase => "chase",
            MusicState::Pass => "pass",
            MusicState::Fail => "fail",
        }
    }

    /// Parses a scripted name case-insensitively; unknown names are `None`.
    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|state| state.name().eq_ignore_ascii_case(name))
    }
}

/// Ambient bed selected by the area the listener is in.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Ambient {
    Street,
    Interior,
}

impl Ambient {
    /// Every bed, in a stable order.
    pub const ALL: [Ambient; 2] = [Ambient::Street, Ambient::Interior];

    /// Scripted name (lower case).
    pub fn name(self) -> &'static str {
        match self {
            Ambient::Street => "street",
            Ambient::Interior => "interior",
        }
    }

    /// Parses a scripted name case-insensitively; unknown names are `None`.
    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|bed| bed.name().eq_ignore_ascii_case(name))
    }
}

/// Short musical accents played over the state beds.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Stinger {
    Combat,
    Chase,
    Pass,
    Fail,
}

impl Stinger {
    /// Every stinger, in a stable order.
    pub const ALL: [Stinger; 4] = [Stinger::Combat, Stinger::Chase, Stinger::Pass, Stinger::Fail];

    /// Scripted name (lower case).
    pub fn name(self) -> &'static str {
        match self {
            Stinger::Combat => "combat",
            Stinger::Chase => "chase",
            Stinger::Pass => "pass",
            Stinger::Fail => "fail",
        }
    }
}

/// Synthesizes a short, enveloped stinger so the director needs no asset.
fn synth_stinger(kind: Stinger, sample_rate: u32) -> ow_audio::Sound {
    let rate = sample_rate.max(8_000) as f32;
    // (frequency, start seconds, length seconds)
    let (notes, total): (&[(f32, f32, f32)], f32) = match kind {
        Stinger::Combat => (&[(220.0, 0.0, 0.18), (330.0, 0.12, 0.25)], 0.4),
        Stinger::Chase => (&[(660.0, 0.0, 0.1), (880.0, 0.1, 0.1), (660.0, 0.2, 0.12)], 0.35),
        Stinger::Pass => (&[(440.0, 0.0, 0.12), (554.37, 0.1, 0.12), (659.25, 0.2, 0.3)], 0.5),
        Stinger::Fail => (&[(330.0, 0.0, 0.15), (247.5, 0.12, 0.15), (165.0, 0.24, 0.4)], 0.65),
    };
    let frames = ((rate * total).ceil() as usize).max(1);
    let mut samples = vec![0.0f32; frames];
    let attack_frames = (rate * 0.005).max(1.0);
    for &(frequency, start, length) in notes {
        let begin = (start * rate) as usize;
        let note_frames = (length * rate) as usize;
        for i in 0..note_frames {
            let index = begin + i;
            if index >= frames {
                break;
            }
            let seconds = i as f32 / rate;
            let attack = (i as f32 / attack_frames).min(1.0);
            let decay = (-seconds * 6.0 / length).exp();
            samples[index] +=
                (std::f32::consts::TAU * frequency * seconds).sin() * 0.35 * attack * decay;
        }
    }
    ow_audio::Sound::new(
        format!("stinger-{}", kind.name()),
        SoundFormat::PCM16,
        sample_rate.max(8_000),
        1,
    )
    .with_samples(samples)
}

/// A subtitle change emitted by the dialogue player.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SubtitleEvent {
    /// A line started; `line` is the id returned by the start call.
    Show {
        line: u64,
        speaker: Option<String>,
        text: String,
    },
    /// The line ended or was preempted.
    Hide { line: u64 },
}

/// One spoken line: an optional voice asset, the subtitle it shows and how
/// long it runs.
#[derive(Clone, Debug, Default)]
pub struct DialogueLine {
    /// Name shown before the text (for example `MICHAEL`).
    pub speaker: Option<String>,
    /// Subtitle text.
    pub text: String,
    /// Declared length in seconds. `None` (or garbage) derives it from the
    /// voice, then from [`DEFAULT_DIALOGUE_SECONDS`].
    pub seconds: Option<f32>,
    /// Voice audio played on the `Voice` bus, if any.
    pub voice: Option<ow_audio::Sound>,
}

impl DialogueLine {
    /// A line with just its subtitle text.
    pub fn new(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            ..Self::default()
        }
    }

    /// Adds the speaker prefix.
    pub fn with_speaker(mut self, speaker: impl Into<String>) -> Self {
        self.speaker = Some(speaker.into());
        self
    }

    /// Declares how long the line runs.
    pub fn with_seconds(mut self, seconds: f32) -> Self {
        self.seconds = Some(seconds);
        self
    }

    /// Attaches voice audio.
    pub fn with_voice(mut self, voice: ow_audio::Sound) -> Self {
        self.voice = Some(voice);
        self
    }
}

/// Where a streaming track comes from.
#[derive(Clone, Debug, PartialEq)]
pub enum MusicSource {
    /// A WAV file on disk, streamed through [`WavStream`].
    File(PathBuf),
    /// WAV bytes already in memory (embedded or generated music).
    Bytes(Vec<u8>),
}

impl MusicSource {
    fn open(&self) -> Result<StreamInput, MusicError> {
        match self {
            MusicSource::File(path) => Ok(StreamInput::File(std::fs::File::open(path)?)),
            MusicSource::Bytes(bytes) => Ok(StreamInput::Memory(std::io::Cursor::new(bytes.clone()))),
        }
    }
}

/// Why a streaming track could not be opened.
#[derive(Debug)]
pub enum MusicError {
    Io(std::io::Error),
    Wav(wav::WavError),
}

impl fmt::Display for MusicError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            MusicError::Io(error) => write!(f, "cannot open music file: {error}"),
            MusicError::Wav(error) => write!(f, "cannot decode music stream: {error}"),
        }
    }
}

impl std::error::Error for MusicError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            MusicError::Io(error) => Some(error),
            MusicError::Wav(error) => Some(error),
        }
    }
}

impl From<std::io::Error> for MusicError {
    fn from(value: std::io::Error) -> Self {
        MusicError::Io(value)
    }
}

impl From<wav::WavError> for MusicError {
    fn from(value: wav::WavError) -> Self {
        MusicError::Wav(value)
    }
}

/// Seekable input backing a [`WavStream`]: a real file in the game, a cursor
/// over bytes for embedded or generated music.
enum StreamInput {
    File(std::fs::File),
    Memory(std::io::Cursor<Vec<u8>>),
}

impl Read for StreamInput {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        match self {
            StreamInput::File(file) => file.read(buf),
            StreamInput::Memory(cursor) => cursor.read(buf),
        }
    }
}

impl Seek for StreamInput {
    fn seek(&mut self, pos: SeekFrom) -> std::io::Result<u64> {
        match self {
            StreamInput::File(file) => file.seek(pos),
            StreamInput::Memory(cursor) => cursor.seek(pos),
        }
    }
}

/// W24-05's pull-based source over a WAV stream.
type MusicStream = StreamingSource<WavStream<StreamInput>>;

/// One looping music bed fed by [`StreamingSource`].
///
/// Blocks are pulled only when the mixer asks for output frames, resampled to
/// the output rate so consecutive blocks join sample-exactly (the mixer then
/// plays each block with a step of exactly one), and handed to the mixer as
/// short-lived voices. At most one decoded block beyond the pending window is
/// resident, so memory does not grow with the track.
struct StreamingBed {
    stream: MusicStream,
    channels: usize,
    source_rate: u32,
    out_rate: u32,
    /// Source samples not yet consumed, interleaved.
    raw: VecDeque<f32>,
    /// Fractional read position in `raw`, in source frames.
    position: f64,
    looping: bool,
    ended: bool,
    /// Block sounds waiting for their voice to finish, with mix-call age.
    retired: VecDeque<(u32, u32)>,
}

impl StreamingBed {
    fn open(source: MusicSource, out_rate: u32, looping: bool) -> Result<Self, MusicError> {
        let wav_stream = WavStream::new(source.open()?)?;
        let mut stream = StreamingSource::new(
            wav_stream,
            StreamingConfig {
                frames_per_block: STREAM_BLOCK_FRAMES,
                max_resident_blocks: STREAM_RESIDENT_BLOCKS,
            },
        );
        let spec = stream.spec();
        if looping {
            if let Some(total) = spec.frame_count {
                if total > 0 {
                    // A full-track loop; the streaming source never lets a
                    // block cross the loop end, so the wrap stays exact.
                    let _ = stream.set_loop(Some(LoopRegion::new(0, total)));
                }
            }
        }
        Ok(Self {
            stream,
            channels: spec.channels.max(1) as usize,
            source_rate: spec.sample_rate.max(1),
            out_rate: out_rate.max(1),
            raw: VecDeque::new(),
            position: 0.0,
            looping,
            ended: false,
            retired: VecDeque::new(),
        })
    }

    fn channels(&self) -> usize {
        self.channels
    }

    fn available_frames(&self) -> usize {
        self.raw.len() / self.channels
    }

    fn sample(&self, frame: usize, channel: usize) -> f32 {
        self.raw
            .get(frame * self.channels + channel)
            .copied()
            .unwrap_or(0.0)
    }

    /// Decodes one block into `raw`; a decode error ends the bed silently.
    fn pull_block(&mut self) -> bool {
        if self.ended {
            return false;
        }
        match self.stream.next_block() {
            Ok(Some(block)) => {
                self.raw.extend(block.samples);
                true
            }
            Ok(None) => {
                if self.looping {
                    if let Ok(0) = self.stream.seek(0) {
                        if let Ok(Some(block)) = self.stream.next_block() {
                            self.raw.extend(block.samples);
                            return true;
                        }
                    }
                }
                self.ended = true;
                false
            }
            Err(_) => {
                self.ended = true;
                false
            }
        }
    }

    /// Drops whole source frames already consumed by the resampler.
    fn trim(&mut self) {
        let consumed = (self.position.floor().max(0.0) as u64)
            .min(self.available_frames() as u64) as usize;
        if consumed == 0 {
            return;
        }
        self.raw.drain(..consumed * self.channels);
        self.position -= consumed as f64;
    }

    /// Produces exactly `frames` output-rate frames of interleaved samples.
    ///
    /// The source is resampled linearly with a fractional position carried
    /// across calls, so a block boundary is just the next sample of the same
    /// signal. Past end-of-stream the bed outputs silence.
    fn pull(&mut self, frames: usize) -> Vec<f32> {
        let channels = self.channels;
        let step = self.source_rate as f64 / self.out_rate as f64;
        let mut out = Vec::with_capacity(frames * channels);
        for _ in 0..frames {
            let index = self.position.floor().max(0.0) as u64;
            let fraction = (self.position - index as f64) as f32;
            while !self.ended && self.available_frames() as u64 <= index + 1 {
                self.pull_block();
            }
            if self.available_frames() as u64 <= index {
                out.extend(std::iter::repeat_n(0.0, channels));
                continue;
            }
            for channel in 0..channels {
                let first = self.sample(index as usize, channel);
                let second = if self.available_frames() as u64 > index + 1 {
                    self.sample(index as usize + 1, channel)
                } else {
                    first
                };
                out.push(first + (second - first) * fraction);
            }
            self.position += step;
        }
        self.trim();
        out
    }

    /// Reclaims spent block voices.
    fn reap(&mut self, system: &AudioSystem) {
        self.retired.retain_mut(|(id, age)| {
            *age += 1;
            if *age > BLOCK_REAP_GRACE || !system.is_sound_active(*id) {
                system.unregister_sound(*id);
                false
            } else {
                true
            }
        });
    }

    /// Registers one already-gained block as a voice on the `Music` bus.
    fn play_block(&mut self, system: &AudioSystem, samples: Vec<f32>) {
        self.reap(system);
        if samples.is_empty() {
            return;
        }
        let sound = ow_audio::Sound::new(
            "music-block",
            SoundFormat::Float32,
            self.out_rate,
            self.channels as u16,
        )
        .with_samples(samples);
        let id = system.register_sound(sound);
        system.set_sound_admission_priority(id, MUSIC_BLOCK_PRIORITY);
        if system.play_sound_on(id, None, ChannelGroup::Music) {
            self.retired.push_back((id, 0));
        } else {
            system.unregister_sound(id);
        }
    }

    /// Unregisters every block sound still owned by the bed.
    fn release(&mut self, system: &AudioSystem) {
        for (id, _) in self.retired.drain(..) {
            system.unregister_sound(id);
        }
        self.raw.clear();
        self.ended = true;
    }
}

/// A bed on its way out: its gain falls from `start_gain` to zero.
struct FadingBed {
    bed: StreamingBed,
    elapsed: u64,
    len: u64,
    start_gain: f32,
}

/// One music/ambience layer: a current bed plus any beds still fading out.
///
/// Gains are computed per output frame with an equal-power curve
/// (`sin`/`cos` of a quarter turn), so a transition neither clicks nor dips in
/// loudness. A transition arriving mid-fade starts the old bed's fade-out from
/// its *current* gain, keeping the envelope continuous; at most
/// [`MAX_FADING_BEDS`] beds fade at once and the oldest is cut beyond that.
struct CrossfadeLayer {
    current: Option<StreamingBed>,
    fading: Vec<FadingBed>,
    /// Frames of the current bed's fade-in so far.
    elapsed: u64,
    fade_len: u64,
    volume: f32,
    /// Beds dropped outside a mix call, released on the next one.
    to_release: Vec<StreamingBed>,
}

impl CrossfadeLayer {
    fn new(volume: f32, fade_len: u64) -> Self {
        Self {
            current: None,
            fading: Vec::new(),
            elapsed: 0,
            fade_len: fade_len.max(1),
            volume: sanitize_volume(volume),
            to_release: Vec::new(),
        }
    }

    fn is_running(&self) -> bool {
        self.current.is_some() || !self.fading.is_empty()
    }

    fn set_volume(&mut self, volume: f32) {
        self.volume = sanitize_volume(volume);
    }

    fn set_fade_frames(&mut self, frames: u64) {
        self.fade_len = frames.max(1);
    }

    fn fade_in_gain(&self, offset: u64) -> f32 {
        let t = ((self.elapsed + offset) as f32 / self.fade_len.max(1) as f32).clamp(0.0, 1.0);
        (t * std::f32::consts::FRAC_PI_2).sin()
    }

    fn switch(&mut self, next: Option<StreamingBed>) {
        let start_gain = self.fade_in_gain(0);
        if let Some(bed) = self.current.take() {
            self.fading.push(FadingBed {
                bed,
                elapsed: 0,
                len: self.fade_len.max(1),
                start_gain,
            });
            while self.fading.len() > MAX_FADING_BEDS {
                let oldest = self.fading.remove(0);
                self.to_release.push(oldest.bed);
            }
        }
        self.current = next;
        self.elapsed = 0;
    }

    fn fill(&mut self, system: &AudioSystem, frames: usize) {
        // Beds queued outside a mix call are only released now: their last
        // block voice was consumed by the mix that already happened.
        for mut bed in self.to_release.drain(..) {
            bed.release(system);
        }
        if frames == 0 {
            return;
        }

        if let Some(bed) = self.current.as_mut() {
            let mut samples = bed.pull(frames);
            let channels = bed.channels();
            let (fade_len, elapsed, volume) = (self.fade_len, self.elapsed, self.volume);
            apply_gain(&mut samples, channels, |offset| {
                let t = ((elapsed + offset) as f32 / fade_len.max(1) as f32).clamp(0.0, 1.0);
                (t * std::f32::consts::FRAC_PI_2).sin() * volume
            });
            bed.play_block(system, samples);
        }

        let mut index = 0;
        while index < self.fading.len() {
            let volume = self.volume;
            let finished = {
                let fading = &mut self.fading[index];
                let mut samples = fading.bed.pull(frames);
                let channels = fading.bed.channels();
                let (elapsed, len, start_gain) = (fading.elapsed, fading.len.max(1), fading.start_gain);
                apply_gain(&mut samples, channels, |offset| {
                    let t = ((elapsed + offset) as f32 / len as f32).clamp(0.0, 1.0);
                    start_gain * (t * std::f32::consts::FRAC_PI_2).cos() * volume
                });
                fading.bed.play_block(system, samples);
                fading.elapsed = fading.elapsed.saturating_add(frames as u64);
                fading.elapsed >= fading.len
            };
            if finished {
                let done = self.fading.remove(index);
                self.to_release.push(done.bed);
            } else {
                index += 1;
            }
        }
        self.elapsed = self.elapsed.saturating_add(frames as u64);
    }

    fn stop(&mut self, system: &AudioSystem) {
        self.current = None;
        for fading in self.fading.drain(..) {
            let mut bed = fading.bed;
            bed.release(system);
        }
        for mut bed in self.to_release.drain(..) {
            bed.release(system);
        }
    }
}

/// Scales every frame of an interleaved buffer by `gain(offset_in_frames)`.
fn apply_gain(samples: &mut [f32], channels: usize, gain: impl Fn(u64) -> f32) {
    let channels = channels.max(1);
    for (frame, chunk) in samples.chunks_mut(channels).enumerate() {
        let gain = gain(frame as u64);
        for sample in chunk {
            *sample *= gain;
        }
    }
}

/// The line currently owning the dialogue slot.
struct ActiveDialogue {
    id: u64,
    voice: Option<u32>,
    remaining: u64,
}

/// Music/ambience director: state beds, ambient beds, stingers and dialogue.
///
/// It is fed by the same pull that renders the mix (see
/// [`MusicDirector::fill`]), so every gain ramp is sample-aligned with the
/// buffer it fades.
pub struct MusicDirector {
    out_rate: u32,
    music: CrossfadeLayer,
    ambient: CrossfadeLayer,
    state: MusicState,
    ambient_kind: Option<Ambient>,
    music_sources: HashMap<MusicState, MusicSource>,
    ambient_sources: HashMap<Ambient, MusicSource>,
    stingers: HashMap<Stinger, u32>,
    dialogue: Option<ActiveDialogue>,
    next_line: u64,
    subtitles: VecDeque<SubtitleEvent>,
}

impl MusicDirector {
    /// Builds a director for a mixer running at `out_rate` and registers the
    /// synthesized stingers on `system`.
    pub fn new(out_rate: u32, system: &AudioSystem) -> Self {
        let out_rate = out_rate.max(8_000);
        let fade_len = (DEFAULT_CROSSFADE_SECONDS * out_rate as f32).round().max(1.0) as u64;
        let mut stingers = HashMap::new();
        for stinger in Stinger::ALL {
            let id = system.register_sound(synth_stinger(stinger, out_rate));
            stingers.insert(stinger, id);
        }
        Self {
            out_rate,
            music: CrossfadeLayer::new(1.0, fade_len),
            ambient: CrossfadeLayer::new(1.0, fade_len),
            state: MusicState::Explore,
            ambient_kind: None,
            music_sources: HashMap::new(),
            ambient_sources: HashMap::new(),
            stingers,
            dialogue: None,
            next_line: 0,
            subtitles: VecDeque::new(),
        }
    }

    /// Output sample rate the beds are resampled to.
    pub fn out_rate(&self) -> u32 {
        self.out_rate
    }

    /// Current music state (the last one requested, even while fading in).
    pub fn state(&self) -> MusicState {
        self.state
    }

    /// Current ambient bed, if one was selected.
    pub fn ambient(&self) -> Option<Ambient> {
        self.ambient_kind
    }

    /// Loads the track played while `state` is active. The track is validated
    /// now, so a corrupt file is rejected at load instead of on the switch.
    pub fn load_music(&mut self, state: MusicState, source: MusicSource) -> Result<(), MusicError> {
        StreamingBed::open(source.clone(), self.out_rate, true)?;
        self.music_sources.insert(state, source);
        Ok(())
    }

    /// Loads the bed played while `ambient` is selected.
    pub fn load_ambient(&mut self, ambient: Ambient, source: MusicSource) -> Result<(), MusicError> {
        StreamingBed::open(source.clone(), self.out_rate, true)?;
        self.ambient_sources.insert(ambient, source);
        Ok(())
    }

    /// Switches the music state, cross-fading from whatever plays now.
    pub fn set_state(&mut self, state: MusicState) {
        if state == self.state && self.music.is_running() {
            return;
        }
        self.state = state;
        let next = self
            .music_sources
            .get(&state)
            .cloned()
            .and_then(|source| StreamingBed::open(source, self.out_rate, true).ok());
        self.music.switch(next);
    }

    /// Switches by scripted name; an unknown name keeps the current state and
    /// returns `false`.
    pub fn set_state_named(&mut self, name: &str) -> bool {
        match MusicState::from_name(name) {
            Some(state) => {
                self.set_state(state);
                true
            }
            None => false,
        }
    }

    /// Switches the ambient bed, cross-fading from whatever plays now.
    pub fn set_ambient(&mut self, ambient: Ambient) {
        if self.ambient_kind == Some(ambient) && self.ambient.is_running() {
            return;
        }
        self.ambient_kind = Some(ambient);
        let next = self
            .ambient_sources
            .get(&ambient)
            .cloned()
            .and_then(|source| StreamingBed::open(source, self.out_rate, true).ok());
        self.ambient.switch(next);
    }

    /// Switches ambient by scripted name; an unknown name keeps the current
    /// bed and returns `false`.
    pub fn set_ambient_named(&mut self, name: &str) -> bool {
        match Ambient::from_name(name) {
            Some(ambient) => {
                self.set_ambient(ambient);
                true
            }
            None => false,
        }
    }

    /// Sets the music bus gain; non-finite values are silent.
    pub fn set_music_volume(&mut self, volume: f32) {
        self.music.set_volume(volume);
    }

    /// Sets the ambient bus gain; non-finite values are silent.
    pub fn set_ambient_volume(&mut self, volume: f32) {
        self.ambient.set_volume(volume);
    }

    /// Sets the cross-fade length; garbage falls back to
    /// [`DEFAULT_CROSSFADE_SECONDS`].
    pub fn set_crossfade_seconds(&mut self, seconds: f32) {
        let frames = (sanitize_fade(seconds) as f64 * self.out_rate as f64)
            .round()
            .max(1.0) as u64;
        self.music.set_fade_frames(frames);
        self.ambient.set_fade_frames(frames);
    }

    /// Plays a stinger; a stinger with no frames is refused.
    pub fn play_stinger(&mut self, system: &AudioSystem, stinger: Stinger) -> bool {
        let Some(&id) = self.stingers.get(&stinger) else {
            return false;
        };
        Self::play_one_shot(system, id, MUSIC_BLOCK_PRIORITY)
    }

    /// The zero-length guard shared by stingers and other one-shots.
    fn play_one_shot(system: &AudioSystem, id: u32, priority: f32) -> bool {
        // The mixer would admit a zero-frame sound and only stop it on the
        // first mix; refusing here keeps the voice table honest.
        if system
            .get_sound(id)
            .is_none_or(|sound| sound.frame_count() == 0 || sound.sample_rate == 0)
        {
            return false;
        }
        system.set_sound_admission_priority(id, priority);
        system.play_sound_on(id, None, ChannelGroup::Music)
    }

    /// Starts a dialogue line, preempting the current one, and returns its id.
    pub fn start_dialogue(&mut self, system: &AudioSystem, line: DialogueLine) -> u64 {
        self.stop_dialogue(system);
        let id = self.next_line;
        self.next_line = self.next_line.wrapping_add(1);

        let DialogueLine {
            speaker,
            text,
            seconds,
            voice,
        } = line;
        let voice = voice.filter(|sound| sound.frame_count() > 0 && sound.sample_rate > 0);
        let voice_seconds = voice
            .as_ref()
            .map(|sound| sound.duration)
            .filter(|seconds| seconds.is_finite() && *seconds > 0.0);
        let seconds = seconds
            .filter(|seconds| seconds.is_finite() && *seconds > 0.0)
            .or(voice_seconds)
            .unwrap_or(DEFAULT_DIALOGUE_SECONDS);
        let remaining = ((seconds as f64 * self.out_rate as f64).round() as u64).max(1);

        let voice = voice.and_then(|sound| {
            let voice_id = system.register_sound(sound);
            system.set_sound_admission_priority(voice_id, DIALOGUE_PRIORITY);
            if system.play_sound_on(voice_id, None, ChannelGroup::Voice) {
                Some(voice_id)
            } else {
                system.unregister_sound(voice_id);
                None
            }
        });

        self.subtitles.push_back(SubtitleEvent::Show {
            line: id,
            speaker,
            text,
        });
        self.dialogue = Some(ActiveDialogue {
            id,
            voice,
            remaining,
        });
        id
    }

    /// Ends the current line (hiding its subtitle); returns whether one ran.
    pub fn stop_dialogue(&mut self, system: &AudioSystem) -> bool {
        let Some(line) = self.dialogue.take() else {
            return false;
        };
        if let Some(voice) = line.voice {
            system.unregister_sound(voice);
        }
        self.subtitles.push_back(SubtitleEvent::Hide { line: line.id });
        true
    }

    /// Drains the subtitle events emitted since the last call.
    pub fn take_subtitle_events(&mut self) -> Vec<SubtitleEvent> {
        self.subtitles.drain(..).collect()
    }

    /// Advances every layer by one mixed buffer of `frames` frames.
    pub fn fill(&mut self, system: &AudioSystem, frames: usize) {
        if frames == 0 {
            return;
        }
        self.music.fill(system, frames);
        self.ambient.fill(system, frames);
        self.advance_dialogue(system, frames as u64);
    }

    fn advance_dialogue(&mut self, system: &AudioSystem, frames: u64) {
        let finished = match self.dialogue.as_mut() {
            Some(line) => {
                line.remaining = line.remaining.saturating_sub(frames);
                line.remaining == 0
            }
            None => false,
        };
        if finished {
            self.stop_dialogue(system);
        }
    }

    /// Silences every layer and ends the running line.
    pub fn stop(&mut self, system: &AudioSystem) {
        self.music.stop(system);
        self.ambient.stop(system);
        self.stop_dialogue(system);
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
    /// Music/ambience director shared with the output thread.
    director: Arc<Mutex<MusicDirector>>,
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

        let director = Arc::new(Mutex::new(MusicDirector::new(
            system.config().sample_rate,
            &system,
        )));

        let stream = if enabled && !ids.is_empty() {
            spawn_output(system.clone(), director.clone())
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
            director,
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
        {
            let mut director = self
                .director
                .lock()
                .unwrap_or_else(|poison| poison.into_inner());
            director.stop(&self.system);
        }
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

    // -- Music director ----------------------------------------------------

    /// Locks the director; a poisoned lock still yields the inner value, since
    /// the director holds no invariant a panic could break.
    fn lock_director(&self) -> std::sync::MutexGuard<'_, MusicDirector> {
        self.director
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
    }

    /// Current dynamic music state.
    pub fn music_state(&self) -> MusicState {
        self.lock_director().state()
    }

    /// Switches the dynamic music state with a cross-fade.
    pub fn set_music_state(&mut self, state: MusicState) {
        self.lock_director().set_state(state);
    }

    /// Switches the music state by scripted name; unknown names are ignored
    /// and keep the current state.
    pub fn set_music_state_named(&mut self, name: &str) -> bool {
        self.lock_director().set_state_named(name)
    }

    /// Loads the track played while one music state is active.
    pub fn load_music(&mut self, state: MusicState, source: MusicSource) -> Result<(), MusicError> {
        self.lock_director().load_music(state, source)
    }

    /// Current ambient bed, if one was selected.
    pub fn ambient(&self) -> Option<Ambient> {
        self.lock_director().ambient()
    }

    /// Switches the ambient bed with a cross-fade.
    pub fn set_ambient(&mut self, ambient: Ambient) {
        self.lock_director().set_ambient(ambient);
    }

    /// Switches the ambient bed by scripted name; unknown names are ignored.
    pub fn set_ambient_named(&mut self, name: &str) -> bool {
        self.lock_director().set_ambient_named(name)
    }

    /// Loads the bed played while one ambient scene is selected.
    pub fn load_ambient(
        &mut self,
        ambient: Ambient,
        source: MusicSource,
    ) -> Result<(), MusicError> {
        self.lock_director().load_ambient(ambient, source)
    }

    /// Music bus gain; non-finite values are silent.
    pub fn set_music_volume(&mut self, volume: f32) {
        self.lock_director().set_music_volume(volume);
    }

    /// Ambient bus gain; non-finite values are silent.
    pub fn set_ambient_volume(&mut self, volume: f32) {
        self.lock_director().set_ambient_volume(volume);
    }

    /// Cross-fade length in seconds; garbage falls back to the default.
    pub fn set_crossfade_seconds(&mut self, seconds: f32) {
        self.lock_director().set_crossfade_seconds(seconds);
    }

    /// Plays a short musical accent.
    pub fn play_stinger(&mut self, stinger: Stinger) -> bool {
        let mut director = self.lock_director();
        director.play_stinger(&self.system, stinger)
    }

    /// Starts a dialogue line, preempting the previous one, and returns its id.
    pub fn start_dialogue(&mut self, line: DialogueLine) -> u64 {
        let mut director = self.lock_director();
        director.start_dialogue(&self.system, line)
    }

    /// Ends the current line; returns whether one ran.
    pub fn stop_dialogue(&mut self) -> bool {
        let mut director = self.lock_director();
        director.stop_dialogue(&self.system)
    }

    /// Drains the subtitle events emitted since the last call.
    pub fn take_subtitle_events(&mut self) -> Vec<SubtitleEvent> {
        self.lock_director().take_subtitle_events()
    }

    /// Advances the director and renders one interleaved mix.
    ///
    /// When a live output stream exists it drives the director itself, so
    /// this only mixes; without one (headless or tests) this is the pull that
    /// keeps the streaming beds, fades and dialogue running.
    pub fn mix(&mut self, out: &mut [f32]) -> usize {
        let channels = self.system.config().channels.max(1) as usize;
        let frames = out.len() / channels;
        if self.enabled && frames > 0 && self.stream.is_none() {
            let mut director = self
                .director
                .lock()
                .unwrap_or_else(|poison| poison.into_inner());
            director.fill(&self.system, frames);
        }
        self.system.mix_interleaved(out)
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

fn spawn_output(
    system: Arc<AudioSystem>,
    director: Arc<Mutex<MusicDirector>>,
) -> Option<AudioStream> {
    #[cfg(windows)]
    {
        waveout::spawn(system, director)
    }
    #[cfg(not(windows))]
    {
        let _ = (system, director);
        None
    }
}

#[cfg(windows)]
mod waveout {
    use std::ffi::c_void;
    use std::ptr::null_mut;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use ow_audio::AudioSystem;

    use super::MusicDirector;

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

    pub fn spawn(
        system: Arc<AudioSystem>,
        director: Arc<Mutex<MusicDirector>>,
    ) -> Option<super::AudioStream> {
        unsafe {
            if waveOutGetNumDevs() == 0 {
                return None;
            }
        }
        let stop = Arc::new(AtomicBool::new(false));
        let stop_thread = stop.clone();
        let handle = std::thread::Builder::new()
            .name("ferge-audio".into())
            .spawn(move || run(system, director, stop_thread))
            .ok()?;
        Some(super::AudioStream {
            stop,
            handle: Some(handle),
        })
    }

    fn run(
        system: Arc<AudioSystem>,
        director: Arc<Mutex<MusicDirector>>,
        stop: Arc<AtomicBool>,
    ) {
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
                    {
                        let mut director = director
                            .lock()
                            .unwrap_or_else(|poison| poison.into_inner());
                        director.fill(&system, FRAMES);
                    }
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

    // -- Music director pins ----------------------------------------------

    /// Builds a PCM16 WAV container around `samples`.
    fn pcm16_wav(samples: &[i16], rate: u32, channels: u16) -> Vec<u8> {
        let data_len = (samples.len() * 2) as u32;
        let block_align = channels * 2;
        let mut out = Vec::new();
        out.extend_from_slice(b"RIFF");
        out.extend_from_slice(&(36 + data_len).to_le_bytes());
        out.extend_from_slice(b"WAVE");
        out.extend_from_slice(b"fmt ");
        out.extend_from_slice(&16u32.to_le_bytes());
        out.extend_from_slice(&1u16.to_le_bytes()); // PCM
        out.extend_from_slice(&channels.to_le_bytes());
        out.extend_from_slice(&rate.to_le_bytes());
        out.extend_from_slice(&(rate * block_align as u32).to_le_bytes());
        out.extend_from_slice(&block_align.to_le_bytes());
        out.extend_from_slice(&16u16.to_le_bytes());
        out.extend_from_slice(b"data");
        out.extend_from_slice(&data_len.to_le_bytes());
        for sample in samples {
            out.extend_from_slice(&sample.to_le_bytes());
        }
        out
    }

    /// A mono 16-bit sine WAV of `seconds` at `rate`.
    fn sine_wav(frequency: f32, seconds: f32, rate: u32, amplitude: f32) -> Vec<u8> {
        let frames = (rate as f32 * seconds) as usize;
        let samples: Vec<i16> = (0..frames)
            .map(|i| {
                let value =
                    (std::f32::consts::TAU * frequency * i as f32 / rate as f32).sin() * amplitude;
                (value * i16::MAX as f32) as i16
            })
            .collect();
        pcm16_wav(&samples, rate, 1)
    }

    fn mix_into(audio: &mut Audio, frames: usize, out: &mut Vec<f32>) {
        let mut buffer = vec![0.0; frames * 2];
        audio.mix(&mut buffer);
        out.extend_from_slice(&buffer);
    }

    fn rms(samples: &[f32]) -> f32 {
        (samples.iter().map(|s| s * s).sum::<f32>() / samples.len().max(1) as f32).sqrt()
    }

    fn max_step(samples: &[f32]) -> f32 {
        samples
            .windows(2)
            .map(|pair| (pair[1] - pair[0]).abs())
            .fold(0.0, f32::max)
    }

    fn min_window_rms(samples: &[f32], window: usize) -> f32 {
        samples
            .chunks(window.max(1))
            .map(rms)
            .fold(f32::INFINITY, f32::min)
    }

    #[test]
    fn music_state_transitions_crossfade_without_clicks() {
        let mut audio = silent_audio(true);
        audio.set_crossfade_seconds(0.1);
        audio
            .load_music(
                MusicState::Explore,
                MusicSource::Bytes(sine_wav(440.0, 1.0, 48_000, 0.3)),
            )
            .unwrap();
        audio
            .load_music(
                MusicState::Combat,
                MusicSource::Bytes(sine_wav(880.0, 1.0, 48_000, 0.3)),
            )
            .unwrap();
        audio.set_music_state(MusicState::Explore);

        let mut settle = Vec::new();
        for _ in 0..20 {
            mix_into(&mut audio, 480, &mut settle);
        }
        let steady = rms(&settle[settle.len() / 2..]);
        assert!(steady > 0.15, "the explore bed must be audible, rms {steady}");

        // Repeating the current state is a no-op, not a restart.
        audio.set_music_state(MusicState::Explore);
        assert!(
            audio.director.lock().unwrap().music.fading.is_empty(),
            "a repeated state must not start a fade"
        );

        audio.set_music_state(MusicState::Combat);
        let mut transition = Vec::new();
        for _ in 0..12 {
            mix_into(&mut audio, 480, &mut transition);
        }

        // A hard switch would jump by the full sample amplitude; a sample-wise
        // crossfade stays on the same smooth curve as either bed.
        let click = max_step(&transition);
        assert!(click < 0.08, "crossfade must not click, max step {click}");

        // Equal-power gains keep the summed loudness flat; a linear fade would
        // dip to ~0.707 of the steady level in the middle.
        let floor = min_window_rms(&transition, 480 * 2);
        assert!(
            floor > steady * 0.85,
            "equal-power crossfade must not dip: floor {floor}, steady {steady}"
        );

        assert!(
            audio.director.lock().unwrap().music.fading.is_empty(),
            "the old bed is dropped once the fade completes"
        );
    }

    #[test]
    fn a_second_transition_mid_fade_keeps_the_envelope_continuous() {
        let mut audio = silent_audio(true);
        audio.set_crossfade_seconds(0.2);
        for (state, frequency) in [
            (MusicState::Explore, 440.0),
            (MusicState::Combat, 550.0),
            (MusicState::Chase, 660.0),
        ] {
            audio
                .load_music(state, MusicSource::Bytes(sine_wav(frequency, 1.0, 48_000, 0.3)))
                .unwrap();
        }
        audio.set_music_state(MusicState::Explore);
        for _ in 0..20 {
            let mut buffer = vec![0.0; 480 * 2];
            audio.mix(&mut buffer);
        }

        audio.set_music_state(MusicState::Combat);
        let mut buffer = vec![0.0; 480 * 2];
        audio.mix(&mut buffer);

        audio.set_music_state(MusicState::Chase);
        let mut transition = Vec::new();
        for _ in 0..40 {
            mix_into(&mut audio, 480, &mut transition);
        }

        let click = max_step(&transition);
        assert!(
            click < 0.12,
            "a mid-fade switch must stay continuous, max step {click}"
        );
        assert!(audio.director.lock().unwrap().music.fading.len() <= MAX_FADING_BEDS);
    }

    #[test]
    fn a_long_wav_streams_with_bounded_residency() {
        let mut audio = silent_audio(true);
        audio
            .load_music(
                MusicState::Explore,
                MusicSource::Bytes(sine_wav(440.0, 3.0, 48_000, 0.3)),
            )
            .unwrap();
        audio.set_music_state(MusicState::Explore);
        let mut out = Vec::new();
        for _ in 0..200 {
            mix_into(&mut audio, 480, &mut out);
        }

        assert!(rms(&out) > 0.1, "the stream must keep sounding");
        let click = max_step(&out);
        assert!(click < 0.03, "block boundaries must join exactly, max step {click}");

        let director = audio.director.lock().unwrap();
        let bed = director
            .music
            .current
            .as_ref()
            .expect("the bed is still active");
        assert!(bed.stream.resident_blocks() <= STREAM_RESIDENT_BLOCKS);
        assert!(bed.stream.resident_samples() <= bed.stream.resident_capacity());
        assert!(
            bed.raw.len() / bed.channels <= STREAM_BLOCK_FRAMES * 2,
            "pending source samples stay bounded, {} frames",
            bed.raw.len() / bed.channels
        );
    }

    #[test]
    fn a_44k_bed_resamples_to_the_output_rate_without_steps() {
        let mut audio = silent_audio(true);
        audio
            .load_music(
                MusicState::Explore,
                MusicSource::Bytes(sine_wav(440.0, 2.0, 44_100, 0.3)),
            )
            .unwrap();
        audio.set_music_state(MusicState::Explore);
        let mut out = Vec::new();
        for _ in 0..150 {
            mix_into(&mut audio, 480, &mut out);
        }
        assert!(rms(&out) > 0.1);
        let click = max_step(&out);
        assert!(
            click < 0.03,
            "resampled block boundaries must be continuous, max step {click}"
        );
    }

    #[test]
    fn a_dialogue_line_emits_a_subtitle_and_stops_at_its_end() {
        let mut audio = silent_audio(true);
        let voice = ow_audio::Sound::new("voice", SoundFormat::PCM16, 48_000, 1)
            .with_samples(vec![0.2; 48_000]);
        let line = DialogueLine::new("Get in the car.")
            .with_speaker("MICHAEL")
            .with_seconds(0.25)
            .with_voice(voice);
        let id = audio.start_dialogue(line);
        assert_eq!(
            audio.take_subtitle_events(),
            vec![SubtitleEvent::Show {
                line: id,
                speaker: Some("MICHAEL".into()),
                text: "Get in the car.".into(),
            }]
        );
        assert_eq!(audio.system.voice_count(), 1);

        // 0.25 s at 48 kHz is 12 000 frames: still running after 11 520.
        for _ in 0..24 {
            let mut buffer = vec![0.0; 480 * 2];
            audio.mix(&mut buffer);
        }
        assert!(audio.take_subtitle_events().is_empty(), "the line still runs");
        assert_eq!(audio.system.voice_count(), 1);

        let mut buffer = vec![0.0; 480 * 2];
        audio.mix(&mut buffer);
        assert_eq!(
            audio.take_subtitle_events(),
            vec![SubtitleEvent::Hide { line: id }]
        );
        assert_eq!(audio.system.voice_count(), 0, "the voice stops with the line");
    }

    #[test]
    fn overlapping_dialogue_is_preempted_by_the_newest_line() {
        let mut audio = silent_audio(true);
        let first = audio.start_dialogue(DialogueLine::new("first").with_seconds(1.0));
        let second = audio.start_dialogue(DialogueLine::new("second").with_seconds(1.0));
        assert_eq!(
            audio.take_subtitle_events(),
            vec![
                SubtitleEvent::Show {
                    line: first,
                    speaker: None,
                    text: "first".into(),
                },
                SubtitleEvent::Hide { line: first },
                SubtitleEvent::Show {
                    line: second,
                    speaker: None,
                    text: "second".into(),
                },
            ],
            "the newest line preempts, and the old subtitle is hidden first"
        );
    }

    #[test]
    fn a_zero_length_dialogue_voice_is_refused_but_the_subtitle_runs() {
        let mut audio = silent_audio(true);
        let empty = ow_audio::Sound::new("empty-voice", SoundFormat::PCM16, 48_000, 1);
        let id = audio.start_dialogue(
            DialogueLine::new("silent")
                .with_voice(empty)
                .with_seconds(0.1),
        );
        assert_eq!(audio.system.voice_count(), 0, "a zero-frame voice is never admitted");
        for _ in 0..11 {
            let mut buffer = vec![0.0; 480 * 2];
            audio.mix(&mut buffer);
        }
        assert_eq!(
            audio.take_subtitle_events(),
            vec![
                SubtitleEvent::Show {
                    line: id,
                    speaker: None,
                    text: "silent".into(),
                },
                SubtitleEvent::Hide { line: id },
            ]
        );
    }

    #[test]
    fn stingers_play_once_and_zero_length_ones_are_refused() {
        let mut audio = silent_audio(true);
        assert!(audio.play_stinger(Stinger::Combat));
        let mut buffer = vec![0.0; 480 * 2];
        audio.mix(&mut buffer);
        assert!(
            buffer.iter().any(|sample| sample.abs() > 1.0e-4),
            "the stinger is audible"
        );
        for _ in 0..80 {
            let mut buffer = vec![0.0; 480 * 2];
            audio.mix(&mut buffer);
        }
        assert_eq!(audio.system.voice_count(), 0, "the one-shot ends");

        let empty = audio.system.register_sound(ow_audio::Sound::new(
            "empty",
            SoundFormat::PCM16,
            48_000,
            1,
        ));
        assert!(
            !MusicDirector::play_one_shot(&audio.system, empty, MUSIC_BLOCK_PRIORITY),
            "a zero-frame stinger must be refused, not admitted"
        );
        audio.system.unregister_sound(empty);
    }

    #[test]
    fn non_finite_director_volumes_are_silent() {
        let mut audio = silent_audio(true);
        audio
            .load_music(
                MusicState::Explore,
                MusicSource::Bytes(sine_wav(440.0, 1.0, 48_000, 0.3)),
            )
            .unwrap();
        audio.set_music_state(MusicState::Explore);
        // Short fade so the bed is at full gain before the volume is varied.
        audio.set_crossfade_seconds(0.05);
        for _ in 0..10 {
            let mut buffer = vec![0.0; 480 * 2];
            audio.mix(&mut buffer);
        }

        for hostile in [f32::NAN, f32::INFINITY, -1.0] {
            audio.set_music_volume(hostile);
            let mut out = Vec::new();
            for _ in 0..10 {
                mix_into(&mut audio, 480, &mut out);
            }
            assert!(
                out.iter().all(|sample| *sample == 0.0),
                "volume {hostile} must be silent, not a panic"
            );
        }

        audio.set_music_volume(0.5);
        let mut out = Vec::new();
        for _ in 0..10 {
            mix_into(&mut audio, 480, &mut out);
        }
        assert!(rms(&out) > 0.05, "a finite volume restores the bed");
    }

    #[test]
    fn unknown_director_names_keep_the_current_state() {
        assert_eq!(MusicState::from_name("nope"), None);
        assert_eq!(Ambient::from_name("nope"), None);

        let mut audio = silent_audio(true);
        audio.set_music_state(MusicState::Chase);
        assert!(!audio.set_music_state_named("nope"));
        assert_eq!(audio.music_state(), MusicState::Chase);
        assert!(audio.set_music_state_named("COMBAT"));
        assert_eq!(audio.music_state(), MusicState::Combat);

        audio.set_ambient(Ambient::Interior);
        assert!(!audio.set_ambient_named("void"));
        assert_eq!(audio.ambient(), Some(Ambient::Interior));
        assert!(audio.set_ambient_named("street"));
        assert_eq!(audio.ambient(), Some(Ambient::Street));
    }

    #[test]
    fn the_radio_bed_still_plays_under_the_director() {
        let mut audio = silent_audio(true);
        audio
            .load_music(
                MusicState::Explore,
                MusicSource::Bytes(sine_wav(440.0, 1.0, 48_000, 0.3)),
            )
            .unwrap();
        audio.set_music_state(MusicState::Explore);
        assert!(audio.start_radio());
        for _ in 0..20 {
            let mut buffer = vec![0.0; 480 * 2];
            audio.mix(&mut buffer);
            assert!(audio.radio_playing(), "the radio bed must keep playing");
        }
    }

    #[test]
    fn a_corrupt_track_is_rejected_at_load() {
        let mut audio = silent_audio(true);
        let error = audio
            .load_music(MusicState::Combat, MusicSource::Bytes(vec![0; 32]))
            .unwrap_err();
        assert!(matches!(error, MusicError::Wav(_)), "got {error}");

        // A state without a track still switches, silently.
        audio.set_music_state(MusicState::Combat);
        let mut out = Vec::new();
        for _ in 0..5 {
            mix_into(&mut audio, 480, &mut out);
        }
        assert!(out.iter().all(|sample| *sample == 0.0));
    }

    #[test]
    fn ambient_beds_follow_the_scene_without_clicks() {
        let mut audio = silent_audio(true);
        audio.set_crossfade_seconds(0.1);
        audio
            .load_ambient(
                Ambient::Street,
                MusicSource::Bytes(sine_wav(220.0, 1.0, 48_000, 0.25)),
            )
            .unwrap();
        audio
            .load_ambient(
                Ambient::Interior,
                MusicSource::Bytes(sine_wav(330.0, 1.0, 48_000, 0.25)),
            )
            .unwrap();
        audio.set_ambient(Ambient::Street);
        for _ in 0..20 {
            let mut buffer = vec![0.0; 480 * 2];
            audio.mix(&mut buffer);
        }

        audio.set_ambient(Ambient::Interior);
        let mut transition = Vec::new();
        for _ in 0..12 {
            mix_into(&mut audio, 480, &mut transition);
        }
        assert!(rms(&transition) > 0.05, "the interior bed is audible");
        let click = max_step(&transition);
        assert!(click < 0.06, "ambient crossfade must not click, max step {click}");
        assert_eq!(audio.ambient(), Some(Ambient::Interior));
    }

    #[test]
    fn an_empty_mix_does_not_advance_the_director() {
        let mut audio = silent_audio(true);
        audio.start_dialogue(DialogueLine::new("hold").with_seconds(1.0));
        let before = audio
            .director
            .lock()
            .unwrap()
            .dialogue
            .as_ref()
            .unwrap()
            .remaining;

        let mut empty: [f32; 0] = [];
        assert_eq!(audio.mix(&mut empty), 0);

        let after = audio
            .director
            .lock()
            .unwrap()
            .dialogue
            .as_ref()
            .unwrap()
            .remaining;
        assert_eq!(before, after, "a zero-frame mix consumes no dialogue time");
    }
}
