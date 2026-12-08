//! PTFX (particle effect dictionary) container parser.
//!
//! A `.ptfx` file is an RSC7 resource, so the outer container is decoded
//! exactly with [`RageImage::decode`]. The dictionary payload itself is *not*
//! decoded: no authentic `.ptfx` sample was available while this parser was
//! written, so no record layout can be claimed.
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
//!   The recovered strings may be effect, emitter or rule names - the scan
//!   cannot tell the levels apart.
//! - **Keyframe runs.** An aligned sequence of `f32` pairs is reported when it
//!   has at least three pairs, the first time is zero (within `1e-3`), times
//!   are strictly increasing, bounded (at most 3600 s total, 600 s per step),
//!   and values are finite with `|v| <= 1e6`. This is the *shape* of a
//!   `(time, value)` curve; it is not proof that PTFX stores keyframes as
//!   interleaved pairs.
//! - **Hierarchy.** Names and runs are merged in address order. Each name
//!   opens a [`PtfxEffect`] and every following run is stored as a rule under
//!   one unnamed [`PtfxEmitter`]. The effect/emitter/rule levels are therefore
//!   a convenience of the data model, not decoded record nesting.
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
/// Minimum number of pairs before a float sequence is reported as a run.
const KEYFRAME_MIN_PAIRS: usize = 3;
/// Upper bound on a single run, so pathological input stays bounded.
const KEYFRAME_MAX_PAIRS: usize = 4096;

/// A single `(time, value)` sample recovered from a keyframe-like float run.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PtfxKeyframe {
    /// Time stamp of the sample, in seconds.
    pub time: f32,
    /// Sampled value. Its meaning depends on the rule that owns it.
    pub value: f32,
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

/// An emitter grouped under a [`PtfxEffect`].
#[derive(Debug, Clone, PartialEq)]
pub struct PtfxEmitter {
    /// Emitter name, when one could be recovered.
    pub name: Option<String>,
    /// Rules grouped under this emitter.
    pub rules: Vec<PtfxRule>,
}

