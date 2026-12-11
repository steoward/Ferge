//! PTFX (particle effect dictionary) container parser and structured decoder.
//!
//! A `.ptfx` file is an RSC7 resource, so the outer container is decoded
//! exactly with [`RageImage::decode`]. The dictionary payload itself is *not*
//! decoded field-by-field: no unencrypted authentic `.ptfx` sample was
//! available while this parser was written (GTA V ships its effect
//! dictionaries inside AES-encrypted nested RPFs), so no record layout can be
//! claimed.
//!
//! # What is proven
//!
//! - The 16-byte RSC7 header and the DEFLATE body: handled by
//!   [`RageImage::decode`], shared with every other RAGE resource.
//! - Nothing else. In particular, no field offset, array header, record size
//!   or resource version of the PTFX dictionary is assumed here.
//!
//! # What is heuristic
//!
//! The parser explores the decompressed image and reports only what it can
//! justify:
//!
//! - **Name pool.** RAGE stores names as NUL-terminated ASCII strings. A
//!   candidate is accepted when it is 3..=64 bytes long, starts with an ASCII
//!   letter, ends with a letter or digit, contains only `[A-Za-z0-9_]`, has no
//!   doubled underscore, and either contains an underscore or is at least four
//!   characters long. PTFX names look like `ped_foot_dust` or `smoke`; short
//!   arbitrary ASCII runs are far more common in binary data than long ones.
//!   Binary chunks and over-long chunks are additionally searched for maximal
//!   name runs, so a length/pointer prefix byte does not hide an embedded name.
//! - **Name roles.** A recovered name is classified by tokens:
//!   [`PtfxChannel::from_rule_name`] recognises particle channel words
//!   (`lifetime`, `velocity`, `size`, `colour`, `emission`, `rotation` and
//!   common synonyms), names containing `emitter` are emitter names (this wins
//!   over channel words), and every other name opens an effect. This is a
//!   naming convention, not a decoded type tag.
//! - **Scalar keyframe runs.** An aligned sequence of `f32` pairs is reported
//!   when it has at least three pairs, the first time is zero (within `1e-3`),
//!   times are strictly increasing, bounded (at most 3600 s total, 600 s per
//!   step), and values are finite with `|v| <= 1e6`. This is the *shape* of a
//!   `(time, value)` curve; it is not proof that PTFX stores keyframes as
//!   interleaved pairs.
//! - **Vector keyframe runs.** A channel name that expects more than one
//!   component (velocity and size: 3, colour: 4) anchors a scan for
//!   `(time, v0..vN)` records in the window between that name and the next one.
//!   All four alignment phases are tried, and the accepted run cannot read past
//!   the window. The record shape is validated exactly like scalar runs. Scalar
//!   runs that overlap an accepted vector run are dropped so the same bytes are
//!   not reported twice. The component count comes from the rule name, not from
//!   the binary layout.
//! - **Hierarchy.** Names, runs and curves are merged in address order. A
//!   channel name opens a [`PtfxRule`] on the current emitter, an emitter name
//!   opens a [`PtfxEmitter`] on the current effect, and any other name opens a
//!   [`PtfxEffect`]. A rule holds at most one scalar run; further runs open new
//!   unnamed rules, and a vector curve replaces the scalar samples attached to
//!   its rule. The effect/emitter/rule nesting is therefore a convention of the
//!   data model, not decoded record nesting.
//!
//! Anything that does not pass these checks is left out rather than guessed.

use crate::rage::{RageError, RageImage};

/// Minimum length of a PTFX name candidate.
const MIN_NAME_LEN: usize = 3;
/// Maximum length of a PTFX name candidate.
const MAX_NAME_LEN: usize = 64;

/// A keyframe curve must start at time zero within this tolerance.
const KEYFRAME_TIME_EPSILON: f32 = 1e-3;
/// Largest accepted time stamp in a keyframe run, in seconds.
const KEYFRAME_MAX_TIME: f32 = 3600.0;
/// Largest accepted gap between two consecutive keyframe times, in seconds.
const KEYFRAME_MAX_STEP: f32 = 600.0;
/// Largest accepted absolute keyframe value.
const KEYFRAME_MAX_VALUE: f32 = 1.0e6;
/// Minimum number of records before a float sequence is reported as a run.
const KEYFRAME_MIN_PAIRS: usize = 3;
/// Upper bound on a single run, so pathological input stays bounded.
const KEYFRAME_MAX_PAIRS: usize = 4096;
/// Smallest accepted non-zero time or value magnitude.
///
/// Subnormal floats (below `f32::MIN_POSITIVE`, ~1.18e-38) are what a
/// byte-shifted read of ordinary keyframe data produces, and they are never
/// meaningful seconds, velocities or colours.
const KEYFRAME_MIN_MAGNITUDE: f32 = 1.0e-30;

/// Largest supported component count of a vector keyframe record.
const MAX_VECTOR_COMPONENTS: usize = 4;
/// How far past a channel name a vector run may start.
const CHANNEL_ANCHOR_WINDOW: usize = 1024;

/// Classifies one lower-case name token.
///
/// All keywords are located inside the token and the one occurring earliest
/// wins; a longer keyword wins a tie at the same position. This makes
/// `sizecolour` a size channel and `coloursize` a colour channel instead of
/// applying a fixed priority list.
fn channel_for_token(token: &str) -> Option<PtfxChannel> {
    const KEYWORDS: [(&str, PtfxChannel); 21] = [
        ("lifetime", PtfxChannel::Lifetime),
        ("life", PtfxChannel::Lifetime),
        ("lt", PtfxChannel::Lifetime),
        ("velocity", PtfxChannel::Velocity),
        ("speed", PtfxChannel::Velocity),
        ("vel", PtfxChannel::Velocity),
        ("emission", PtfxChannel::EmissionRate),
        ("emit", PtfxChannel::EmissionRate),
        ("rate", PtfxChannel::EmissionRate),
        ("spawn", PtfxChannel::EmissionRate),
        ("colour", PtfxChannel::Color),
        ("color", PtfxChannel::Color),
        ("tint", PtfxChannel::Color),
        ("col", PtfxChannel::Color),
        ("scale", PtfxChannel::Size),
        ("size", PtfxChannel::Size),
        ("scl", PtfxChannel::Size),
        ("rotation", PtfxChannel::Rotation),
        ("angle", PtfxChannel::Rotation),
        ("spin", PtfxChannel::Rotation),
        ("rot", PtfxChannel::Rotation),
    ];

    let mut best: Option<(usize, usize, PtfxChannel)> = None;
    for (keyword, channel) in KEYWORDS {
        let Some(position) = token.find(keyword) else {
            continue;
        };
        let better = match best {
            None => true,
            Some((best_position, best_length, _)) => {
                position < best_position
                    || (position == best_position && keyword.len() > best_length)
            }
        };
        if better {
            best = Some((position, keyword.len(), channel));
        }
    }
    best.map(|(_, _, channel)| channel)
}

/// Semantic particle channel a rule name refers to.
///
/// The mapping is derived from the rule name only; it is not a decoded type
/// tag of the PTFX dictionary.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PtfxChannel {
    /// Particle lifetime.
    Lifetime,
    /// Particle velocity.
    Velocity,
    /// Particle size / scale.
    Size,
    /// Particle colour.
    Color,
    /// Emission / spawn rate.
    EmissionRate,
    /// Particle rotation.
    Rotation,
    /// No channel word was recognised in the name.
    Unknown,
}

impl PtfxChannel {
    /// Every known channel, in declaration order.
    pub const KNOWN: [PtfxChannel; 6] = [
        PtfxChannel::Lifetime,
        PtfxChannel::Velocity,
        PtfxChannel::Size,
        PtfxChannel::Color,
        PtfxChannel::EmissionRate,
        PtfxChannel::Rotation,
    ];

    /// Classifies a rule name by its `_`-separated tokens.
    ///
    /// Matching is case-insensitive and token based, so `Velocity_X`,
    /// `emission_rate` and `colour` are recognised while `ped_foot_dust`
    /// stays [`PtfxChannel::Unknown`].
    pub fn from_rule_name(name: &str) -> Self {
        for token in name.split(|c: char| !c.is_ascii_alphanumeric()) {
            if let Some(channel) = channel_for_token(&token.to_ascii_lowercase()) {
                return channel;
            }
        }
        Self::Unknown
    }

    /// Stable lower-case name of the channel.
    pub fn as_str(self) -> &'static str {
        match self {
            PtfxChannel::Lifetime => "lifetime",
            PtfxChannel::Velocity => "velocity",
            PtfxChannel::Size => "size",
            PtfxChannel::Color => "color",
            PtfxChannel::EmissionRate => "emission_rate",
            PtfxChannel::Rotation => "rotation",
            PtfxChannel::Unknown => "unknown",
        }
    }

    /// Number of `f32` components a keyframe of this channel is expected to
    /// carry. Zero means the channel is unknown.
    pub fn preferred_components(self) -> usize {
        match self {
            PtfxChannel::Velocity | PtfxChannel::Size => 3,
            PtfxChannel::Color => 4,
            PtfxChannel::Lifetime | PtfxChannel::EmissionRate | PtfxChannel::Rotation => 1,
            PtfxChannel::Unknown => 0,
        }
    }

    /// True for every channel except [`PtfxChannel::Unknown`].
    pub fn is_known(self) -> bool {
        self != PtfxChannel::Unknown
    }
}

/// Role a recovered name plays in the effect hierarchy.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PtfxNameKind {
    /// A name that opens a new effect.
    Effect,
    /// A name that opens a new emitter.
    Emitter,
    /// A name that opens a rule for the given channel.
    Rule(PtfxChannel),
}

/// Classifies a recovered name by naming convention.
///
/// An emitter marker wins over channel words, so `velocity_emitter` opens an
/// emitter rather than a rule. Otherwise channel words win and everything else
/// is treated as an effect name. See the module documentation for the limits.
pub fn classify_ptfx_name(name: &str) -> PtfxNameKind {
    if is_emitter_name(name) {
        return PtfxNameKind::Emitter;
    }
    let channel = PtfxChannel::from_rule_name(name);
    if channel.is_known() {
        return PtfxNameKind::Rule(channel);
    }
    PtfxNameKind::Effect
}

/// True when a name looks like an emitter name.
fn is_emitter_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.contains("emitter") || lower.ends_with("_em")
}

/// A single `(time, value)` sample recovered from a keyframe-like float run.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PtfxKeyframe {
    /// Time stamp of the sample, in seconds.
    pub time: f32,
    /// Sampled value. Its meaning depends on the rule that owns it.
    pub value: f32,
}