/// A rule grouped under a [`PtfxEmitter`].
#[derive(Debug, Clone, PartialEq)]
pub struct PtfxRule {
    /// Rule name, when one could be recovered.
    pub name: Option<String>,
    /// Keyframe samples recovered for this rule.
    pub keyframes: Vec<PtfxKeyframe>,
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
        let runs = scan_keyframe_runs_with_offsets(&image.image);
        Self {
            version: image.header.version,
            effects: assemble_effects(names, runs),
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
    if !candidate
        .iter()
        .all(|byte| byte.is_ascii_alphanumeric() || *byte == b'_')
    {
        return false;
    }
    if candidate
        .windows(2)
        .any(|pair| pair[0] == b'_' && pair[1] == b'_')
    {
        return false;
    }
    // Underscored names are self-evidently identifiers; without one, demand a
    // little more length so accidental binary ASCII runs are less likely.
    candidate.contains(&b'_') || candidate.len() >= 4
}

/// Scans for name candidates, keeping their offset in the image.
fn scan_names_with_offsets(bytes: &[u8]) -> Vec<(usize, String)> {
    let mut out = Vec::new();
    let mut cursor = 0usize;
    while cursor < bytes.len() {
        let rest = &bytes[cursor..];
        let Some(end) = rest.iter().position(|&byte| byte == 0) else {
            break;
        };
        let candidate = &rest[..end];
        if is_ptfx_name(candidate) {
            if let Ok(name) = std::str::from_utf8(candidate) {
                out.push((cursor, name.to_owned()));
            }
        }
        cursor += end + 1;
    }
    out
}

/// Reads a little-endian `f32` at `offset`.
fn f32_at(bytes: &[u8], offset: usize) -> Option<f32> {
    let raw = bytes.get(offset..offset + 4)?;
    Some(f32::from_le_bytes([raw[0], raw[1], raw[2], raw[3]]))
}

/// True when a float pair could be part of a keyframe curve.
fn is_plausible_keyframe(time: f32, value: f32) -> bool {
    time.is_finite()
        && value.is_finite()
        && (0.0..=KEYFRAME_MAX_TIME).contains(&time)
        && value.abs() <= KEYFRAME_MAX_VALUE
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
    while offset + 8 <= bytes.len() && run.len() < KEYFRAME_MAX_PAIRS {
        let (Some(time), Some(value)) = (f32_at(bytes, offset), f32_at(bytes, offset + 4)) else {
            break;
        };
        if !is_plausible_keyframe(time, value) {
            break;
        }
        if let Some(previous) = run.last() {
            if time <= previous.time || time - previous.time > KEYFRAME_MAX_STEP {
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
    while offset + 8 <= bytes.len() {
        if let Some(run) = keyframe_run_at(bytes, offset) {
            offset += run.len() * 8;
            out.push((offset - run.len() * 8, run));
        } else {
            offset += 4;
        }
    }
    out
}

/// Merges names and keyframe runs in address order into effect candidates.
///
/// Each name opens an effect. A run is attached to the most recent effect as a
/// rule under one unnamed emitter; runs before the first name are kept under an
/// unnamed effect. This grouping is a convenience, not decoded nesting.
fn assemble_effects(
    names: Vec<(usize, String)>,
    runs: Vec<(usize, Vec<PtfxKeyframe>)>,
) -> Vec<PtfxEffect> {
    let mut effects: Vec<PtfxEffect> = Vec::new();
    let mut name_index = 0usize;
    let mut run_index = 0usize;

    while name_index < names.len() || run_index < runs.len() {
        let take_name = match (names.get(name_index), runs.get(run_index)) {
            (Some((name_offset, _)), Some((run_offset, _))) => name_offset < run_offset,
            (Some(_), None) => true,
            (None, Some(_)) => false,
            (None, None) => break,
        };

        if take_name {
            let (_, name) = &names[name_index];
            effects.push(PtfxEffect {
                name: Some(name.clone()),
                emitters: Vec::new(),
            });
            name_index += 1;
        } else {
            let (_, keyframes) = &runs[run_index];
            match effects.last_mut() {
                Some(effect) => {
                    if effect.emitters.is_empty() {
                        effect.emitters.push(PtfxEmitter {
                            name: None,
                            rules: Vec::new(),
                        });
                    }
                    effect.emitters[0].rules.push(PtfxRule {
                        name: None,
                        keyframes: keyframes.clone(),
                    });
                }
                None => effects.push(PtfxEffect {
                    name: None,
                    emitters: vec![PtfxEmitter {
                        name: None,
                        rules: vec![PtfxRule {
                            name: None,
                            keyframes: keyframes.clone(),
                        }],
                    }],
                }),
            }
            run_index += 1;
        }
    }

    effects
}

#[cfg(test)]
mod tests {
    use super::*;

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

        let effects = assemble_effects(names, runs);
        assert_eq!(effects.len(), 1);
        assert_eq!(effects[0].name.as_deref(), Some("ped_foot_dust"));
        assert_eq!(effects[0].emitters.len(), 1);
        assert_eq!(effects[0].emitters[0].rules.len(), 1);
        assert_eq!(effects[0].emitters[0].rules[0].keyframes.len(), 2);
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

        let effects = assemble_effects(Vec::new(), runs);
        assert_eq!(effects.len(), 1);
        assert_eq!(effects[0].name, None);
        assert_eq!(effects[0].emitters[0].rules[0].keyframes.len(), 1);
    }

    #[test]
    fn from_image_explores_a_hand_built_image() {
        let mut image = Vec::new();
        push_name(&mut image, "ped_foot_dust");
        // Keep the float run 4-byte aligned, as it would be in a RAGE image.
        image.resize(image.len() + 2, 0);
        push_pairs(&mut image, &[(0.0, 1.0), (0.5, 0.5), (1.0, 0.0)]);

        let decoded = RageImage {
            header: crate::rage::RageHeader {
                magic: crate::rage::RSC7_MAGIC,
                version: 7,
                system_flags: 0,
                graphics_flags: 0,
            },
            image,
        };

        let dictionary = PtfxDictionary::from_image(&decoded);
        assert_eq!(dictionary.version, 7);
        assert_eq!(dictionary.effect_names(), vec!["ped_foot_dust"]);
        assert_eq!(dictionary.effects[0].emitters[0].rules[0].keyframes.len(), 3);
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
    fn parse_rejects_non_rsc7_input() {
        let err = PtfxDictionary::parse(b"tiny").unwrap_err();
        assert!(matches!(err, PtfxError::Rage(RageError::Truncated { .. })));

        let mut bytes = vec![0u8; 32];
        bytes[..4].copy_from_slice(b"JUNK");
        let err = PtfxDictionary::parse(&bytes).unwrap_err();
        assert!(matches!(err, PtfxError::Rage(RageError::BadMagic(_))));
    }

    #[test]
    fn ptfx_error_displays_and_exposes_its_source() {
        use std::error::Error;

        let err = PtfxError::from(RageError::BadMagic(0x1234_5678));
        assert!(err.to_string().contains("0x12345678"));
        assert!(err.source().is_some());
    }
}