/// One `(time, v0..vN)` record of a vector keyframe run.
#[derive(Debug, Clone, PartialEq)]
pub struct PtfxVectorKeyframe {
    /// Time stamp of the record, in seconds.
    pub time: f32,
    /// Values of the record. The length equals [`PtfxCurve::components`].
    pub values: Vec<f32>,
}

/// A multi-component keyframe curve anchored to a channel name.
#[derive(Debug, Clone, PartialEq)]
pub struct PtfxCurve {
    /// Channel the owning rule name refers to.
    pub channel: PtfxChannel,
    /// Number of value components per keyframe (1..=4).
    pub components: u8,
    /// Decoded records, in time order.
    pub keyframes: Vec<PtfxVectorKeyframe>,
}

impl PtfxCurve {
    /// Number of records in the curve.
    pub fn record_count(&self) -> usize {
        self.keyframes.len()
    }

    /// Number of image bytes the curve occupies when stored as
    /// `(time, values...)` records. Saturates instead of overflowing for
    /// hand-built curves that violate the decoder's component/record limits.
    pub fn byte_len(&self) -> usize {
        self.keyframes
            .len()
            .saturating_mul(1 + self.components as usize)
            .saturating_mul(4)
    }
}

/// A particle effect recovered from a PTFX image.
///
/// `name` is `None` when only keyframe data was recovered before any name.
#[derive(Debug, Clone, PartialEq)]
pub struct PtfxEffect {
    /// Effect name, when one could be recovered.
    pub name: Option<String>,
    /// Emitters grouped under this effect.
    pub emitters: Vec<PtfxEmitter>,
}

impl PtfxEffect {
    /// Names of the emitters that carry a recovered name.
    pub fn emitter_names(&self) -> Vec<&str> {
        self.emitters
            .iter()
            .filter_map(|emitter| emitter.name.as_deref())
            .collect()
    }

    /// Total number of rules under every emitter.
    pub fn rule_count(&self) -> usize {
        self.emitters.iter().map(|emitter| emitter.rules.len()).sum()
    }
}

/// An emitter grouped under a [`PtfxEffect`].
#[derive(Debug, Clone, PartialEq)]
pub struct PtfxEmitter {
    /// Emitter name, when one could be recovered.
    pub name: Option<String>,
    /// Rules grouped under this emitter.
    pub rules: Vec<PtfxRule>,
}

impl PtfxEmitter {
    /// Names of the rules that carry a recovered name.
    pub fn rule_names(&self) -> Vec<&str> {
        self.rules
            .iter()
            .filter_map(|rule| rule.name.as_deref())
            .collect()
    }
}

/// A rule grouped under a [`PtfxEmitter`].
#[derive(Debug, Clone, PartialEq)]
pub struct PtfxRule {
    /// Rule name, when one could be recovered.
    pub name: Option<String>,
    /// Scalar keyframe samples recovered for this rule.
    ///
    /// At most one run is stored per rule, so the times are strictly
    /// increasing and the first time is zero within `1e-3`. A vector curve
    /// replaces these samples only when their byte ranges overlap.
    pub keyframes: Vec<PtfxKeyframe>,
    /// Multi-component curves recovered for this rule.
    pub curves: Vec<PtfxCurve>,
}

impl PtfxRule {
    /// Channel of this rule, taken from its name or from its first curve.
    pub fn channel(&self) -> PtfxChannel {
        let from_name = self
            .name
            .as_deref()
            .map(PtfxChannel::from_rule_name)
            .unwrap_or(PtfxChannel::Unknown);
        if from_name.is_known() {
            from_name
        } else {
            self.curves
                .first()
                .map(|curve| curve.channel)
                .unwrap_or(PtfxChannel::Unknown)
        }
    }

    /// First curve decoded for `channel`.
    pub fn curve(&self, channel: PtfxChannel) -> Option<&PtfxCurve> {
        self.curves.iter().find(|curve| curve.channel == channel)
    }
}

/// A PTFX dictionary recovered from an RSC7 image.
#[derive(Debug, Clone, PartialEq)]
pub struct PtfxDictionary {
    /// The RSC7 resource version field. It is exposed verbatim and not
    /// interpreted, because the PTFX resource version could not be confirmed
    /// without a sample.
    pub version: u32,
    /// Effect candidates in image order. The hierarchy below each effect is
    /// best-effort, see the module documentation.
    pub effects: Vec<PtfxEffect>,
}

impl PtfxDictionary {
    /// Decodes an RSC7 container and explores the resulting image.
    ///
    /// Only the outer container is validated. An image that yields no names
    /// and no keyframe runs parses successfully into an empty dictionary,
    /// which honestly represents "nothing could be structurally validated".
    pub fn parse(bytes: &[u8]) -> Result<PtfxDictionary, PtfxError> {
        let image = RageImage::decode(bytes)?;
        Ok(Self::from_image(&image))
    }

    /// Explores an already decoded RAGE image.
    pub fn from_image(image: &RageImage) -> Self {
        let names = scan_names_with_offsets(&image.image);
        // Scalar runs are scanned first so curve anchoring can prefer an
        // alignment hypothesis that does not reinterpret their bytes.
        let scalar_runs = scan_keyframe_runs_with_offsets(&image.image);
        let scalar_ranges: Vec<(usize, usize)> = scalar_runs
            .iter()
            .map(|(offset, run)| (*offset, run.len().saturating_mul(8)))
            .collect();
        let curves = dedup_curves(decode_channel_curves(
            &image.image,
            &names,
            &scalar_ranges,
        ));
        let claimed: Vec<(usize, usize)> = curves
            .iter()
            .map(|(offset, curve)| (*offset, curve.byte_len()))
            .collect();
        let runs = scalar_runs
            .into_iter()
            .filter(|(offset, run)| {
                !overlaps_any(*offset, run.len().saturating_mul(8), &claimed)
            })
            .collect();
        Self {
            version: image.header.version,
            effects: assemble_effects(names, runs, curves),
        }
    }

    /// Names of the recovered effect candidates, in image order.
    ///
    /// A recovered name may actually have been an emitter or rule name; see
    /// the module documentation.
    pub fn effect_names(&self) -> Vec<&str> {
        self.effects
            .iter()
            .filter_map(|effect| effect.name.as_deref())
            .collect()
    }

    /// Every multi-component curve recovered in the dictionary.
    pub fn curves(&self) -> Vec<&PtfxCurve> {
        self.effects
            .iter()
            .flat_map(|effect| &effect.emitters)
            .flat_map(|emitter| &emitter.rules)
            .flat_map(|rule| &rule.curves)
            .collect()
    }

    /// Every rule recovered in the dictionary.
    pub fn rules(&self) -> Vec<&PtfxRule> {
        self.effects
            .iter()
            .flat_map(|effect| &effect.emitters)
            .flat_map(|emitter| &emitter.rules)
            .collect()
    }
}

/// Errors produced while opening a PTFX resource.
#[derive(Debug)]
pub enum PtfxError {
    /// The outer RSC7 container could not be decoded.
    Rage(RageError),
}

impl From<RageError> for PtfxError {
    fn from(error: RageError) -> Self {
        PtfxError::Rage(error)
    }
}

impl std::fmt::Display for PtfxError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            PtfxError::Rage(error) => write!(f, "PTFX resource error: {error}"),
        }
    }
}

impl std::error::Error for PtfxError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            PtfxError::Rage(error) => Some(error),
        }
    }
}

/// Scans a memory image for NUL-terminated strings that look like PTFX names.
///
/// This is a heuristic, not a decoded name-pool table: it accepts 3..=64 byte
/// runs of `[A-Za-z0-9_]` that start with a letter, end with a letter or digit,
/// contain no doubled underscore, and either contain an underscore or are at
/// least four characters long. See the module documentation for the rationale.
pub fn scan_ptfx_name_pool(bytes: &[u8]) -> Vec<String> {
    scan_names_with_offsets(bytes)
        .into_iter()
        .map(|(_, name)| name)
        .collect()
}

/// Detects keyframe-like `(time, value)` float runs in a memory image.
///
/// This is a heuristic: a run needs at least three aligned `f32` pairs,
/// starting at time zero (within `1e-3`), with strictly increasing, bounded
/// times and finite, bounded values. It is not a decoded keyframe array.
pub fn detect_keyframe_runs(bytes: &[u8]) -> Vec<Vec<PtfxKeyframe>> {
    scan_keyframe_runs_with_offsets(bytes)
        .into_iter()
        .map(|(_, run)| run)
        .collect()
}

/// Detects keyframe-like `(time, v0..vN)` float runs with `components` values
/// per record.
///
/// Returns nothing for a component count outside `1..=4`. Records are
/// validated like scalar runs: at least three, starting at time zero, strictly
/// increasing bounded times, finite bounded values. Truncated trailing records
/// are ignored.
pub fn detect_vector_keyframe_runs(
    bytes: &[u8],
    components: usize,
) -> Vec<Vec<PtfxVectorKeyframe>> {
    let mut out = Vec::new();
    let record_size = vector_record_size(components);
    if record_size == 0 {
        return out;
    }
    let mut offset = 0usize;
    while offset + record_size <= bytes.len() {
        if let Some(run) = vector_run_at(bytes, offset, components, bytes.len()) {
            offset += run.len() * record_size;
            out.push(run);
        } else {
            offset += 4;
        }
    }
    out
}

/// Byte size of one vector record, or zero when `components` is unsupported.
fn vector_record_size(components: usize) -> usize {
    if (1..=MAX_VECTOR_COMPONENTS).contains(&components) {
        (components + 1) * 4
    } else {
        0
    }
}

/// Accepts a byte run as a PTFX name candidate.
fn is_ptfx_name(candidate: &[u8]) -> bool {
    if !(MIN_NAME_LEN..=MAX_NAME_LEN).contains(&candidate.len()) {
        return false;
    }
    let first = candidate[0];
    let last = candidate[candidate.len() - 1];
    if !first.is_ascii_alphabetic() || last == b'_' {
        return false;
    }
    let mut previous = 0u8;
    for &byte in candidate {
        if !(byte.is_ascii_alphanumeric() || byte == b'_') {
            return false;
        }
        if byte == b'_' && previous == b'_' {
            return false;
        }
        previous = byte;
    }
    // Underscored names are self-evidently identifiers; without one, demand a
    // little more length so accidental binary ASCII runs are less likely.
    candidate.contains(&b'_') || candidate.len() >= 4
}

/// Scans for name candidates, keeping their offset in the image.
///
/// Each NUL-delimited chunk is first tested as a whole. When the chunk is
/// binary (contains a non-printable byte) or longer than [`MAX_NAME_LEN`], its
/// maximal `[A-Za-z0-9_]` runs are tested individually so a length/pointer
/// prefix byte or an over-long blob cannot hide an embedded name.
fn scan_names_with_offsets(bytes: &[u8]) -> Vec<(usize, String)> {
    let mut out = Vec::new();
    let mut cursor = 0usize;
    while cursor < bytes.len() {
        let rest = &bytes[cursor..];
        let Some(end) = rest.iter().position(|&byte| byte == 0) else {
            break;
        };
        let chunk = &rest[..end];
        if is_ptfx_name(chunk) {
            if let Ok(name) = std::str::from_utf8(chunk) {
                out.push((cursor, name.to_owned()));
            }
        } else if chunk.len() > MAX_NAME_LEN
            || chunk.iter().any(|byte| !(0x20..=0x7E).contains(byte))
        {
            scan_name_runs(chunk, cursor, &mut out);
        }
        cursor += end + 1;
    }
    out
}

/// True for bytes that may appear inside a PTFX name.
fn is_name_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_'
}

/// Tests the maximal name runs of one NUL-delimited chunk.
fn scan_name_runs(chunk: &[u8], base_offset: usize, out: &mut Vec<(usize, String)>) {
    let mut cursor = 0usize;
    while cursor < chunk.len() {
        if !is_name_byte(chunk[cursor]) {
            cursor += 1;
            continue;
        }
        let start = cursor;
        while cursor < chunk.len() && is_name_byte(chunk[cursor]) {
            cursor += 1;
        }
        let run = &chunk[start..cursor];
        if run.len() < MIN_NAME_LEN {
            continue;
        }
        if run.len() <= MAX_NAME_LEN {
            if is_ptfx_name(run) {
                if let Ok(name) = std::str::from_utf8(run) {
                    out.push((base_offset + start, name.to_owned()));
                }
            }
            continue;
        }
        // Longest suffix first: the tail of an over-long run is the most
        // likely name, and shorter suffixes are more likely to be noise.
        //
        // The run is already known to consist of name bytes, so the only
        // rejection reasons left are a doubled underscore, a leading
        // non-letter, a trailing underscore and the short-name rule. A valid
        // suffix must start after the *last* doubled underscore, which prunes
        // nearly every suffix without rescanning the run for each length.
        let min_start = run
            .windows(2)
            .rposition(|pair| pair[0] == b'_' && pair[1] == b'_')
            .map(|position| position + 1)
            .unwrap_or(0);
        let mut suffix_start = run.len().saturating_sub(MAX_NAME_LEN).max(min_start);
        while suffix_start + MIN_NAME_LEN <= run.len() {
            let suffix = &run[suffix_start..];
            let last = suffix[suffix.len() - 1];
            if suffix[0].is_ascii_alphabetic()
                && last != b'_'
                && (suffix.len() >= 4 || suffix.contains(&b'_'))
            {
                if let Ok(name) = std::str::from_utf8(suffix) {
                    out.push((base_offset + start + suffix_start, name.to_owned()));
                }
                break;
            }
            suffix_start += 1;
        }
    }
}

/// Reads a little-endian `f32` at `offset`.
fn f32_at(bytes: &[u8], offset: usize) -> Option<f32> {
    let end = offset.checked_add(4)?;
    let raw = bytes.get(offset..end)?;
    Some(f32::from_le_bytes([raw[0], raw[1], raw[2], raw[3]]))
}

/// True when a float is meaningful keyframe data: exactly zero or a magnitude
/// of at least [`KEYFRAME_MIN_MAGNITUDE`]. The floor sits far above the
/// subnormal range, so byte-shifted garbage is rejected while any physically
/// meaningful second, velocity or colour survives.
fn is_meaningful(value: f32) -> bool {
    value == 0.0 || value.abs() >= KEYFRAME_MIN_MAGNITUDE
}

/// True when a float pair could be part of a keyframe curve.
fn is_plausible_keyframe(time: f32, value: f32) -> bool {
    time.is_finite()
        && value.is_finite()
        && is_meaningful(time)
        && is_meaningful(value)
        && (0.0..=KEYFRAME_MAX_TIME).contains(&time)
        && value.abs() <= KEYFRAME_MAX_VALUE
}

/// True when `time` continues a run whose last time is `previous`.
fn continues_run(time: f32, previous: f32) -> bool {
    time > previous && time - previous <= KEYFRAME_MAX_STEP
}

/// Attempts to read a keyframe run starting at `start`.
///
/// The start offset is 4-byte aligned by construction (the caller steps by
/// four), and the first pair must have a time of zero within tolerance.
fn keyframe_run_at(bytes: &[u8], start: usize) -> Option<Vec<PtfxKeyframe>> {
    let first_time = f32_at(bytes, start)?;
    if !(0.0..=KEYFRAME_TIME_EPSILON).contains(&first_time) {
        return None;
    }

    let mut run: Vec<PtfxKeyframe> = Vec::new();
    let mut offset = start;
    while offset
        .checked_add(8)
        .is_some_and(|record_end| record_end <= bytes.len())
        && run.len() < KEYFRAME_MAX_PAIRS
    {
        let (Some(time), Some(value)) = (
            f32_at(bytes, offset),
            offset
                .checked_add(4)
                .and_then(|value_offset| f32_at(bytes, value_offset)),
        ) else {
            break;
        };
        if !is_plausible_keyframe(time, value) {
            break;
        }
        if let Some(previous) = run.last() {
            if !continues_run(time, previous.time) {
                break;
            }
        }
        run.push(PtfxKeyframe { time, value });
        offset += 8;
    }

    (run.len() >= KEYFRAME_MIN_PAIRS).then_some(run)
}

/// Scans for keyframe runs, keeping their offset in the image.
fn scan_keyframe_runs_with_offsets(bytes: &[u8]) -> Vec<(usize, Vec<PtfxKeyframe>)> {
    let mut out = Vec::new();
    let mut offset = 0usize;
    while offset
        .checked_add(8)
        .is_some_and(|record_end| record_end <= bytes.len())
    {
        if let Some(run) = keyframe_run_at(bytes, offset) {
            let run_len = run.len().saturating_mul(8);
            out.push((offset, run));
            offset = offset.saturating_add(run_len);
        } else {
            offset = offset.saturating_add(4);
        }
    }
    out
}

/// Attempts to read a `(time, v0..vN)` run starting at `start`.
///
/// The run never reads at or beyond `end`, so an anchored scan cannot consume
/// bytes that belong to a following name or structure.
fn vector_run_at(
    bytes: &[u8],
    start: usize,
    components: usize,
    end: usize,
) -> Option<Vec<PtfxVectorKeyframe>> {
    let record_size = vector_record_size(components);
    if record_size == 0 {
        return None;
    }
    let end = end.min(bytes.len());
    if start.checked_add(record_size)? > end {
        return None;
    }
    let first_time = f32_at(bytes, start)?;
    if !(0.0..=KEYFRAME_TIME_EPSILON).contains(&first_time) || !is_meaningful(first_time) {
        return None;
    }

    let mut run: Vec<PtfxVectorKeyframe> = Vec::new();
    let mut offset = start;
    while offset
        .checked_add(record_size)
        .is_some_and(|record_end| record_end <= end)
        && run.len() < KEYFRAME_MAX_PAIRS
    {
        let Some(time) = f32_at(bytes, offset) else {
            break;
        };
        if !time.is_finite() || !(0.0..=KEYFRAME_MAX_TIME).contains(&time) || !is_meaningful(time) {
            break;
        }
        if let Some(previous) = run.last() {
            if !continues_run(time, previous.time) {
                break;
            }
        }

        let mut values = Vec::with_capacity(components);
        let mut valid = true;
        for component in 0..components {
            let Some(value_offset) = offset.checked_add(4 + component * 4) else {
                valid = false;
                break;
            };
            let Some(value) = f32_at(bytes, value_offset) else {
                valid = false;
                break;
            };
            if !value.is_finite() || value.abs() > KEYFRAME_MAX_VALUE || !is_meaningful(value) {
                valid = false;
                break;
            }
            values.push(value);
        }
        if !valid {
            break;
        }

        run.push(PtfxVectorKeyframe { time, values });
        offset += record_size;
    }

    (run.len() >= KEYFRAME_MIN_PAIRS).then_some(run)
}

/// True when `[start, start + len)` overlaps any of `ranges`.
fn overlaps_any(start: usize, len: usize, ranges: &[(usize, usize)]) -> bool {
    let end = start.saturating_add(len);
    ranges.iter().any(|(other_start, other_len)| {
        start < other_start.saturating_add(*other_len) && *other_start < end
    })
}

/// True when a detected scalar run is stronger evidence than the anchored
/// vector candidate at `[start, start + len)`.
///
/// The scalar scan steps by four bytes, so it also fires *inside* a genuine
/// vector record. Start order alone cannot tell the two layouts apart: a
/// genuine curve can be preceded by a scalar run that starts four bytes inside
/// it, and a false candidate can be followed by one that starts four bytes
/// inside it too. What separates them is where the scalar run ends relative to
/// the candidate:
///
/// - A run that starts at or before the candidate and shares more than one
///   vector record with it is a collision (the original rule): the candidate
///   reinterprets scalar data that began earlier.
/// - A run that starts inside the candidate but is fully swallowed by it means
///   the candidate stitches a genuine scalar block to bytes the scalar scanner
///   rejected: the candidate's tail is at a different alignment than its head,
///   so it is the splice, and it is demoted.
/// - A run that starts inside and extends past the candidate's end is the
///   normal artifact of scanning across a genuine curve (the scanner starts
///   mid-record and keeps reading vector data past the curve), so it is not
///   evidence against the candidate. In the anchored-curve fixture the run is
///   even longer than the candidate; in the mirrored layout it is shorter and
///   contained.
///
/// A short hit (at most one record) is never a collision.
fn scalar_run_demotes(
    start: usize,
    len: usize,
    record_size: usize,
    scalar_ranges: &[(usize, usize)],
) -> bool {
    let end = start.saturating_add(len);
    scalar_ranges.iter().any(|(scalar_start, scalar_len)| {
        let scalar_end = scalar_start.saturating_add(*scalar_len);
        let overlap = end
            .min(scalar_end)
            .saturating_sub(start.max(*scalar_start));
        if overlap <= record_size {
            return false;
        }
        *scalar_start <= start || scalar_end <= end
    })
}

/// Drops curves that overlap an earlier accepted curve.
///
/// Anchored windows are disjoint by construction, so this only guards
/// against future changes to the anchoring rule.
fn dedup_curves(curves: Vec<(usize, PtfxCurve)>) -> Vec<(usize, PtfxCurve)> {
    let mut accepted: Vec<(usize, PtfxCurve)> = Vec::new();
    let mut claimed: Vec<(usize, usize)> = Vec::new();
    for (offset, curve) in curves {
        let len = curve.byte_len();
        if overlaps_any(offset, len, &claimed) {
            continue;
        }
        claimed.push((offset, len));
        accepted.push((offset, curve));
    }
    accepted
}

/// Anchors vector keyframe scans at channel names recovered from the image.
///
/// Only channels that expect more than one component are scanned; the search
/// is bounded by the next recovered name (or [`CHANNEL_ANCHOR_WINDOW`]) and
/// the accepted run cannot read past that bound either. All four alignment
/// phases are tried, because records may be packed directly behind the name's
/// NUL terminator without padding.
///
/// A phase is an alignment hypothesis, not a priority. `scalar_ranges` are the
/// byte ranges of the independently detected scalar runs: a candidate that
/// reinterprets one of them (see [`scalar_run_demotes`]) ranks below every
/// candidate that does not. Ties keep the earliest offset.
fn decode_channel_curves(
    bytes: &[u8],
    names: &[(usize, String)],
    scalar_ranges: &[(usize, usize)],
) -> Vec<(usize, PtfxCurve)> {
    let mut out = Vec::new();
    for (index, (offset, name)) in names.iter().enumerate() {
        // Emitter names win over channel words during assembly, so they must
        // not anchor a curve here either.
        let PtfxNameKind::Rule(channel) = classify_ptfx_name(name) else {
            continue;
        };
        let components = channel.preferred_components();
        if components < 2 {
            continue;
        }
        let name_end = offset
            .saturating_add(name.len())
            .saturating_add(1);
        let next_name = names
            .get(index + 1)
            .map(|(next, _)| *next)
            .unwrap_or(bytes.len());
        let window_end = next_name
            .min(name_end.saturating_add(CHANNEL_ANCHOR_WINDOW))
            .min(bytes.len());
        let record_size = vector_record_size(components);
        if record_size == 0 {
            continue;
        }

        // Rank every phase's first run by (collides with a scalar run, offset):
        // the earliest run that does not reinterpret scalar data wins. Within a
        // phase a colliding run is skipped by four bytes (not by its length, so
        // a candidate nested inside it is still reachable) and the first clean
        // run of a phase is the best it can offer. A colliding run is only
        // accepted when no phase yields a clean one.
        let mut found: Option<(usize, Vec<PtfxVectorKeyframe>)> = None;
        let mut found_collides = false;
        for phase in 0..4 {
            let mut cursor = name_end.saturating_add(phase);
            while cursor
                .checked_add(record_size)
                .is_some_and(|record_end| record_end <= window_end)
            {
                let Some(keyframes) = vector_run_at(bytes, cursor, components, window_end) else {
                    cursor = cursor.saturating_add(4);
                    continue;
                };
                let len = keyframes.len().saturating_mul(record_size);
                let collides = scalar_run_demotes(cursor, len, record_size, scalar_ranges);
                let better = match &found {
                    None => true,
                    Some((best, _)) => (collides, cursor) < (found_collides, *best),
                };
                if better {
                    found = Some((cursor, keyframes));
                    found_collides = collides;
                }
                if !collides {
                    break;
                }
                cursor = cursor.saturating_add(4);
            }
        }

        if let Some((cursor, keyframes)) = found {
            out.push((
                cursor,
                PtfxCurve {
                    channel,
                    components: components as u8,
                    keyframes,
                },
            ));
        }
    }
    out
}

/// Ensures at least one effect exists and returns its index.
fn ensure_effect(effects: &mut Vec<PtfxEffect>) -> usize {
    if effects.is_empty() {
        effects.push(PtfxEffect {
            name: None,
            emitters: Vec::new(),
        });
    }
    effects.len() - 1
}

/// Ensures `effect` has at least one emitter and returns its index.
fn ensure_emitter(effects: &mut [PtfxEffect], effect: usize) -> usize {
    if effects[effect].emitters.is_empty() {
        effects[effect].emitters.push(PtfxEmitter {
            name: None,
            rules: Vec::new(),
        });
    }
    effects[effect].emitters.len() - 1
}

/// Pushes a rule under `effect`/`emitter`.
fn push_rule(
    effects: &mut [PtfxEffect],
    effect: usize,
    emitter: usize,
    name: Option<String>,
    keyframes: Vec<PtfxKeyframe>,
    curves: Vec<PtfxCurve>,
) -> (usize, usize, usize) {
    effects[effect].emitters[emitter].rules.push(PtfxRule {
        name,
        keyframes,
        curves,
    });
    (effect, emitter, effects[effect].emitters[emitter].rules.len() - 1)
}

/// Merges names, scalar runs and vector curves in address order.
///
/// Each name opens the structure its naming convention suggests
/// ([`classify_ptfx_name`]). A scalar run is attached to the pending rule only
/// while that rule is still empty; otherwise it opens a new rule which becomes
/// pending, so one rule never holds two runs whose time restarts at zero. A
/// vector curve attaches to the pending rule and replaces scalar samples only
/// when their byte range overlaps the curve, so a disjoint run is preserved.
/// Runs before the first name are kept under an unnamed effect. This grouping
/// is a convenience, not decoded nesting.
fn assemble_effects(
    names: Vec<(usize, String)>,
    runs: Vec<(usize, Vec<PtfxKeyframe>)>,
    curves: Vec<(usize, PtfxCurve)>,
) -> Vec<PtfxEffect> {
    let mut effects: Vec<PtfxEffect> = Vec::new();
    let mut name_index = 0usize;
    let mut run_index = 0usize;
    let mut curve_index = 0usize;
    let mut pending: Option<(usize, usize, usize)> = None;
    // Byte range of the scalar run stored in the pending rule, if any.
    let mut pending_scalar: Option<(usize, usize)> = None;

    while name_index < names.len() || run_index < runs.len() || curve_index < curves.len() {
        let name_offset = names.get(name_index).map(|(offset, _)| *offset);
        let run_offset = runs.get(run_index).map(|(offset, _)| *offset);
        let curve_offset = curves.get(curve_index).map(|(offset, _)| *offset);

        let next = earliest_offset(name_offset, run_offset, curve_offset);
        match next {
            Some(0) => {
                let (_, name) = names[name_index].clone();
                match classify_ptfx_name(&name) {
                    PtfxNameKind::Rule(_) => {
                        let effect = ensure_effect(&mut effects);
                        let emitter = ensure_emitter(&mut effects, effect);
                        pending = Some(push_rule(
                            &mut effects,
                            effect,
                            emitter,
                            Some(name),
                            Vec::new(),
                            Vec::new(),
                        ));
                    }
                    PtfxNameKind::Emitter => {
                        let effect = ensure_effect(&mut effects);
                        effects[effect].emitters.push(PtfxEmitter {
                            name: Some(name),
                            rules: Vec::new(),
                        });
                        pending = None;
                    }
                    PtfxNameKind::Effect => {
                        effects.push(PtfxEffect {
                            name: Some(name),
                            emitters: Vec::new(),
                        });
                        pending = None;
                    }
                }
                pending_scalar = None;
                name_index += 1;
            }
            Some(1) => {
                let (run_offset, keyframes) = runs[run_index].clone();
                let run_len = keyframes.len().saturating_mul(8);
                let reusable = pending.filter(|&(effect, emitter, rule)| {
                    let target = &effects[effect].emitters[emitter].rules[rule];
                    target.keyframes.is_empty() && target.curves.is_empty()
                });
                match reusable {
                    Some((effect, emitter, rule)) => {
                        effects[effect].emitters[emitter].rules[rule].keyframes = keyframes;
                        pending_scalar = Some((run_offset, run_len));
                    }
                    None => {
                        let effect = ensure_effect(&mut effects);
                        let emitter = ensure_emitter(&mut effects, effect);
                        // The new rule becomes pending so a following curve is
                        // attributed to it, not to a stale earlier rule.
                        pending = Some(push_rule(
                            &mut effects,
                            effect,
                            emitter,
                            None,
                            keyframes,
                            Vec::new(),
                        ));
                        pending_scalar = Some((run_offset, run_len));
                    }
                }
                run_index += 1;
            }
            Some(2) => {
                let (curve_offset, curve) = curves[curve_index].clone();
                let curve_len = curve.byte_len();
                match pending {
                    Some((effect, emitter, rule)) => {
                        let overlaps = pending_scalar
                            .map(|(start, len)| {
                                overlaps_any(start, len, &[(curve_offset, curve_len)])
                            })
                            .unwrap_or(false);
                        let target = &mut effects[effect].emitters[emitter].rules[rule];
                        if overlaps {
                            // Only scalar samples that interpret the same bytes
                            // are replaced; disjoint runs are kept.
                            target.keyframes.clear();
                        }
                        target.curves.push(curve);
                        pending = None;
                        pending_scalar = None;
                    }
                    None => {
                        let effect = ensure_effect(&mut effects);
                        let emitter = ensure_emitter(&mut effects, effect);
                        push_rule(
                            &mut effects,
                            effect,
                            emitter,
                            None,
                            Vec::new(),
                            vec![curve],
                        );
                    }
                }
                curve_index += 1;
            }
            _ => break,
        }
    }

    effects
}

/// Index (0 = name, 1 = scalar run, 2 = curve) of the earliest offset.
///
/// Ties are resolved in favour of names, then runs, then curves so the
/// assembly is deterministic.
fn earliest_offset(
    name: Option<usize>,
    run: Option<usize>,
    curve: Option<usize>,
) -> Option<usize> {
    let mut best: Option<(usize, usize)> = None;
    for (kind, offset) in [(0usize, name), (1, run), (2, curve)] {
        let Some(offset) = offset else { continue };
        if best.map(|(_, best_offset)| offset < best_offset).unwrap_or(true) {
            best = Some((kind, offset));
        }
    }
    best.map(|(kind, _)| kind)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Aligns `offset` up to the next 4-byte boundary.
    fn align4(offset: usize) -> usize {
        offset.div_ceil(4) * 4
    }

    fn push_name(bytes: &mut Vec<u8>, name: &str) {
        bytes.extend_from_slice(name.as_bytes());
        bytes.push(0);
    }

    fn push_pairs(bytes: &mut Vec<u8>, pairs: &[(f32, f32)]) {
        for &(time, value) in pairs {
            bytes.extend_from_slice(&time.to_le_bytes());
            bytes.extend_from_slice(&value.to_le_bytes());
        }
    }

    fn push_vector_records(bytes: &mut Vec<u8>, records: &[(f32, &[f32])]) {
        for &(time, values) in records {
            bytes.extend_from_slice(&time.to_le_bytes());
            for value in values {
                bytes.extend_from_slice(&value.to_le_bytes());
            }
        }
    }

    fn synthetic_image(image: Vec<u8>) -> RageImage {
        RageImage {
            header: crate::rage::RageHeader {
                magic: crate::rage::RSC7_MAGIC,
                version: 7,
                system_flags: 0,
                graphics_flags: 0,
            },
            image,
        }
    }

    fn kf(time: f32, value: f32) -> PtfxKeyframe {
        PtfxKeyframe { time, value }
    }

    fn velocity_curve() -> PtfxCurve {
        PtfxCurve {
            channel: PtfxChannel::Velocity,
            components: 3,
            keyframes: vec![
                PtfxVectorKeyframe {
                    time: 0.0,
                    values: vec![0.0, 1.0, 0.0],
                },
                PtfxVectorKeyframe {
                    time: 0.5,
                    values: vec![0.0, 2.0, 0.0],
                },
                PtfxVectorKeyframe {
                    time: 1.0,
                    values: vec![0.0, 3.0, 0.0],
                },
            ],
        }
    }

    fn velocity_records() -> Vec<(f32, &'static [f32])> {
        vec![
            (0.0, &[0.0, 1.0, 0.0][..]),
            (0.5, &[0.0, 2.0, 0.0][..]),
            (1.0, &[0.0, 3.0, 0.0][..]),
        ]
    }

    #[test]
    fn name_pool_scan_recovers_ptfx_style_names() {
        let mut bytes = Vec::new();
        push_name(&mut bytes, "ped_foot_dust");
        push_name(&mut bytes, "smoke");
        push_name(&mut bytes, "life");
        bytes.extend_from_slice(&[0xFF, 0x01, 0x00, 0x02]);

        assert_eq!(
            scan_ptfx_name_pool(&bytes),
            vec!["ped_foot_dust", "smoke", "life"]
        );
    }

    #[test]
    fn name_pool_scan_rejects_non_identifier_runs() {
        let mut bytes = Vec::new();
        push_name(&mut bytes, "hello world");
        push_name(&mut bytes, "9lives");
        push_name(&mut bytes, "ab");
        push_name(&mut bytes, "trailing_");
        push_name(&mut bytes, "double__underscore");
        push_name(&mut bytes, "abc");

        assert!(scan_ptfx_name_pool(&bytes).is_empty());
    }

    #[test]
    fn name_pool_scan_handles_invalid_utf8_and_missing_terminator() {
        let mut bytes = Vec::new();
        push_name(&mut bytes, "smoke");
        bytes.extend_from_slice(&[0xC3, 0x28, 0x00]); // invalid UTF-8 run
        bytes.extend_from_slice(b"tail_without_nul");

        assert_eq!(scan_ptfx_name_pool(&bytes), vec!["smoke"]);
    }

    #[test]
    fn channel_classification_covers_every_known_channel() {
        let cases = [
            ("Lifetime", PtfxChannel::Lifetime),
            ("life_time", PtfxChannel::Lifetime),
            ("velocity_curve", PtfxChannel::Velocity),
            ("SizeXY", PtfxChannel::Size),
            ("scale", PtfxChannel::Size),
            ("Colour", PtfxChannel::Color),
            ("color_R", PtfxChannel::Color),
            ("emission_rate", PtfxChannel::EmissionRate),
            ("spawn", PtfxChannel::EmissionRate),
            ("Rotation", PtfxChannel::Rotation),
            ("spin", PtfxChannel::Rotation),
            ("ped_foot_dust", PtfxChannel::Unknown),
            ("", PtfxChannel::Unknown),
        ];
        for (name, expected) in cases {
            assert_eq!(PtfxChannel::from_rule_name(name), expected, "{name}");
        }
    }

    #[test]
    fn channel_metadata_is_consistent() {
        for channel in PtfxChannel::KNOWN {
            assert!(channel.is_known());
            assert!((1..=MAX_VECTOR_COMPONENTS).contains(&channel.preferred_components()));
            assert!(!channel.as_str().is_empty());
        }
        assert!(!PtfxChannel::Unknown.is_known());
        assert_eq!(PtfxChannel::Unknown.preferred_components(), 0);
        assert_eq!(PtfxChannel::Color.preferred_components(), 4);
        assert_eq!(PtfxChannel::Velocity.preferred_components(), 3);
        assert_eq!(PtfxChannel::Lifetime.preferred_components(), 1);
    }

    #[test]
    fn classify_ptfx_name_distinguishes_effects_emitters_and_rules() {
        assert_eq!(classify_ptfx_name("ped_foot_dust"), PtfxNameKind::Effect);
        assert_eq!(classify_ptfx_name("smoke_emitter"), PtfxNameKind::Emitter);
        assert_eq!(classify_ptfx_name("dust_em"), PtfxNameKind::Emitter);
        assert_eq!(
            classify_ptfx_name("Velocity"),
            PtfxNameKind::Rule(PtfxChannel::Velocity)
        );
    }

    #[test]
    fn keyframe_detection_recovers_a_monotone_curve() {
        let mut bytes = Vec::new();
        push_pairs(
            &mut bytes,
            &[(0.0, 1.0), (0.25, 0.5), (0.5, 0.25), (1.0, 0.0)],
        );

        let runs = detect_keyframe_runs(&bytes);
        assert_eq!(runs.len(), 1);
        assert_eq!(
            runs[0],
            vec![
                PtfxKeyframe {
                    time: 0.0,
                    value: 1.0
                },
                PtfxKeyframe {
                    time: 0.25,
                    value: 0.5
                },
                PtfxKeyframe {
                    time: 0.5,
                    value: 0.25
                },
                PtfxKeyframe {
                    time: 1.0,
                    value: 0.0
                },
            ]
        );
    }

    #[test]
    fn keyframe_detection_rejects_zero_padding_and_non_monotone_data() {
        assert!(detect_keyframe_runs(&[0u8; 128]).is_empty());

        let mut bytes = Vec::new();
        push_pairs(
            &mut bytes,
            &[(0.0, 1.0), (0.5, 1.0), (0.25, 1.0), (1.0, 1.0)],
        );
        // The third time goes backwards, leaving only two valid pairs.
        assert!(detect_keyframe_runs(&bytes).is_empty());
    }

    #[test]
    fn keyframe_detection_requires_a_zero_start() {
        let mut bytes = Vec::new();
        push_pairs(&mut bytes, &[(5.0, 1.0), (6.0, 1.0), (7.0, 1.0)]);
        assert!(detect_keyframe_runs(&bytes).is_empty());
    }

    #[test]
    fn keyframe_detection_finds_a_run_after_noise() {
        let mut bytes = Vec::new();
        push_pairs(&mut bytes, &[(123.456, -7.0), (99.0, 0.125)]);
        push_pairs(&mut bytes, &[(0.0, 2.0), (0.5, 1.0), (1.0, 0.5)]);

        let runs = detect_keyframe_runs(&bytes);
        assert_eq!(runs.len(), 1);
        assert_eq!(runs[0].len(), 3);
        assert_eq!(
            runs[0][0],
            PtfxKeyframe {
                time: 0.0,
                value: 2.0
            }
        );
    }

    #[test]
    fn vector_keyframe_detection_recovers_three_component_records() {
        let mut bytes = Vec::new();
        push_vector_records(&mut bytes, &velocity_records());

        let runs = detect_vector_keyframe_runs(&bytes, 3);
        assert_eq!(runs.len(), 1);
        assert_eq!(runs[0].len(), 3);
        assert_eq!(
            runs[0][1],
            PtfxVectorKeyframe {
                time: 0.5,
                values: vec![0.0, 2.0, 0.0]
            }
        );
    }

    #[test]
    fn vector_keyframe_detection_rejects_a_wrong_component_count() {
        let mut bytes = Vec::new();
        push_vector_records(&mut bytes, &velocity_records());

        // The same bytes read as 4-component records do not form a run.
        assert!(detect_vector_keyframe_runs(&bytes, 4).is_empty());
        // Unsupported component counts are rejected without panicking.
        assert!(detect_vector_keyframe_runs(&bytes, 0).is_empty());
        assert!(detect_vector_keyframe_runs(&bytes, 5).is_empty());
        assert!(detect_vector_keyframe_runs(&bytes, usize::MAX).is_empty());
    }

    #[test]
    fn vector_keyframe_detection_handles_truncation() {
        let mut bytes = Vec::new();
        push_vector_records(&mut bytes, &velocity_records());
        // A partial fourth record must be ignored, not read out of bounds.
        bytes.extend_from_slice(&[0x00, 0x00, 0x00, 0x40, 0x00, 0x00]);

        let runs = detect_vector_keyframe_runs(&bytes, 3);
        assert_eq!(runs.len(), 1);
        assert_eq!(runs[0].len(), 3);

        // Two complete records plus a partial one are below the minimum.
        let mut short = Vec::new();
        push_vector_records(&mut short, &velocity_records()[..2]);
        short.extend_from_slice(&[0x00, 0x00, 0x00, 0x40, 0x00, 0x00]);
        assert!(detect_vector_keyframe_runs(&short, 3).is_empty());
    }

    #[test]
    fn vector_keyframe_detection_rejects_bad_values() {
        // Non-finite value in the third record leaves only two valid ones.
        let mut bytes = Vec::new();
        push_vector_records(
            &mut bytes,
            &[
                (0.0, &[1.0, 2.0, 3.0]),
                (0.5, &[1.0, 2.0, 3.0]),
                (1.0, &[f32::NAN, 2.0, 3.0]),
                (1.5, &[1.0, 2.0, 3.0]),
            ],
        );
        assert!(detect_vector_keyframe_runs(&bytes, 3).is_empty());

        // Non-monotone times leave only two valid records.
        let mut backwards = Vec::new();
        push_vector_records(
            &mut backwards,
            &[
                (0.0, &[1.0, 2.0, 3.0]),
                (0.5, &[1.0, 2.0, 3.0]),
                (0.25, &[1.0, 2.0, 3.0]),
            ],
        );
        assert!(detect_vector_keyframe_runs(&backwards, 3).is_empty());

        // A time gap above the limit ends the run.
        let mut gap = Vec::new();
        push_vector_records(
            &mut gap,
            &[
                (0.0, &[1.0, 2.0, 3.0]),
                (0.5, &[1.0, 2.0, 3.0]),
                (10_000.0, &[1.0, 2.0, 3.0]),
            ],
        );
        assert!(detect_vector_keyframe_runs(&gap, 3).is_empty());
    }

    #[test]
    fn vector_keyframe_detection_is_bounded() {
        let records: Vec<(f32, [f32; 1])> =
            (0..(KEYFRAME_MAX_PAIRS + 16)).map(|i| (i as f32 * 0.001, [1.0])).collect();
        let mut bytes = Vec::new();
        for (time, values) in records {
            push_vector_records(&mut bytes, &[(time, &values)]);
        }
        let runs = detect_vector_keyframe_runs(&bytes, 1);
        assert_eq!(runs.len(), 1);
        assert_eq!(runs[0].len(), KEYFRAME_MAX_PAIRS);
    }

    #[test]
    fn assembly_attaches_runs_to_the_preceding_name() {
        let names = vec![(0usize, "ped_foot_dust".to_string())];
        let runs = vec![(
            16usize,
            vec![
                PtfxKeyframe {
                    time: 0.0,
                    value: 1.0,
                },
                PtfxKeyframe {
                    time: 1.0,
                    value: 0.0,
                },
            ],
        )];

        let effects = assemble_effects(names, runs, Vec::new());
        assert_eq!(effects.len(), 1);
        assert_eq!(effects[0].name.as_deref(), Some("ped_foot_dust"));
        assert_eq!(effects[0].emitters.len(), 1);
        assert_eq!(effects[0].emitters[0].rules.len(), 1);
        assert_eq!(effects[0].emitters[0].rules[0].keyframes.len(), 2);
    }

    #[test]
    fn assembly_groups_emitter_and_rule_names() {
        let names = vec![
            (0usize, "ped_foot_dust".to_string()),
            (16, "dust_emitter".to_string()),
            (32, "size".to_string()),
        ];
        let runs = vec![(
            48usize,
            vec![
                PtfxKeyframe {
                    time: 0.0,
                    value: 1.0,
                },
                PtfxKeyframe {
                    time: 1.0,
                    value: 0.5,
                },
            ],
        )];

        let effects = assemble_effects(names, runs, Vec::new());
        assert_eq!(effects.len(), 1);
        assert_eq!(effects[0].name.as_deref(), Some("ped_foot_dust"));
        assert_eq!(effects[0].emitters.len(), 1);
        assert_eq!(effects[0].emitters[0].name.as_deref(), Some("dust_emitter"));
        assert_eq!(effects[0].emitters[0].rules.len(), 1);
        assert_eq!(effects[0].emitters[0].rules[0].name.as_deref(), Some("size"));
        assert_eq!(effects[0].emitters[0].rules[0].channel(), PtfxChannel::Size);
        assert_eq!(effects[0].emitters[0].rules[0].keyframes.len(), 2);
        assert_eq!(effects[0].emitter_names(), vec!["dust_emitter"]);
        assert_eq!(effects[0].rule_count(), 1);
        assert_eq!(effects[0].emitters[0].rule_names(), vec!["size"]);
    }

    #[test]
    fn assembly_keeps_leading_runs_under_an_unnamed_effect() {
        let runs = vec![(
            0usize,
            vec![PtfxKeyframe {
                time: 0.0,
                value: 1.0,
            }],
        )];

        let effects = assemble_effects(Vec::new(), runs, Vec::new());
        assert_eq!(effects.len(), 1);
        assert_eq!(effects[0].name, None);
        assert_eq!(effects[0].emitters[0].rules[0].keyframes.len(), 1);
    }

    #[test]
    fn assembly_attaches_curves_to_the_pending_rule() {
        let names = vec![(0usize, "colour".to_string())];
        let curves = vec![(
            16usize,
            PtfxCurve {
                channel: PtfxChannel::Color,
                components: 4,
                keyframes: vec![PtfxVectorKeyframe {
                    time: 0.0,
                    values: vec![1.0, 0.0, 0.0, 1.0],
                }],
            },
        )];

        let effects = assemble_effects(names, Vec::new(), curves);
        assert_eq!(effects.len(), 1);
        let rule = &effects[0].emitters[0].rules[0];
        assert_eq!(rule.name.as_deref(), Some("colour"));
        assert_eq!(rule.channel(), PtfxChannel::Color);
        assert_eq!(rule.curves.len(), 1);
        assert_eq!(rule.curve(PtfxChannel::Color).unwrap().components, 4);
        assert!(rule.curve(PtfxChannel::Velocity).is_none());
    }

    #[test]
    fn assembly_keeps_leading_curves_under_an_unnamed_rule() {
        let curves = vec![(
            0usize,
            PtfxCurve {
                channel: PtfxChannel::Velocity,
                components: 3,
                keyframes: vec![PtfxVectorKeyframe {
                    time: 0.0,
                    values: vec![0.0, 1.0, 0.0],
                }],
            },
        )];

        let effects = assemble_effects(Vec::new(), Vec::new(), curves);
        assert_eq!(effects.len(), 1);
        assert_eq!(effects[0].name, None);
        let rule = &effects[0].emitters[0].rules[0];
        assert_eq!(rule.name, None);
        assert_eq!(rule.channel(), PtfxChannel::Velocity);
        assert_eq!(rule.curves.len(), 1);
    }

    #[test]
    fn rule_channel_prefers_the_name_over_the_curve() {
        let rule = PtfxRule {
            name: Some("lifetime".to_string()),
            keyframes: Vec::new(),
            curves: vec![PtfxCurve {
                channel: PtfxChannel::Color,
                components: 4,
                keyframes: Vec::new(),
            }],
        };
        assert_eq!(rule.channel(), PtfxChannel::Lifetime);

        let unnamed = PtfxRule {
            name: None,
            keyframes: Vec::new(),
            curves: vec![PtfxCurve {
                channel: PtfxChannel::Color,
                components: 4,
                keyframes: Vec::new(),
            }],
        };
        assert_eq!(unnamed.channel(), PtfxChannel::Color);

        let empty = PtfxRule {
            name: None,
            keyframes: Vec::new(),
            curves: Vec::new(),
        };
        assert_eq!(empty.channel(), PtfxChannel::Unknown);
    }

    #[test]
    fn from_image_explores_a_hand_built_image() {
        let mut image = Vec::new();
        push_name(&mut image, "ped_foot_dust");
        // Keep the float run 4-byte aligned, as it would be in a RAGE image.
        image.resize(align4(image.len()), 0);
        push_pairs(&mut image, &[(0.0, 1.0), (0.5, 0.5), (1.0, 0.0)]);

        let dictionary = PtfxDictionary::from_image(&synthetic_image(image));
        assert_eq!(dictionary.version, 7);
        assert_eq!(dictionary.effect_names(), vec!["ped_foot_dust"]);
        assert_eq!(dictionary.effects[0].emitters[0].rules[0].keyframes.len(), 3);
        assert!(dictionary.curves().is_empty());
        assert_eq!(dictionary.rules().len(), 1);
    }

    #[test]
    fn from_image_anchors_vector_curves_to_channel_names() {
        let mut image = Vec::new();
        push_name(&mut image, "smoke_emitter");
        push_name(&mut image, "velocity");
        image.resize(align4(image.len()), 0);
        push_vector_records(&mut image, &velocity_records());

        let dictionary = PtfxDictionary::from_image(&synthetic_image(image));
        assert_eq!(dictionary.effects.len(), 1);
        assert_eq!(dictionary.effects[0].name, None);
        assert_eq!(
            dictionary.effects[0].emitters[0].name.as_deref(),
            Some("smoke_emitter")
        );
        let rule = &dictionary.effects[0].emitters[0].rules[0];
        assert_eq!(rule.name.as_deref(), Some("velocity"));
        assert_eq!(rule.channel(), PtfxChannel::Velocity);
        assert_eq!(rule.curves.len(), 1);
        assert_eq!(rule.curves[0].components, 3);
        assert_eq!(rule.curves[0].record_count(), 3);
        assert!(rule.keyframes.is_empty());
        assert_eq!(dictionary.curves().len(), 1);
    }

    #[test]
    fn from_image_does_not_report_a_curve_as_a_scalar_run_too() {
        let mut image = Vec::new();
        push_name(&mut image, "colour");
        image.resize(align4(image.len()), 0);
        push_vector_records(
            &mut image,
            &[
                (0.0, &[1.0, 0.0, 0.0, 1.0]),
                (0.5, &[0.5, 0.5, 0.0, 1.0]),
                (1.0, &[0.0, 1.0, 0.0, 1.0]),
            ],
        );

        let dictionary = PtfxDictionary::from_image(&synthetic_image(image));
        let rule = &dictionary.effects[0].emitters[0].rules[0];
        assert_eq!(rule.name.as_deref(), Some("colour"));
        assert_eq!(rule.curves.len(), 1);
        assert_eq!(rule.curves[0].channel, PtfxChannel::Color);
        assert_eq!(rule.curves[0].components, 4);
        assert!(rule.keyframes.is_empty());
    }

    #[test]
    fn from_image_without_decodable_content_is_empty() {
        let dictionary = PtfxDictionary::from_image(&synthetic_image(vec![0u8; 256]));
        assert!(dictionary.effects.is_empty());
        assert!(dictionary.rules().is_empty());
        assert!(dictionary.curves().is_empty());
    }

    #[test]
    fn effect_names_skips_unnamed_effects() {
        let dictionary = PtfxDictionary {
            version: 0,
            effects: vec![
                PtfxEffect {
                    name: Some("ped_foot_dust".to_string()),
                    emitters: Vec::new(),
                },
                PtfxEffect {
                    name: None,
                    emitters: Vec::new(),
                },
                PtfxEffect {
                    name: Some("veh_exhaust".to_string()),
                    emitters: Vec::new(),
                },
            ],
        };

        assert_eq!(
            dictionary.effect_names(),
            vec!["ped_foot_dust", "veh_exhaust"]
        );
    }

    #[test]
    fn curve_metadata_counts_records_and_bytes() {
        let curve = PtfxCurve {
            channel: PtfxChannel::Velocity,
            components: 3,
            keyframes: vec![
                PtfxVectorKeyframe {
                    time: 0.0,
                    values: vec![0.0; 3],
                },
                PtfxVectorKeyframe {
                    time: 1.0,
                    values: vec![0.0; 3],
                },
            ],
        };
        assert_eq!(curve.record_count(), 2);
        assert_eq!(curve.byte_len(), 2 * 4 * 4);
    }

    #[test]
    fn channel_curve_scan_stops_at_the_next_name() {
        let mut bytes = Vec::new();
        push_name(&mut bytes, "velocity");
        bytes.resize(align4(bytes.len()), 0);
        push_vector_records(&mut bytes, &velocity_records());

        // The second name starts inside the record data: the run must stop
        // before it, leaving fewer than the three records a curve needs.
        let names = vec![
            (0usize, "velocity".to_string()),
            (32usize, "ABcD".to_string()),
        ];
        assert!(decode_channel_curves(&bytes, &names, &[]).is_empty());

        // Without the second name the same bytes decode as a full curve.
        let names = vec![(0usize, "velocity".to_string())];
        let curves = decode_channel_curves(&bytes, &names, &[]);
        assert_eq!(curves.len(), 1);
        assert_eq!(curves[0].1.record_count(), 3);
    }

    #[test]
    fn assembly_keeps_scalar_runs_in_separate_rules() {
        let names = vec![(0usize, "ped_foot_dust".to_string())];
        let runs = vec![
            (16usize, vec![kf(0.0, 1.0), kf(0.5, 1.0), kf(1.0, 1.0)]),
            (40usize, vec![kf(0.0, 0.5), kf(0.5, 0.5), kf(1.0, 0.5)]),
        ];

        let effects = assemble_effects(names, runs, Vec::new());
        let rules = &effects[0].emitters[0].rules;
        assert_eq!(rules.len(), 2);
        for rule in rules {
            assert_eq!(rule.keyframes.len(), 3);
            for pair in rule.keyframes.windows(2) {
                assert!(pair[0].time < pair[1].time, "time reset inside a rule");
            }
        }
    }

    #[test]
    fn a_vector_curve_replaces_the_scalar_run_in_its_window() {
        let names = vec![(0usize, "velocity".to_string())];
        let runs = vec![(
            16usize,
            vec![kf(0.0, 1.0), kf(0.5, 1.0), kf(1.0, 1.0)],
        )];
        let curves = vec![(
            32usize,
            PtfxCurve {
                channel: PtfxChannel::Velocity,
                components: 3,
                keyframes: vec![PtfxVectorKeyframe {
                    time: 0.0,
                    values: vec![0.0, 1.0, 0.0],
                }],
            },
        )];

        let effects = assemble_effects(names, runs, curves);
        let rules = &effects[0].emitters[0].rules;
        assert_eq!(rules.len(), 1);
        assert_eq!(rules[0].name.as_deref(), Some("velocity"));
        assert!(rules[0].keyframes.is_empty());
        assert_eq!(rules[0].curves.len(), 1);
    }

    #[test]
    fn channel_curves_are_found_without_alignment_padding() {
        let mut image = Vec::new();
        push_name(&mut image, "velocity"); // records start at offset 9
        push_vector_records(&mut image, &velocity_records());

        let dictionary = PtfxDictionary::from_image(&synthetic_image(image));
        let rule = &dictionary.effects[0].emitters[0].rules[0];
        assert_eq!(rule.name.as_deref(), Some("velocity"));
        assert_eq!(rule.curves.len(), 1);
        assert_eq!(rule.curves[0].record_count(), 3);
    }

    #[test]
    fn name_pool_scan_recovers_names_behind_prefix_bytes_and_long_chunks() {
        let mut bytes = vec![0x01];
        push_name(&mut bytes, "velocity");
        let long = format!("{}{}", "a".repeat(70), "velocity");
        bytes.extend_from_slice(long.as_bytes());
        bytes.push(0);

        let names = scan_ptfx_name_pool(&bytes);
        assert!(names.contains(&"velocity".to_string()), "{names:?}");
        assert!(
            names
                .iter()
                .any(|name| name.len() <= MAX_NAME_LEN && name.ends_with("velocity")),
            "{names:?}"
        );
    }

    #[test]
    fn classification_prefers_the_emitter_marker_and_earliest_keyword() {
        assert_eq!(
            classify_ptfx_name("velocity_emitter"),
            PtfxNameKind::Emitter
        );
        assert_eq!(PtfxChannel::from_rule_name("sizecolour"), PtfxChannel::Size);
        assert_eq!(PtfxChannel::from_rule_name("coloursize"), PtfxChannel::Color);
        assert_eq!(
            PtfxChannel::from_rule_name("emissionvelocity"),
            PtfxChannel::EmissionRate
        );
    }

    #[test]
    fn dedup_curves_drops_overlapping_entries() {
        let curve = |channel| PtfxCurve {
            channel,
            components: 1,
            keyframes: vec![PtfxVectorKeyframe {
                time: 0.0,
                values: vec![1.0],
            }],
        };
        let curves = vec![
            (0usize, curve(PtfxChannel::Lifetime)),
            (2usize, curve(PtfxChannel::Velocity)),
            (8usize, curve(PtfxChannel::Color)),
        ];
        let deduped = dedup_curves(curves);
        assert_eq!(deduped.len(), 2);
        assert_eq!(deduped[0].0, 0);
        assert_eq!(deduped[1].0, 8);
    }

    #[test]
    fn denormal_floats_are_not_keyframe_data() {
        assert!(is_meaningful(0.0));
        assert!(is_meaningful(-0.0));
        assert!(is_meaningful(1.0e-29));
        assert!(is_meaningful(1.0e-6));
        assert!(!is_meaningful(f32::MIN_POSITIVE));
        assert!(!is_meaningful(1.0e-40));
        assert!(!is_meaningful(-1.0e-40));
        assert!(!is_meaningful(f32::NAN));

        let mut scalar = Vec::new();
        push_pairs(&mut scalar, &[(0.0, 1.0), (1.0e-39, 1.0), (2.0e-39, 1.0)]);
        assert!(detect_keyframe_runs(&scalar).is_empty());

        let mut vector = Vec::new();
        push_vector_records(
            &mut vector,
            &[
                (1.0e-39, &[1.0, 1.0, 1.0]),
                (2.0e-39, &[1.0, 1.0, 1.0]),
                (3.0e-39, &[1.0, 1.0, 1.0]),
            ],
        );
        assert!(detect_vector_keyframe_runs(&vector, 3).is_empty());

        // A denormal value also stops an otherwise valid run.
        let mut mixed = Vec::new();
        push_vector_records(
            &mut mixed,
            &[
                (0.0, &[1.0, 1.0, 1.0]),
                (0.5, &[1.0, 1.0, 1.0]),
                (1.0, &[1.0e-39, 1.0, 1.0]),
            ],
        );
        assert!(detect_vector_keyframe_runs(&mixed, 3).is_empty());
    }

    #[test]
    fn misaligned_phases_do_not_report_denormal_curves() {
        // velocity name, two scalar segments, then a genuine vector segment.
        let mut image = Vec::new();
        push_name(&mut image, "velocity");
        image.resize(align4(image.len()), 0);
        push_pairs(&mut image, &[(0.0, 1.0), (0.1, 1.0), (0.2, 1.0)]);
        push_pairs(&mut image, &[(0.0, 2.0), (0.1, 2.0), (0.2, 2.0)]);
        push_vector_records(&mut image, &velocity_records());

        let dictionary = PtfxDictionary::from_image(&synthetic_image(image));
        assert!(!dictionary.curves().is_empty());
        for curve in dictionary.curves() {
            for frame in &curve.keyframes {
                assert!(
                    frame.time == 0.0 || frame.time >= KEYFRAME_MIN_MAGNITUDE,
                    "denormal time {}",
                    frame.time
                );
                for value in &frame.values {
                    assert!(
                        *value == 0.0 || value.abs() >= KEYFRAME_MIN_MAGNITUDE,
                        "denormal value {value}"
                    );
                }
            }
        }
        // The first scalar segment is disjoint from every curve and survives.
        let scalar_samples: usize = dictionary
            .rules()
            .iter()
            .map(|rule| rule.keyframes.len())
            .sum();
        assert!(scalar_samples >= 3, "scalar runs were suppressed");
    }

    #[test]
    fn misaligned_phases_still_recover_the_true_curve() {
        // velocity name, two scalar segments, then a genuine vector segment.
        // The scalar segments force phases 0..2 to read misaligned bytes; the
        // true curve must still win over any garbage found there.
        let mut image = Vec::new();
        push_name(&mut image, "velocity");
        image.resize(align4(image.len()), 0);
        push_pairs(&mut image, &[(0.0, 1.0), (0.1, 1.0), (0.2, 1.0)]);
        push_pairs(&mut image, &[(0.0, 2.0), (0.1, 2.0), (0.2, 2.0)]);
        push_vector_records(&mut image, &velocity_records());

        let dictionary = PtfxDictionary::from_image(&synthetic_image(image));
        let curves = dictionary.curves();
        assert_eq!(curves.len(), 1, "expected exactly the true velocity curve");
        let times: Vec<f32> = curves[0].keyframes.iter().map(|frame| frame.time).collect();
        assert_eq!(times, vec![0.0, 0.5, 1.0]);
        assert_eq!(curves[0].keyframes[1].values, vec![0.0, 2.0, 0.0]);
        assert_eq!(curves[0].keyframes[2].values, vec![0.0, 3.0, 0.0]);
    }

    #[test]
    fn curve_anchoring_prefers_a_clean_run_over_a_colliding_one() {
        // A velocity anchor whose window contains a genuine curve at a later
        // phase, while an earlier phase decodes a plausible run out of the
        // scalar segment's bytes.
        let mut image = Vec::new();
        push_name(&mut image, "velocity");
        image.resize(align4(image.len()), 0);
        push_pairs(&mut image, &[(0.0, 1.0), (0.1, 1.0), (0.2, 1.0)]);
        push_vector_records(&mut image, &velocity_records());

        let names = scan_names_with_offsets(&image);
        let scalar_ranges: Vec<(usize, usize)> = scan_keyframe_runs_with_offsets(&image)
            .iter()
            .map(|(offset, run)| (*offset, run.len().saturating_mul(8)))
            .collect();
        assert!(!scalar_ranges.is_empty());

        let curves = decode_channel_curves(&image, &names, &scalar_ranges);
        assert_eq!(curves.len(), 1);
        let (offset, curve) = &curves[0];
        assert!(
            !overlaps_any(*offset, curve.byte_len(), &scalar_ranges),
            "accepted curve at {offset} reinterprets scalar bytes"
        );
        assert_eq!(
            curve.keyframes.iter().map(|frame| frame.time).collect::<Vec<_>>(),
            vec![0.0, 0.5, 1.0]
        );
    }

    #[test]
    fn an_anchored_curve_is_not_demoted_by_a_scalar_run_starting_inside_it() {
        // A genuine 3-component curve directly behind the name. The scalar
        // scan steps by four bytes, so it also fires *inside* the vector
        // records; that hit must not outrank the anchored curve.
        let mut image = Vec::new();
        push_name(&mut image, "velocity");
        image.resize(align4(image.len()), 0); // curve at offset 12
        push_vector_records(
            &mut image,
            &[
                (0.0, &[0.0, 1.0, 0.3]),
                (0.5, &[0.8, 2.0, 1.0]),
                (1.0, &[1.2, 3.0, 1.4]),
                (1.5, &[1.6, 4.0, 1.8]),
            ],
        );
        image.resize(align4(image.len()) + 4, 0); // later run at offset 80
        push_vector_records(
            &mut image,
            &[
                (0.0, &[0.0, 1.0, 0.0]),
                (0.5, &[0.0, 2.0, 0.0]),
                (1.0, &[0.0, 3.0, 0.0]),
            ],
        );

        let names = scan_names_with_offsets(&image);
        let scalar_ranges: Vec<(usize, usize)> = scan_keyframe_runs_with_offsets(&image)
            .iter()
            .map(|(offset, run)| (*offset, run.len().saturating_mul(8)))
            .collect();
        // The scalar scan really does fire inside the vector curve [12, 76).
        assert!(
            scalar_ranges
                .iter()
                .any(|(start, _)| (12..76).contains(start)),
            "{scalar_ranges:?}"
        );

        let curves = decode_channel_curves(&image, &names, &scalar_ranges);
        assert_eq!(curves.len(), 1);
        assert_eq!(
            curves[0].0, 12,
            "the anchored curve was demoted by a scalar hit inside it"
        );
        assert_eq!(
            curves[0]
                .1
                .keyframes
                .iter()
                .map(|frame| frame.time)
                .collect::<Vec<_>>(),
            vec![0.0, 0.5, 1.0, 1.5]
        );
    }

    #[test]
    fn curve_anchoring_prefers_a_clean_run_over_a_scalar_run_behind_one_float() {
        // Mirror of the clean-run test: one zero float of padding sits between
        // the name and a genuine scalar run, so a false Vec3 candidate starts
        // on the padding float and reads three strictly increasing records out
        // of the scalar pairs. Its scalar range starts four bytes inside it,
        // and the genuine curve starts 28 bytes after it.
        let mut image = Vec::new();
        push_name(&mut image, "velocity");
        image.resize(align4(image.len()), 0);
        image.resize(image.len() + 4, 0); // one zero float of padding
        push_pairs(&mut image, &[(0.0, 1.0), (0.1, 1.0), (0.2, 1.0)]);
        push_vector_records(
            &mut image,
            &[
                (0.0, &[2.0, 1.0, 0.0]),
                (0.5, &[2.0, 2.0, 0.0]),
                (1.0, &[2.0, 3.0, 0.0]),
            ],
        );

        let names = scan_names_with_offsets(&image);
        let scalar_ranges: Vec<(usize, usize)> = scan_keyframe_runs_with_offsets(&image)
            .iter()
            .map(|(offset, run)| (*offset, run.len().saturating_mul(8)))
            .collect();
        // The false candidate sits at 12; the genuine scalar run starts at 16.
        assert_eq!(scalar_ranges.first(), Some(&(16, 24)), "{scalar_ranges:?}");

        let curves = decode_channel_curves(&image, &names, &scalar_ranges);
        assert_eq!(curves.len(), 1);
        assert_eq!(
            curves[0].0, 40,
            "the genuine curve 28 bytes later was never tried"
        );
        assert_eq!(
            curves[0]
                .1
                .keyframes
                .iter()
                .map(|frame| frame.time)
                .collect::<Vec<_>>(),
            vec![0.0, 0.5, 1.0]
        );

        // Through the dictionary the genuine scalar run must survive instead
        // of being dropped as overlapping the false curve.
        let dictionary = PtfxDictionary::from_image(&synthetic_image(image));
        assert_eq!(dictionary.curves().len(), 1);
        let scalar_samples: usize = dictionary
            .rules()
            .iter()
            .map(|rule| rule.keyframes.len())
            .sum();
        assert_eq!(scalar_samples, 3, "the genuine scalar run was filtered out");
    }

    #[test]
    fn scalar_run_demotion_separates_splices_from_artifacts() {
        const RECORD: usize = 16; // Vec3 record

        // Mirror layout: the scalar run starts one float inside the candidate
        // and is swallowed by it, so the candidate's tail is a splice.
        assert!(scalar_run_demotes(12, 48, RECORD, &[(16, 24)]));

        // A short scalar hit inside a genuine curve covers at most one record.
        assert!(!scalar_run_demotes(12, 64, RECORD, &[(20, 8)]));

        // A scalar run anchored before the candidate still collides.
        assert!(scalar_run_demotes(16, 48, RECORD, &[(12, 24)]));

        // A run that starts inside but extends past the candidate end is the
        // anchored-curve artifact and must not demote it.
        assert!(!scalar_run_demotes(12, 64, RECORD, &[(16, 64)]));
    }

    #[test]
    fn a_curve_keeps_a_disjoint_scalar_run() {
        let names = vec![(0usize, "velocity".to_string())];
        let runs = vec![(
            16usize,
            vec![kf(0.0, 1.0), kf(0.5, 1.0), kf(1.0, 1.0)],
        )];
        let curves = vec![(64usize, velocity_curve())];

        let effects = assemble_effects(names, runs, curves);
        let rule = &effects[0].emitters[0].rules[0];
        assert_eq!(rule.name.as_deref(), Some("velocity"));
        assert_eq!(rule.keyframes.len(), 3);
        assert_eq!(rule.curves.len(), 1);
    }

    #[test]
    fn a_curve_does_not_steal_a_later_scalar_run() {
        let names = vec![(0usize, "velocity".to_string())];
        let runs = vec![
            (16usize, vec![kf(0.0, 1.0), kf(0.5, 1.0), kf(1.0, 1.0)]),
            (40usize, vec![kf(0.0, 2.0), kf(0.5, 2.0), kf(1.0, 2.0)]),
        ];
        let curves = vec![(64usize, velocity_curve())];

        let effects = assemble_effects(names, runs, curves);
        let rules = &effects[0].emitters[0].rules;
        assert_eq!(rules.len(), 2);
        assert_eq!(rules[0].keyframes.len(), 3);
        assert!(rules[0].curves.is_empty());
        assert_eq!(rules[1].keyframes.len(), 3);
        assert_eq!(rules[1].curves.len(), 1);
    }

    #[test]
    fn emitter_names_do_not_anchor_curves() {
        let mut image = Vec::new();
        push_name(&mut image, "velocity_emitter");
        image.resize(align4(image.len()), 0);
        push_vector_records(&mut image, &velocity_records());

        let dictionary = PtfxDictionary::from_image(&synthetic_image(image));
        assert!(dictionary.curves().is_empty());
    }

    #[test]
    fn long_name_runs_do_not_amplify_the_suffix_scan() {
        let mut bytes = Vec::new();
        for _ in 0..200 {
            bytes.extend_from_slice(&[b'a'; 62]);
            bytes.extend_from_slice(b"__a");
            bytes.push(0xFF);
        }
        bytes.push(0);
        assert!(scan_ptfx_name_pool(&bytes).is_empty());

        // A valid tail behind a doubled underscore is still recovered.
        let mut tail = vec![b'a'; 70];
        tail.extend_from_slice(b"__velocity");
        tail.push(0);
        let names = scan_ptfx_name_pool(&tail);
        assert_eq!(names, vec!["velocity".to_string()]);
    }

    #[test]
    fn hardening_arithmetic_on_hostile_values_does_not_overflow() {
        assert_eq!(f32_at(&[0u8; 4], usize::MAX), None);
        assert!(!overlaps_any(usize::MAX, 4, &[(usize::MAX - 2, 8)]));
        assert!(overlaps_any(usize::MAX - 3, 4, &[(usize::MAX - 2, 8)]));
        assert_eq!(keyframe_run_at(&[0u8; 8], usize::MAX), None);
        assert!(vector_run_at(&[0u8; 8], usize::MAX, 3, usize::MAX).is_none());
        assert!(decode_channel_curves(
            &[0u8; 8],
            &[(usize::MAX, "velocity".to_string())],
            &[(usize::MAX - 2, 8)],
        )
        .is_empty());
        let effects = assemble_effects(
            vec![(usize::MAX, "velocity".to_string())],
            vec![(usize::MAX, vec![kf(0.0, 1.0)])],
            Vec::new(),
        );
        assert_eq!(effects.len(), 1);

        let curve = PtfxCurve {
            channel: PtfxChannel::Color,
            components: u8::MAX,
            keyframes: vec![PtfxVectorKeyframe {
                time: 0.0,
                values: vec![0.0; 2],
            }],
        };
        assert_eq!(curve.byte_len(), (1 + u8::MAX as usize) * 4);
    }

    #[test]
    fn parse_rejects_non_rsc7_input() {
        let err = PtfxDictionary::parse(b"tiny").unwrap_err();
        assert!(matches!(err, PtfxError::Rage(RageError::Truncated { .. })));

        let mut bytes = vec![0u8; 32];
        bytes[..4].copy_from_slice(b"JUNK");
        let err = PtfxDictionary::parse(&bytes).unwrap_err();
        assert!(matches!(err, PtfxError::Rage(RageError::BadMagic(_))));
    }

    #[test]
    fn parse_rejects_a_truncated_body() {
        let mut bytes = Vec::new();
        bytes.extend_from_slice(&crate::rage::RSC7_MAGIC.to_le_bytes());
        bytes.extend_from_slice(&7u32.to_le_bytes());
        bytes.extend_from_slice(&0u32.to_le_bytes());
        bytes.extend_from_slice(&0u32.to_le_bytes());
        bytes.extend_from_slice(&[0x78, 0x9C, 0x01, 0x00]); // truncated zlib stream
        let err = PtfxDictionary::parse(&bytes).unwrap_err();
        assert!(matches!(err, PtfxError::Rage(RageError::Inflate(_))));
    }

    #[test]
    fn ptfx_error_displays_and_exposes_its_source() {
        use std::error::Error;

        let err = PtfxError::from(RageError::BadMagic(0x1234_5678));
        assert!(err.to_string().contains("0x12345678"));
        assert!(err.source().is_some());
    }
}
