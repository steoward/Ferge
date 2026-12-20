//! Header-level `.ycd` (clip dictionary) parser.
//!
//! A `.ycd` is a RAGE resource (RSC7) whose memory image holds a
//! `gr::AnimDictionary` root, Jenkins one-at-a-time hashed name entries,
//! `gr::AnimClip` records, and `gr::AnimHierarchy` records that own
//! time-partitioned chunk blobs. The layout implemented here is the one
//! established from the local GTA V install in `docs/re/format-gaps.md` §1;
//! every offset is relative to the record it is described on.
//!
//! # Recovered record chain
//!
//! 1. **Dictionary root** at image offset 0 (0x30 bytes), tagged with the
//!    observed `gr::AnimDictionary` vftable word `0x40570818`. `+0x20..+0x24`
//!    hold the clip count/capacity. The field width is *not* established: the
//!    local population is `01 01`, which reads as `(1, 1)` both as two `u8`s
//!    and as a `u16` count followed by garbage. The parser therefore accepts
//!    either reading when it is self-consistent and matches the recovered
//!    clip count. A multi-clip specimen would settle the width (see
//!    `YcdError::ClipCountMismatch`).
//! 2. **Hash entries** are 16-byte records `{ u32 hash; u32 reserved; u64
//!    pointer }`. The hash is [`jenkins_one_at_a_time`] of the clip basename
//!    (`roof`, `drophatch`, `crane`, …), verified in the local population.
//!    The bucket-slot array that indexes them is *not* decoded, so entries are
//!    recovered by scanning the image for the observed entry shape and
//!    requiring the pointer to land on a record with an observed vftable word.
//!    Entries whose hash does not name the referenced clip are discarded as
//!    false positives.
//! 3. **Clip record** (`gr::AnimClip`): name string pointer at `+0x18`,
//!    hierarchy pointer at `+0x50`, duration `f32` at `+0x5C`.
//! 4. **Hierarchy record** (`gr::AnimHierarchy`): frame count `u16` at
//!    `+0x14`, duration duplicate at `+0x18`, chunk array at `+0x40`
//!    (`{ u64 data; u16 count; u16 capacity }` followed by pointers to chunk
//!    blobs).
//! 5. **Chunk header** (40 bytes): `sizeA` at `+0x04`, `sizeC` at `+0x0C`,
//!    `sizeB = sizeA + 32` at `+0x10`, frame count `u16` at `+0x16`.
//!
//! Two identities are validated while parsing:
//! `frameCount == round(duration * 30 + 1)` (computed with an `f64`
//! intermediate from the stored `f32`) and
//! `Σ chunkFrames == frameCount + chunkCount - 1` (chunks partition the frame
//! range with a shared boundary frame). A zero duration is accepted as a
//! one-frame pose: it is the only reading of `round(0 * 30 + 1) = 1`, and no
//! local clip is zero-length.
//!
//! Candidate records are parsed leniently: a scan hit that fails record
//! validation is treated as a phantom and skipped. The declared clip count is
//! the final gate, so a genuinely corrupt dictionary still fails, just with a
//! count error instead of the underlying cause.
//!
//! # Out of scope
//!
//! Per-frame packed animation decoding (channel application, quantisation,
//! bone mapping) is **not** implemented: the encoding inside a chunk is not
//! established. The chunk header `hash` word and zero word at `+0x08`, the
//! packed fields at `+0x14/+0x18/+0x1C`, the hierarchy `+0x10` word, `+0x16`
//! value and `+0x1C` hash remain undecoded. The vftable words are checked in
//! full (tag and high half); the remaining all-12 invariants on those
//! undecoded fields are not enforced because their meaning is unknown and a
//! multi-clip specimen cannot confirm them.
//! The `.ycd` RSC7 version is unknown (the RPF TOC does not carry it and
//! `rpf.rs` synthesises version 0 for `.ycd` entries), so the parser gates on
//! the RSC7 magic and the root vftable word instead of a version. Multi-clip
//! dictionaries cannot be verified on this machine because ped clip-sets live
//! in AES-encrypted archives.

use std::collections::{HashMap, HashSet};
use std::fmt;
use std::io::{Read, Seek};

use crate::rage::{RageError, RageImage};
use crate::rpf::{RpfArchive, RpfError};

/// Size in bytes of the dictionary root record at image offset 0.
pub const YCD_ROOT_SIZE: usize = 0x30;

/// Size in bytes of one hash-map entry: `{ u32 hash; u32 reserved; u64 pointer }`.
pub const YCD_HASH_ENTRY_SIZE: usize = 16;

/// Size in bytes of the header preceding every chunk's payload.
pub const YCD_CHUNK_HEADER_SIZE: usize = 0x28;

/// Frames per second assumed by the frame-count identity.
pub const YCD_FRAMES_PER_SECOND: f32 = 30.0;

/// Observed vftable word of the `gr::AnimDictionary` root record.
const ANIM_DICTIONARY_VFTABLE: u32 = 0x4057_0818;

/// Observed vftable word of `gr::AnimClip` records.
const ANIM_CLIP_VFTABLE: u32 = 0x405A_4088;

/// Observed vftable word of `gr::AnimHierarchy` records.
const ANIM_HIERARCHY_VFTABLE: u32 = 0x405A_58F0;

/// High half of every observed record vftable word.
///
/// The stored 64-bit word reads as the x64 vftable address (`0x1_405A_4088`
/// for a clip): the low half is the class tag and the high half is 1. The
/// format notes label the high word a refcount, but records referenced from
/// several hash maps still store 1, so it is treated as part of the signature,
/// not a per-record counter.
const VFTABLE_HIGH: u64 = 0x1_0000_0000;

/// Full stored vftable word for a class tag: `VFTABLE_HIGH | tag`.
fn vftable_word(tag: u32) -> u64 {
    VFTABLE_HIGH | u64::from(tag)
}

/// Upper bound on the chunks of one clip.
const MAX_CLIP_CHUNKS: usize = 256;

/// Upper bound on a clip name string. Real names are ~20 bytes; the cap turns
/// an unbounded copy into a typed error.
const MAX_CLIP_NAME_LEN: usize = 1024;

/// Jenkins one-at-a-time hash, the name hash RAGE dictionaries use.
///
/// Verified against names found in local vehicle dictionaries:
/// `drophatch` hashes to `0xB0A59EA8`, `roof` to `0xBC96A7E5` and `crane` to
/// `0x5E2E6CB6` (`docs/re/format-gaps.md` §1.2).
pub fn jenkins_one_at_a_time(bytes: &[u8]) -> u32 {
    let mut hash = 0u32;
    for &byte in bytes {
        hash = hash.wrapping_add(u32::from(byte));
        hash = hash.wrapping_add(hash << 10);
        hash ^= hash >> 6;
    }
    hash = hash.wrapping_add(hash << 3);
    hash ^= hash >> 11;
    hash = hash.wrapping_add(hash << 15);
    hash
}

/// Header of one time-partitioned chunk of a clip.
///
/// The chunk payload itself (a `sizeC`-byte `f32` section followed by a
/// `sizeA - sizeC` packed section) is not decoded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct YcdChunkHeader {
    /// `+0x04`: total payload size in bytes.
    pub size_a: u32,
    /// `+0x10`: header size plus payload, observed as `size_a + 32`.
    pub size_b: u32,
    /// `+0x0C`: size of the leading `f32` section in bytes.
    pub size_c: u32,
    /// `+0x16`: frames covered by this chunk.
    pub frame_count: u16,
}

impl YcdChunkHeader {
    /// True when `sizeB == sizeA + 32`, the observed header invariant.
    pub fn is_size_consistent(&self) -> bool {
        self.size_a
            .checked_add(32)
            .is_some_and(|expected| expected == self.size_b)
    }
}

/// One animation clip of a dictionary.
#[derive(Debug, Clone, PartialEq)]
pub struct YcdClip {
    /// On-disk name string, e.g. `pack:/roof.clip` (the hash covers
    /// [`YcdClip::basename`]).
    pub name: String,
    /// `+0x5C` of the clip record: duration in seconds.
    pub duration: f32,
    /// `+0x14` of the hierarchy record: total frame count.
    pub frame_count: u16,
    /// Chunk headers in hierarchy order.
    pub chunks: Vec<YcdChunkHeader>,
}

impl YcdClip {
    /// Clip name with any `pack:/`-style prefix and `.clip` suffix removed,
    /// i.e. the string the dictionary hashes.
    pub fn basename(&self) -> &str {
        let tail = self.name.rsplit('/').next().unwrap_or(self.name.as_str());
        tail.strip_suffix(".clip").unwrap_or(tail)
    }

    /// Frame count implied by [`YcdClip::duration`], or `None` when the
    /// duration has no representable frame count (non-finite, negative, or
    /// beyond `u32`).
    pub fn expected_frame_count(&self) -> Option<u32> {
        expected_frame_count(self.duration)
    }

    /// True when `frameCount == round(duration * 30 + 1)`.
    pub fn has_expected_frame_count(&self) -> bool {
        self.expected_frame_count() == Some(u32::from(self.frame_count))
    }

    /// Sum of the chunk frame counts.
    ///
    /// Accumulated in `u64`: the fields are public, so a caller-built clip can
    /// hold more chunks than a parsed one and must not overflow.
    pub fn chunk_frame_sum(&self) -> u64 {
        self.chunks
            .iter()
            .map(|chunk| u64::from(chunk.frame_count))
            .sum()
    }

    /// True when `Σ chunkFrames == frameCount + chunks - 1`.
    ///
    /// Time-partitioned chunks share their boundary frame, so `n` chunks
    /// covering `frameCount` frames sum to `frameCount + n - 1`.
    pub fn has_consistent_chunk_frames(&self) -> bool {
        !self.chunks.is_empty()
            && self.chunk_frame_sum() == u64::from(self.frame_count) + self.chunks.len() as u64 - 1
    }
}

/// Frame count implied by a clip duration: `round(duration * 30 + 1)`.
///
/// The hierarchy record stores exactly this value in all 12 readable local
/// vehicle dictionaries (`docs/re/format-gaps.md` §1.4). The computation
/// widens the stored `f32` to `f64` before multiplying, so exact half-way
/// values are rounded on the exact product rather than on an `f32` product
/// that has already lost precision (e.g. `1.05` implies 32 frames, not 33).
///
/// Returns `None` for non-finite or negative durations and for values beyond
/// `u32::MAX`, instead of saturating.
pub fn expected_frame_count(duration: f32) -> Option<u32> {
    if !duration.is_finite() || duration < 0.0 {
        return None;
    }
    let frames = (f64::from(duration) * f64::from(YCD_FRAMES_PER_SECOND) + 1.0).round();
    if frames > f64::from(u32::MAX) {
        return None;
    }
    Some(frames as u32)
}

/// A parsed clip dictionary.
#[derive(Debug, Clone, PartialEq)]
pub struct YcdDictionary {
    /// Clips in hash-entry scan order.
    ///
    /// The private hash index refers into this vector. Mutating the field can
    /// make lookups stale, but they degrade to `None` rather than panicking.
    pub clips: Vec<YcdClip>,
    /// Recovered `(Jenkins-OAT hash, clip index)` pairs.
    hash_index: Vec<(u32, usize)>,
}

impl YcdDictionary {
    /// Parses the dictionary from an already decoded RAGE memory image.
    ///
    /// The image must start with the observed `gr::AnimDictionary` root. Clip
    /// records are recovered from hash entries; a candidate is accepted only
    /// when its record parses, its entry hash equals the Jenkins-OAT hash of
    /// its basename, and its hash has not been claimed by another clip.
    /// Malformed scan hits are skipped and the root's declared clip count is
    /// the final gate. When that gate fails and no clip was recovered, the
    /// first candidate record error is returned instead of the count mismatch,
    /// so the specific cause (e.g. [`YcdError::BadClipNameEncoding`]) stays
    /// visible through this API. Once a clip was recovered the count mismatch
    /// wins: it carries the recovered/declared numbers needed to tell a
    /// missing genuine clip from an extra phantom.
    pub fn parse(image: &RageImage) -> Result<Self, YcdError> {
        if !image.header.is_rsc7() {
            return Err(YcdError::Rage(RageError::BadMagic(image.header.magic)));
        }
        if image.len() < YCD_ROOT_SIZE {
            return Err(YcdError::Truncated {
                what: "dictionary root",
                offset: 0,
                size: YCD_ROOT_SIZE,
                len: image.len(),
            });
        }
        if read_u64(image, 0, "dictionary root vftable")? != vftable_word(ANIM_DICTIONARY_VFTABLE) {
            return Err(YcdError::Malformed(
                "image does not start with a gr::AnimDictionary root",
            ));
        }

        let count_bytes = [
            read_u8(image, 0x20, "dictionary clip count")?,
            read_u8(image, 0x21, "dictionary clip capacity")?,
            read_u8(image, 0x22, "dictionary clip count high byte")?,
            read_u8(image, 0x23, "dictionary clip capacity high byte")?,
        ];
        let max_declared = max_plausible_clip_count(count_bytes);

        let mut clips: Vec<YcdClip> = Vec::new();
        let mut hash_index: Vec<(u32, usize)> = Vec::new();
        let mut accepted_targets: HashSet<usize> = HashSet::new();
        let mut accepted_hashes: HashSet<u32> = HashSet::new();
        // Parsing a target once is enough; different entries may reference the
        // same record with different (possibly bogus) hashes.
        let mut parsed: HashMap<usize, Option<(YcdClip, u32)>> = HashMap::new();
        // The first candidate whose record failed validation. A scan hit can be
        // a phantom, so this is not fatal by itself; it is only reported when
        // the clip count cannot resolve and nothing was recovered.
        let mut first_clip_error: Option<YcdError> = None;

        for entry in scan_hash_entries(image) {
            if accepted_targets.contains(&entry.target) {
                continue;
            }
            // Hierarchy records share the hash map with clip records; only
            // clip records become clips (the hierarchy is reached from the
            // clip at +0x50).
            if !has_record_tag(image, entry.target, ANIM_CLIP_VFTABLE) {
                continue;
            }
            let parsed_target = parsed.entry(entry.target).or_insert_with(|| {
                match parse_clip(image, entry.target) {
                    Ok(clip) => {
                        let hash = jenkins_one_at_a_time(clip.basename().as_bytes());
                        Some((clip, hash))
                    }
                    Err(error) => {
                        first_clip_error.get_or_insert(error);
                        None
                    }
                }
            });
            let Some((clip, expected_hash)) = parsed_target.as_ref() else {
                // A phantom scan hit, not a fatal dictionary error.
                continue;
            };
            // The entry hash must name the clip, or the lookup index would lie
            // (a bogus early entry must not shadow the genuine one).
            if entry.hash != *expected_hash {
                continue;
            }
            // Two distinct clips cannot share one lookup key.
            if !accepted_hashes.insert(entry.hash) {
                return Err(YcdError::DuplicateClipHash(entry.hash));
            }
            accepted_targets.insert(entry.target);
            hash_index.push((entry.hash, clips.len()));
            clips.push(clip.clone());
            // The count can never come back down: stop past the largest
            // plausible declaration instead of parsing every remaining hit.
            if clips.len() > max_declared {
                return Err(clip_count_mismatch(count_bytes, clips.len()));
            }
        }

        if let Err(count_error) = resolve_clip_count(count_bytes, clips.len()) {
            // A specific candidate error only helps when nothing was recovered;
            // otherwise the count mismatch reports what was actually found.
            return Err(if clips.is_empty() {
                first_clip_error.unwrap_or(count_error)
            } else {
                count_error
            });
        }
        Ok(YcdDictionary { clips, hash_index })
    }

    /// Reads a `.ycd` resource out of an RPF archive and parses it.
    ///
    /// Convenience wrapper around [`RpfArchive::read_resource_image_by_path`]
    /// followed by [`YcdDictionary::parse`]. The path must name a `.ycd`
    /// resource; other extensions are rejected before reading.
    pub fn from_rpf_path<R: Read + Seek>(
        archive: &mut RpfArchive<R>,
        path: &str,
    ) -> Result<Self, YcdError> {
        if !path.to_ascii_lowercase().ends_with(".ycd") {
            return Err(YcdError::Malformed("path does not name a .ycd resource"));
        }
        let image = archive.read_resource_image_by_path(path)?;
        Self::parse(&image)
    }

    /// Number of recovered clips.
    pub fn len(&self) -> usize {
        self.clips.len()
    }

    /// True when no clip was recovered.
    pub fn is_empty(&self) -> bool {
        self.clips.is_empty()
    }

    /// Looks up a clip by its Jenkins-OAT name hash.
    pub fn clip_by_hash(&self, hash: u32) -> Option<&YcdClip> {
        self.hash_index
            .iter()
            .find(|(candidate, _)| *candidate == hash)
            .and_then(|&(_, index)| self.clips.get(index))
    }

    /// Looks up a clip by basename (e.g. `roof`), hashing it first.
    pub fn clip_by_name(&self, name: &str) -> Option<&YcdClip> {
        self.clip_by_hash(jenkins_one_at_a_time(name.as_bytes()))
    }
}

/// Errors produced while parsing a `.ycd` dictionary.
#[derive(Debug)]
pub enum YcdError {
    /// The RSC7 container or memory image was invalid.
    Rage(RageError),
    /// The RPF archive could not be read.
    Rpf(RpfError),
    /// A record extends past the end of the memory image.
    Truncated {
        /// Record or field being read.
        what: &'static str,
        /// Image offset the read started at.
        offset: usize,
        /// Bytes the read needed.
        size: usize,
        /// Bytes the image has.
        len: usize,
    },
    /// A structure pointer did not resolve inside the memory image.
    ///
    /// Pointers with a non-zero high half and pointers into the graphics arena
    /// are rejected here as well: every observed dictionary pointer is a
    /// zero-extended system-arena pointer.
    BadPointer {
        /// Field holding the pointer.
        field: &'static str,
        /// The pointer value.
        pointer: u64,
    },
    /// The recovered clip count matches neither plausible root reading.
    ///
    /// The root's `+0x20..+0x24` bytes can be read as two `u8`s (count,
    /// capacity) or as two `u16`s. The local population (`01 01 00 00`) is
    /// consistent with the `u8` reading; a multi-clip specimen is needed to
    /// settle the width.
    ClipCountMismatch {
        /// Clips recovered from hash entries.
        recovered: usize,
        /// `u8` reading of `+0x20`.
        count8: u8,
        /// `u8` reading of `+0x21`.
        capacity8: u8,
        /// `u16` reading of `+0x20..+0x22`.
        count16: u16,
        /// `u16` reading of `+0x22..+0x24`.
        capacity16: u16,
    },
    /// Two distinct clip records carry the same Jenkins-OAT name hash.
    DuplicateClipHash(u32),
    /// A clip name has no NUL terminator within the length cap.
    BadClipName(u64),
    /// A clip name is NUL-terminated within the cap but is not valid UTF-8.
    BadClipNameEncoding(u64),
    /// The hierarchy's chunk array header is inconsistent.
    BadChunkArray {
        /// Array count.
        count: u16,
        /// Array capacity.
        capacity: u16,
    },
    /// A chunk's declared payload does not fit in the memory image.
    ChunkOutOfBounds {
        /// Image offset of the chunk header.
        offset: usize,
        /// Declared payload size.
        size_a: u32,
        /// Size of the memory image.
        len: usize,
    },
    /// `frameCount != round(duration * 30 + 1)`.
    FrameCountMismatch {
        /// Clip duration in seconds.
        duration: f32,
        /// Frame count stored in the hierarchy.
        frame_count: u16,
        /// Frame count implied by the duration.
        expected: u32,
    },
    /// `sizeB != sizeA + 32` in a chunk header.
    ChunkSizeMismatch {
        /// Stored payload size.
        size_a: u32,
        /// Stored header+payload size.
        size_b: u32,
    },
    /// The chunk frame counts do not cover the clip with shared boundaries.
    ChunkFrameSumMismatch {
        /// Total clip frame count.
        frame_count: u16,
        /// Number of chunks.
        chunks: usize,
        /// Sum of the chunk frame counts.
        summed: u32,
        /// Sum the clip implies: `frameCount + chunks - 1`.
        expected: u32,
    },
    /// A record is structurally valid but semantically unexpected.
    Malformed(&'static str),
}

impl From<RageError> for YcdError {
    fn from(error: RageError) -> Self {
        YcdError::Rage(error)
    }
}

impl From<RpfError> for YcdError {
    fn from(error: RpfError) -> Self {
        YcdError::Rpf(error)
    }
}

impl fmt::Display for YcdError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            YcdError::Rage(error) => write!(f, "YCD resource error: {error}"),
            YcdError::Rpf(error) => write!(f, "YCD archive error: {error}"),
            YcdError::Truncated {
                what,
                offset,
                size,
                len,
            } => write!(
                f,
                "YCD truncated: '{what}' at offset 0x{offset:X} needs {size} bytes, \
                 but the image is only {len} bytes"
            ),
            YcdError::BadPointer { field, pointer } => {
                write!(
                    f,
                    "YCD {field} 0x{pointer:016X} is outside the memory image"
                )
            }
            YcdError::ClipCountMismatch {
                recovered,
                count8,
                capacity8,
                count16,
                capacity16,
            } => write!(
                f,
                "YCD dictionary recovered {recovered} clips; root bytes read as \
                 u8 ({count8}, {capacity8}) or u16 ({count16}, {capacity16})"
            ),
            YcdError::DuplicateClipHash(hash) => write!(
                f,
                "YCD dictionary has two distinct clips under name hash 0x{hash:08X}"
            ),
            YcdError::BadClipName(pointer) => write!(
                f,
                "YCD clip name at 0x{pointer:016X} has no NUL terminator within \
                 {MAX_CLIP_NAME_LEN} bytes"
            ),
            YcdError::BadClipNameEncoding(pointer) => write!(
                f,
                "YCD clip name at 0x{pointer:016X} is not valid UTF-8"
            ),
            YcdError::BadChunkArray { count, capacity } => {
                write!(
                    f,
                    "YCD chunk array has count {count} and capacity {capacity}"
                )
            }
            YcdError::ChunkOutOfBounds {
                offset,
                size_a,
                len,
            } => write!(
                f,
                "YCD chunk at 0x{offset:X} declares {size_a} payload bytes, \
                 beyond the {len}-byte image"
            ),
            YcdError::FrameCountMismatch {
                duration,
                frame_count,
                expected,
            } => write!(
                f,
                "YCD clip of {duration} s stores {frame_count} frames, expected {expected}"
            ),
            YcdError::ChunkSizeMismatch { size_a, size_b } => {
                write!(f, "YCD chunk sizeB {size_b} != sizeA {size_a} + 32")
            }
            YcdError::ChunkFrameSumMismatch {
                frame_count,
                chunks,
                summed,
                expected,
            } => write!(
                f,
                "YCD {chunks} chunks sum to {summed} frames, expected {expected} \
                 for a {frame_count}-frame clip"
            ),
            YcdError::Malformed(what) => write!(f, "malformed YCD dictionary: {what}"),
        }
    }
}

impl std::error::Error for YcdError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            YcdError::Rage(error) => Some(error),
            YcdError::Rpf(error) => Some(error),
            _ => None,
        }
    }
}

/// One recovered hash-map entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct RawHashEntry {
    /// Jenkins-OAT name hash.
    hash: u32,
    /// Resolved image offset of the referenced record.
    target: usize,
}

/// True when `offset` holds the full observed vftable word for `tag`.
///
/// The whole 64-bit word is compared, not just the class tag: the high half is
/// part of the stored signature (see [`VFTABLE_HIGH`]).
fn has_record_tag(image: &RageImage, offset: usize, tag: u32) -> bool {
    image.u64_at(offset) == Some(vftable_word(tag))
}

/// Recovers hash entries of the observed 16-byte shape.
///
/// The bucket-slot array encoding was never decoded, so entries are found by
/// scanning every 4-byte-aligned window for `{ hash != 0; reserved == 0;
/// pointer }` where the pointer is a zero-extended system-arena pointer that
/// resolves to a record starting with an observed `gr::AnimClip` or
/// `gr::AnimHierarchy` vftable word. Requiring the full vftable word (tag and
/// high half) keeps false positives out of random data.
fn scan_hash_entries(image: &RageImage) -> Vec<RawHashEntry> {
    let mut entries = Vec::new();
    let mut seen: HashSet<RawHashEntry> = HashSet::new();
    let len = image.image.len();
    let mut offset = YCD_ROOT_SIZE;
    while offset + YCD_HASH_ENTRY_SIZE <= len {
        let candidate = (
            image.u32_at(offset),
            image.u32_at(offset + 4),
            image.u64_at(offset + 8),
        );
        offset += 4;

        let (Some(hash), Some(reserved), Some(pointer)) = candidate else {
            continue;
        };
        if hash == 0 || reserved != 0 || pointer >> 32 != 0 {
            continue;
        }
        let Some(target) = image.system_ptr(pointer) else {
            continue;
        };
        if !has_record_tag(image, target, ANIM_CLIP_VFTABLE)
            && !has_record_tag(image, target, ANIM_HIERARCHY_VFTABLE)
        {
            continue;
        }
        if seen.insert(RawHashEntry { hash, target }) {
            entries.push(RawHashEntry { hash, target });
        }
    }
    entries
}

/// Parses one clip record, its hierarchy and the chunk headers.
fn parse_clip(image: &RageImage, offset: usize) -> Result<YcdClip, YcdError> {
    let name_pointer = read_u64(image, offset + 0x18, "clip name pointer")?;
    let name = read_clip_name(image, name_pointer)?;

    let duration = read_f32(image, offset + 0x5C, "clip duration")?;
    if !duration.is_finite() || duration < 0.0 {
        return Err(YcdError::Malformed(
            "clip duration is not a finite, non-negative number",
        ));
    }

    let hierarchy_pointer = read_u64(image, offset + 0x50, "clip hierarchy pointer")?;
    let hierarchy = resolve_system(image, hierarchy_pointer, "clip hierarchy pointer")?;
    if read_u64(image, hierarchy, "hierarchy vftable")? != vftable_word(ANIM_HIERARCHY_VFTABLE) {
        return Err(YcdError::Malformed(
            "clip hierarchy record has an unexpected vftable word",
        ));
    }

    let frame_count = read_u16(image, hierarchy + 0x14, "hierarchy frame count")?;
    let hierarchy_duration = read_f32(image, hierarchy + 0x18, "hierarchy duration")?;
    if hierarchy_duration != duration {
        return Err(YcdError::Malformed(
            "hierarchy duration differs from its clip duration",
        ));
    }

    let chunk_array_pointer = read_u64(image, hierarchy + 0x40, "hierarchy chunk array")?;
    let chunk_count = read_u16(image, hierarchy + 0x48, "hierarchy chunk count")?;
    let chunk_capacity = read_u16(image, hierarchy + 0x4A, "hierarchy chunk capacity")?;
    if chunk_count == 0
        || chunk_count > chunk_capacity
        || usize::from(chunk_count) > MAX_CLIP_CHUNKS
    {
        return Err(YcdError::BadChunkArray {
            count: chunk_count,
            capacity: chunk_capacity,
        });
    }

    let array = resolve_system(image, chunk_array_pointer, "hierarchy chunk array")?;
    let mut chunks = Vec::with_capacity(usize::from(chunk_count));
    for index in 0..usize::from(chunk_count) {
        let pointer = read_u64(image, array + index * 8, "chunk pointer")?;
        let chunk = resolve_system(image, pointer, "chunk pointer")?;
        chunks.push(parse_chunk(image, chunk)?);
    }

    let expected = expected_frame_count(duration).ok_or(YcdError::Malformed(
        "clip duration has no representable frame count",
    ))?;
    if expected != u32::from(frame_count) {
        return Err(YcdError::FrameCountMismatch {
            duration,
            frame_count,
            expected,
        });
    }

    let summed: u32 = chunks
        .iter()
        .map(|chunk| u32::from(chunk.frame_count))
        .sum();
    let expected_sum = u32::from(frame_count) + chunks.len() as u32 - 1;
    if summed != expected_sum {
        return Err(YcdError::ChunkFrameSumMismatch {
            frame_count,
            chunks: chunks.len(),
            summed,
            expected: expected_sum,
        });
    }

    Ok(YcdClip {
        name,
        duration,
        frame_count,
        chunks,
    })
}

/// Reads a clip name string with an explicit length cap.
///
/// The pointer must be a zero-extended system-arena pointer (the only arena
/// observed for dictionary records) and the NUL terminator must occur within
/// [`MAX_CLIP_NAME_LEN`] bytes. A pointer that does not resolve (or carries
/// non-zero high bits) is reported as [`YcdError::BadPointer`]; a resolved
/// pointer with no terminator inside the cap is [`YcdError::BadClipName`], and
/// a terminated but non-UTF-8 name is [`YcdError::BadClipNameEncoding`], so the
/// two faults stay distinguishable during corrupted-image triage.
fn read_clip_name(image: &RageImage, pointer: u64) -> Result<String, YcdError> {
    let offset = resolve_system(image, pointer, "clip name pointer")?;
    let rest = &image.image[offset..];
    let window = &rest[..rest.len().min(MAX_CLIP_NAME_LEN + 1)];
    let end = window
        .iter()
        .position(|&byte| byte == 0)
        .ok_or(YcdError::BadClipName(pointer))?;
    std::str::from_utf8(&window[..end])
        .map(str::to_string)
        .map_err(|_| YcdError::BadClipNameEncoding(pointer))
}

/// Parses one 40-byte chunk header.
fn parse_chunk(image: &RageImage, offset: usize) -> Result<YcdChunkHeader, YcdError> {
    if offset
        .checked_add(YCD_CHUNK_HEADER_SIZE)
        .is_none_or(|end| end > image.len())
    {
        return Err(YcdError::Truncated {
            what: "chunk header",
            offset,
            size: YCD_CHUNK_HEADER_SIZE,
            len: image.len(),
        });
    }
    let size_a = read_u32(image, offset + 0x04, "chunk sizeA")?;
    let size_c = read_u32(image, offset + 0x0C, "chunk sizeC")?;
    let size_b = read_u32(image, offset + 0x10, "chunk sizeB")?;
    let frame_count = read_u16(image, offset + 0x16, "chunk frame count")?;

    if size_a.checked_add(32) != Some(size_b) {
        return Err(YcdError::ChunkSizeMismatch { size_a, size_b });
    }
    if size_a == 0 {
        return Err(YcdError::Malformed("chunk payload sizeA is zero"));
    }
    if size_c > size_a {
        return Err(YcdError::Malformed(
            "chunk f32 section (sizeC) is larger than the total payload (sizeA)",
        ));
    }
    let end = offset
        .checked_add(YCD_CHUNK_HEADER_SIZE)
        .and_then(|payload| payload.checked_add(size_a as usize));
    if end.is_none_or(|end| end > image.len()) {
        return Err(YcdError::ChunkOutOfBounds {
            offset,
            size_a,
            len: image.len(),
        });
    }

    Ok(YcdChunkHeader {
        size_a,
        size_b,
        size_c,
        frame_count,
    })
}

/// The two readings of the root count/capacity bytes: `(u8 count, u8
/// capacity)` and `(u16 count, u16 capacity)`.
fn clip_count_readings(bytes: [u8; 4]) -> ((u8, u8), (u16, u16)) {
    (
        (bytes[0], bytes[1]),
        (
            u16::from_le_bytes([bytes[0], bytes[1]]),
            u16::from_le_bytes([bytes[2], bytes[3]]),
        ),
    )
}

/// Largest clip count any self-consistent root reading declares.
///
/// Used to stop the scan as soon as more clips than that have been accepted:
/// the count can never come back down.
fn max_plausible_clip_count(bytes: [u8; 4]) -> usize {
    let ((count8, capacity8), (count16, capacity16)) = clip_count_readings(bytes);
    let mut max = 0usize;
    if count8 <= capacity8 {
        max = max.max(usize::from(count8));
    }
    if count16 <= capacity16 {
        max = max.max(usize::from(count16));
    }
    max
}

/// Builds the count-mismatch error for a root byte quadruple.
fn clip_count_mismatch(bytes: [u8; 4], recovered: usize) -> YcdError {
    let ((count8, capacity8), (count16, capacity16)) = clip_count_readings(bytes);
    YcdError::ClipCountMismatch {
        recovered,
        count8,
        capacity8,
        count16,
        capacity16,
    }
}

/// Accepts the recovered clip count when either root reading declares it.
///
/// The `u8` reading wins when both match (they can only both match when the
/// readings agree on the count).
fn resolve_clip_count(bytes: [u8; 4], recovered: usize) -> Result<(), YcdError> {
    let ((count8, capacity8), (count16, capacity16)) = clip_count_readings(bytes);
    let recovered_u32 = u32::try_from(recovered).unwrap_or(u32::MAX);
    if count8 <= capacity8 && u32::from(count8) == recovered_u32 {
        return Ok(());
    }
    if count16 <= capacity16 && u32::from(count16) == recovered_u32 {
        return Ok(());
    }
    Err(clip_count_mismatch(bytes, recovered))
}

/// Reads a little-endian `u8`, reporting image truncation as a typed error.
fn read_u8(image: &RageImage, offset: usize, what: &'static str) -> Result<u8, YcdError> {
    image.u8_at(offset).ok_or(YcdError::Truncated {
        what,
        offset,
        size: 1,
        len: image.len(),
    })
}

/// Reads a little-endian `u16`, reporting image truncation as a typed error.
fn read_u16(image: &RageImage, offset: usize, what: &'static str) -> Result<u16, YcdError> {
    image.u16_at(offset).ok_or(YcdError::Truncated {
        what,
        offset,
        size: 2,
        len: image.len(),
    })
}

/// Reads a little-endian `u32`, reporting image truncation as a typed error.
fn read_u32(image: &RageImage, offset: usize, what: &'static str) -> Result<u32, YcdError> {
    image.u32_at(offset).ok_or(YcdError::Truncated {
        what,
        offset,
        size: 4,
        len: image.len(),
    })
}

/// Reads a little-endian `u64`, reporting image truncation as a typed error.
fn read_u64(image: &RageImage, offset: usize, what: &'static str) -> Result<u64, YcdError> {
    image.u64_at(offset).ok_or(YcdError::Truncated {
        what,
        offset,
        size: 8,
        len: image.len(),
    })
}

/// Reads a little-endian `f32`, reporting image truncation as a typed error.
fn read_f32(image: &RageImage, offset: usize, what: &'static str) -> Result<f32, YcdError> {
    image.f32_at(offset).ok_or(YcdError::Truncated {
        what,
        offset,
        size: 4,
        len: image.len(),
    })
}

/// Resolves a system-arena pointer or reports it as a typed error.
///
/// The high 32 bits must be zero: real stored pointers are zero-extended on
/// x64, and ignoring the high half would accept garbage in packed fields that
/// merely contain a pointer-shaped low word.
fn resolve_system(image: &RageImage, pointer: u64, field: &'static str) -> Result<usize, YcdError> {
    if pointer >> 32 != 0 {
        return Err(YcdError::BadPointer { field, pointer });
    }
    image
        .system_ptr(pointer)
        .ok_or(YcdError::BadPointer { field, pointer })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rage::{
        RageHeader, RAGE_GRAPHICS_BASE, RAGE_SYSTEM_BASE, RSC7_ALT_MAGIC, RSC7_MAGIC,
    };
    use crate::rpf::{create_synthetic_resource_rpf, RpfEntry, SyntheticResourceEntry};
    use std::io::{Read, Seek, SeekFrom};
    use std::time::{Duration, Instant};

    const IMAGE_SIZE: usize = 0x4000;
    // Per-record regions: enough room for four clips without overlap.
    const NAME_BASE: usize = 0x100;
    const NAME_STRIDE: usize = 0x40;
    const CLIP_BASE: usize = 0x800;
    const CLIP_STRIDE: usize = 0x100;
    const HIERARCHY_BASE: usize = 0x1000;
    const HIERARCHY_STRIDE: usize = 0x100;
    const ARRAY_BASE: usize = 0x1800;
    const ARRAY_STRIDE: usize = 0x20;
    const CHUNK_BASE: usize = 0x2000;
    const CHUNK_STRIDE: usize = 0x100;
    const ENTRY_BASE: usize = 0x3000;
    const ENTRY_STRIDE: usize = 0x20;

    // Records of the first clip, used by the direct parse_* unit tests.
    const NAME_AT: usize = NAME_BASE;
    const CLIP_AT: usize = CLIP_BASE;
    const HIERARCHY_AT: usize = HIERARCHY_BASE;

    struct SyntheticClip<'a> {
        name: &'a str,
        hash_name: &'a str,
        duration: f32,
        chunk_frames: &'a [u16],
    }

    fn system_pointer(offset: usize) -> u64 {
        RAGE_SYSTEM_BASE + offset as u64
    }

    fn write_u16(image: &mut [u8], offset: usize, value: u16) {
        image[offset..offset + 2].copy_from_slice(&value.to_le_bytes());
    }

    fn write_u32(image: &mut [u8], offset: usize, value: u32) {
        image[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
    }

    fn write_u64(image: &mut [u8], offset: usize, value: u64) {
        image[offset..offset + 8].copy_from_slice(&value.to_le_bytes());
    }

    fn write_f32(image: &mut [u8], offset: usize, value: f32) {
        image[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
    }

    fn write_entry(image: &mut [u8], offset: usize, hash: u32, target: usize) {
        write_u32(image, offset, hash);
        write_u32(image, offset + 4, 0);
        write_u64(image, offset + 8, system_pointer(target));
    }

    /// Builds a dictionary image matching the observed layout.
    ///
    /// `count_bytes` is written verbatim at root `+0x20`.
    fn build_image(clips: &[SyntheticClip<'_>], count_bytes: [u8; 4]) -> Vec<u8> {
        let mut image = vec![0u8; IMAGE_SIZE];
        write_u32(&mut image, 0, ANIM_DICTIONARY_VFTABLE);
        write_u32(&mut image, 4, 1);
        image[0x20..0x24].copy_from_slice(&count_bytes);

        for (index, clip) in clips.iter().enumerate() {
            let name_at = NAME_BASE + index * NAME_STRIDE;
            let clip_at = CLIP_BASE + index * CLIP_STRIDE;
            let hierarchy_at = HIERARCHY_BASE + index * HIERARCHY_STRIDE;
            let array_at = ARRAY_BASE + index * ARRAY_STRIDE;
            let chunk_base = CHUNK_BASE + index * CHUNK_STRIDE;
            let entry_at = ENTRY_BASE + index * ENTRY_STRIDE;

            assert!(clip.name.len() < NAME_STRIDE);
            image[name_at..name_at + clip.name.len()].copy_from_slice(clip.name.as_bytes());

            write_u32(&mut image, clip_at, ANIM_CLIP_VFTABLE);
            write_u32(&mut image, clip_at + 4, 1);
            write_u64(&mut image, clip_at + 0x18, system_pointer(name_at));
            write_u64(&mut image, clip_at + 0x50, system_pointer(hierarchy_at));
            write_f32(&mut image, clip_at + 0x5C, clip.duration);

            write_u32(&mut image, hierarchy_at, ANIM_HIERARCHY_VFTABLE);
            write_u32(&mut image, hierarchy_at + 4, 1);
            write_u16(&mut image, hierarchy_at + 0x10, 0x0101);
            write_u16(
                &mut image,
                hierarchy_at + 0x14,
                expected_frame_count(clip.duration).expect("finite duration") as u16,
            );
            write_f32(&mut image, hierarchy_at + 0x18, clip.duration);
            write_u64(&mut image, hierarchy_at + 0x40, system_pointer(array_at));
            write_u16(
                &mut image,
                hierarchy_at + 0x48,
                clip.chunk_frames.len() as u16,
            );
            write_u16(
                &mut image,
                hierarchy_at + 0x4A,
                clip.chunk_frames.len() as u16,
            );

            for (chunk_index, &frames) in clip.chunk_frames.iter().enumerate() {
                let chunk = chunk_base + chunk_index * 0x40;
                write_u64(
                    &mut image,
                    array_at + chunk_index * 8,
                    system_pointer(chunk),
                );
                write_u32(&mut image, chunk, 0xDEAD_BEEF); // chunk hash: not decoded
                write_u32(&mut image, chunk + 0x04, 0x100 + chunk_index as u32);
                write_u32(&mut image, chunk + 0x0C, 0x20);
                write_u32(&mut image, chunk + 0x10, 0x100 + chunk_index as u32 + 32);
                write_u16(&mut image, chunk + 0x16, frames);
            }

            let hash = jenkins_one_at_a_time(clip.hash_name.as_bytes());
            write_entry(&mut image, entry_at, hash, clip_at);
            write_entry(&mut image, entry_at + 0x10, hash, hierarchy_at);
        }
        image
    }

    /// One-clip dictionary with the verified `u8` count/capacity pair.
    fn build_single(name: &str, hash_name: &str, duration: f32, chunk_frames: &[u16]) -> Vec<u8> {
        build_image(
            &[SyntheticClip {
                name,
                hash_name,
                duration,
                chunk_frames,
            }],
            [1, 1, 0, 0],
        )
    }

    fn synthetic_image(image: Vec<u8>) -> RageImage {
        RageImage {
            header: RageHeader {
                magic: RSC7_MAGIC,
                version: 0,
                system_flags: 0,
                graphics_flags: 0,
            },
            image,
        }
    }

    fn roof_image() -> Vec<u8> {
        build_single("pack:/roof.clip", "roof", 1.7, &[52])
    }

    #[test]
    fn jenkins_hash_matches_names_observed_in_local_dictionaries() {
        // Scalars quoted in docs/re/format-gaps.md §1.2.
        assert_eq!(jenkins_one_at_a_time(b"drophatch"), 0xB0A5_9EA8);
        assert_eq!(jenkins_one_at_a_time(b"roof"), 0xBC96_A7E5);
        assert_eq!(jenkins_one_at_a_time(b"crane"), 0x5E2E_6CB6);
        // Standard Jenkins vectors.
        assert_eq!(jenkins_one_at_a_time(b""), 0);
        assert_eq!(jenkins_one_at_a_time(b"a"), 0xCA2E_9442);
    }

    #[test]
    fn parses_synthetic_single_clip_dictionary() {
        let dictionary = YcdDictionary::parse(&synthetic_image(roof_image())).expect("parses");

        assert_eq!(dictionary.len(), 1);
        assert!(!dictionary.is_empty());
        let clip = &dictionary.clips[0];
        assert_eq!(clip.name, "pack:/roof.clip");
        assert_eq!(clip.basename(), "roof");
        assert_eq!(clip.duration, 1.7);
        assert_eq!(clip.frame_count, 52);
        assert!(clip.has_expected_frame_count());
        assert!(clip.has_consistent_chunk_frames());
        assert_eq!(
            clip.chunks,
            vec![YcdChunkHeader {
                size_a: 0x100,
                size_b: 0x120,
                size_c: 0x20,
                frame_count: 52,
            }]
        );
        assert!(clip.chunks[0].is_size_consistent());

        assert_eq!(
            dictionary
                .clip_by_name("roof")
                .map(|clip| clip.name.as_str()),
            Some("pack:/roof.clip")
        );
        assert_eq!(
            dictionary
                .clip_by_hash(jenkins_one_at_a_time(b"roof"))
                .map(|clip| clip.name.as_str()),
            Some("pack:/roof.clip")
        );
        assert!(dictionary.clip_by_name("drophatch").is_none());
        assert!(dictionary.clip_by_hash(0).is_none());
    }

    #[test]
    fn duplicate_hash_entries_yield_one_clip() {
        let mut image = roof_image();
        // A second hash map references the same clip record.
        write_entry(
            &mut image,
            ENTRY_BASE + 2 * YCD_HASH_ENTRY_SIZE,
            jenkins_one_at_a_time(b"roof"),
            CLIP_AT,
        );
        let dictionary = YcdDictionary::parse(&synthetic_image(image)).expect("parses");
        assert_eq!(dictionary.len(), 1);
    }

    #[test]
    fn verifies_entry_hash_and_ignores_a_bogus_early_entry() {
        let mut image = roof_image();
        // A bogus entry earlier in the image must not shadow the genuine one.
        write_entry(&mut image, 0x40, 0xDEAD_BEEF, CLIP_AT);
        let dictionary = YcdDictionary::parse(&synthetic_image(image)).expect("parses");

        assert_eq!(dictionary.len(), 1);
        assert!(dictionary.clip_by_name("roof").is_some());
        assert!(dictionary.clip_by_hash(0xDEAD_BEEF).is_none());
    }

    #[test]
    fn skips_an_entry_whose_hash_does_not_name_the_clip() {
        let mut image = roof_image();
        // The only clip entry hashes "drophatch" but points at the "roof" clip.
        write_entry(
            &mut image,
            ENTRY_BASE,
            jenkins_one_at_a_time(b"drophatch"),
            CLIP_AT,
        );
        let error = YcdDictionary::parse(&synthetic_image(image)).unwrap_err();
        assert!(
            matches!(error, YcdError::ClipCountMismatch { .. }),
            "{error}"
        );
    }

    #[test]
    fn phantom_tag_only_record_does_not_abort_the_dictionary() {
        let mut image = roof_image();
        // A clip-tagged record inside a chunk payload, referenced by an entry.
        let phantom = CHUNK_BASE + 0x80;
        write_u32(&mut image, phantom, ANIM_CLIP_VFTABLE);
        write_u32(&mut image, phantom + 4, 1);
        write_entry(
            &mut image,
            ENTRY_BASE + 0x20,
            jenkins_one_at_a_time(b"phantom"),
            phantom,
        );

        let dictionary = YcdDictionary::parse(&synthetic_image(image)).expect("parses");
        assert_eq!(dictionary.len(), 1);
        assert_eq!(dictionary.clips[0].basename(), "roof");
    }

    #[test]
    fn rejects_duplicate_clip_hash_on_distinct_targets() {
        let image = build_image(
            &[
                SyntheticClip {
                    name: "pack:/roof.clip",
                    hash_name: "roof",
                    duration: 1.7,
                    chunk_frames: &[52],
                },
                SyntheticClip {
                    name: "pack:/roof.clip",
                    hash_name: "roof",
                    duration: 2.0,
                    chunk_frames: &[61],
                },
            ],
            [2, 2, 0, 0],
        );
        let error = YcdDictionary::parse(&synthetic_image(image)).unwrap_err();
        assert!(
            matches!(error, YcdError::DuplicateClipHash(hash) if hash == 0xBC96_A7E5),
            "{error}"
        );
    }

    #[test]
    fn parses_multi_chunk_dictionary_with_shared_boundary_frames() {
        // 6.7 s -> 202 frames; two chunks 112 + 91 = 203 = 202 + 2 - 1.
        let image = build_single("pack:/roof.clip", "roof", 6.7, &[112, 91]);
        let dictionary = YcdDictionary::parse(&synthetic_image(image)).expect("parses");
        let clip = &dictionary.clips[0];
        assert_eq!(clip.frame_count, 202);
        assert_eq!(clip.chunks.len(), 2);
        assert_eq!(clip.chunk_frame_sum(), 203);
        assert!(clip.has_consistent_chunk_frames());

        // 10.7 s -> 322 frames; three chunks 112 + 112 + 100 = 324 = 322 + 3 - 1.
        let image = build_single("pack:/roof.clip", "roof", 10.7, &[112, 112, 100]);
        let dictionary = YcdDictionary::parse(&synthetic_image(image)).expect("parses");
        let clip = &dictionary.clips[0];
        assert_eq!(clip.frame_count, 322);
        assert_eq!(clip.chunk_frame_sum(), 324);
        assert!(clip.has_consistent_chunk_frames());
    }

    #[test]
    fn root_count_accepts_both_u8_and_u16_layouts() {
        // u8 layout (the local population): 1 clip, capacity 1.
        assert!(resolve_clip_count([1, 1, 0, 0], 1).is_ok());
        // u16 layout: 2 clips, capacity 2.
        assert!(resolve_clip_count([2, 0, 2, 0], 2).is_ok());
        // u16 layout with 256 clips: both readings are self-consistent and
        // only the recovered count disambiguates them.
        assert!(resolve_clip_count([0, 1, 0, 1], 256).is_ok());
        assert!(resolve_clip_count([0, 1, 0, 1], 0).is_ok());
        // Neither reading explains one clip.
        assert!(resolve_clip_count([2, 0, 2, 0], 1).is_err());
        assert!(resolve_clip_count([0xFF, 0xFF, 0xFF, 0xFF], 0).is_err());
    }

    #[test]
    fn parses_two_clips_declared_with_the_u16_layout() {
        let image = build_image(
            &[
                SyntheticClip {
                    name: "pack:/roof.clip",
                    hash_name: "roof",
                    duration: 1.7,
                    chunk_frames: &[52],
                },
                SyntheticClip {
                    name: "pack:/drophatch.clip",
                    hash_name: "drophatch",
                    duration: 2.0,
                    chunk_frames: &[61],
                },
            ],
            [2, 0, 2, 0],
        );
        let dictionary = YcdDictionary::parse(&synthetic_image(image)).expect("parses");
        assert_eq!(dictionary.len(), 2);
        assert!(dictionary.clip_by_name("roof").is_some());
        assert!(dictionary.clip_by_name("drophatch").is_some());
    }

    #[test]
    fn rejects_truncated_dictionary_root() {
        let mut image = roof_image();
        image.truncate(0x20);
        let error = YcdDictionary::parse(&synthetic_image(image)).unwrap_err();
        assert!(matches!(error, YcdError::Truncated { .. }), "{error}");
    }

    #[test]
    fn rejects_non_rsc7_header() {
        let mut image = synthetic_image(roof_image());
        image.header.magic = 0;
        let error = YcdDictionary::parse(&image).unwrap_err();
        assert!(
            matches!(error, YcdError::Rage(RageError::BadMagic(0))),
            "{error}"
        );
    }

    #[test]
    fn rejects_image_without_a_dictionary_root() {
        // A zeroed resource with declared count 0 must not parse as an empty
        // dictionary.
        let error = YcdDictionary::parse(&synthetic_image(vec![0u8; 0x1000])).unwrap_err();
        assert!(matches!(error, YcdError::Malformed(_)), "{error}");

        let mut image = roof_image();
        write_u32(&mut image, 0, 0xDEAD_BEEF);
        let error = YcdDictionary::parse(&synthetic_image(image)).unwrap_err();
        assert!(matches!(error, YcdError::Malformed(_)), "{error}");
    }

    #[test]
    fn rejects_root_count_that_matches_no_reading() {
        let mut image = roof_image();
        image[0x20] = 2;
        image[0x21] = 1;
        let error = YcdDictionary::parse(&synthetic_image(image)).unwrap_err();
        assert!(
            matches!(error, YcdError::ClipCountMismatch { .. }),
            "{error}"
        );
    }

    #[test]
    fn rejects_undeclared_clip_when_hash_entries_are_missing() {
        let mut image = roof_image();
        let entries = ENTRY_BASE..ENTRY_BASE + 2 * YCD_HASH_ENTRY_SIZE;
        for byte in &mut image[entries] {
            *byte = 0;
        }
        let error = YcdDictionary::parse(&synthetic_image(image)).unwrap_err();
        assert!(
            matches!(
                error,
                YcdError::ClipCountMismatch {
                    recovered: 0,
                    count8: 1,
                    ..
                }
            ),
            "{error}"
        );
    }

    #[test]
    fn rejects_clip_name_that_is_not_utf8() {
        let mut image = roof_image();
        image[NAME_AT] = 0xFF;
        image[NAME_AT + 1] = 0;
        let error = parse_clip(&synthetic_image(image), CLIP_AT).unwrap_err();
        // Terminated but invalid UTF-8 is its own variant, not the missing-NUL one.
        assert!(
            matches!(error, YcdError::BadClipNameEncoding(_)),
            "{error}"
        );
    }

    #[test]
    fn rejects_overlong_clip_name() {
        let mut image = roof_image();
        let long = vec![b'a'; MAX_CLIP_NAME_LEN + 100];
        image[NAME_AT..NAME_AT + long.len()].copy_from_slice(&long);
        image[NAME_AT + long.len()] = 0;
        let error = parse_clip(&synthetic_image(image), CLIP_AT).unwrap_err();
        assert!(matches!(error, YcdError::BadClipName(_)), "{error}");
    }

    #[test]
    fn rejects_unresolvable_hierarchy_pointer() {
        let mut image = roof_image();
        write_u64(
            &mut image,
            CLIP_AT + 0x50,
            RAGE_SYSTEM_BASE + IMAGE_SIZE as u64,
        );
        let error = parse_clip(&synthetic_image(image), CLIP_AT).unwrap_err();
        assert!(matches!(error, YcdError::BadPointer { .. }), "{error}");
    }

    #[test]
    fn rejects_pointer_with_nonzero_high_bits() {
        let mut image = roof_image();
        let low = (RAGE_SYSTEM_BASE + HIERARCHY_AT as u64) as u32;
        write_u64(
            &mut image,
            CLIP_AT + 0x50,
            0xDEAD_BEEF_0000_0000 | u64::from(low),
        );
        let error = parse_clip(&synthetic_image(image), CLIP_AT).unwrap_err();
        assert!(matches!(error, YcdError::BadPointer { .. }), "{error}");
    }

    #[test]
    fn rejects_name_pointer_with_nonzero_high_bits() {
        let mut image = roof_image();
        let low = (RAGE_SYSTEM_BASE + NAME_AT as u64) as u32;
        write_u64(&mut image, CLIP_AT + 0x18, 0xFFFF_FFFF_0000_0000 | u64::from(low));
        let error = parse_clip(&synthetic_image(image), CLIP_AT).unwrap_err();
        assert!(matches!(error, YcdError::BadPointer { .. }), "{error}");
    }

    #[test]
    fn hash_entry_pointer_with_nonzero_high_bits_is_not_accepted() {
        let mut image = roof_image();
        // Same hash and target as the genuine entry, but garbage in the high
        // half of the pointer: the scan must not accept it.
        let pointer = system_pointer(CLIP_AT) | 0xDEAD_BEEF_0000_0000;
        write_u32(&mut image, ENTRY_BASE, jenkins_one_at_a_time(b"roof"));
        write_u32(&mut image, ENTRY_BASE + 4, 0);
        write_u64(&mut image, ENTRY_BASE + 8, pointer);
        let error = YcdDictionary::parse(&synthetic_image(image)).unwrap_err();
        assert!(
            matches!(error, YcdError::ClipCountMismatch { recovered: 0, .. }),
            "{error}"
        );
    }

    #[test]
    fn rejects_name_pointer_in_the_graphics_arena() {
        let mut image = roof_image();
        write_u64(
            &mut image,
            CLIP_AT + 0x18,
            RAGE_GRAPHICS_BASE + NAME_AT as u64,
        );
        let error = parse_clip(&synthetic_image(image), CLIP_AT).unwrap_err();
        assert!(matches!(error, YcdError::BadPointer { .. }), "{error}");
    }

    #[test]
    fn clip_name_faults_map_to_distinct_error_variants() {
        // Unresolvable pointer.
        let mut image = roof_image();
        write_u64(
            &mut image,
            CLIP_AT + 0x18,
            RAGE_SYSTEM_BASE + IMAGE_SIZE as u64,
        );
        let error = parse_clip(&synthetic_image(image), CLIP_AT).unwrap_err();
        assert!(matches!(error, YcdError::BadPointer { .. }), "{error}");

        // Terminated but invalid UTF-8.
        let mut image = roof_image();
        image[NAME_AT] = 0xFF;
        image[NAME_AT + 1] = 0;
        let error = parse_clip(&synthetic_image(image), CLIP_AT).unwrap_err();
        assert!(
            matches!(error, YcdError::BadClipNameEncoding(_)),
            "{error}"
        );

        // No NUL terminator within the cap.
        let mut image = roof_image();
        let long = vec![b'a'; MAX_CLIP_NAME_LEN + 100];
        image[NAME_AT..NAME_AT + long.len()].copy_from_slice(&long);
        image[NAME_AT + long.len()] = 0;
        let error = parse_clip(&synthetic_image(image), CLIP_AT).unwrap_err();
        assert!(matches!(error, YcdError::BadClipName(_)), "{error}");
    }

    #[test]
    fn parse_surfaces_the_first_clip_error_when_the_count_cannot_resolve() {
        // The only clip has a terminated but non-UTF-8 name, so nothing is
        // recovered and the declared count (1) cannot resolve. The public API
        // must report the specific record error, not just the count mismatch.
        let mut image = roof_image();
        image[NAME_AT] = 0xFF;
        image[NAME_AT + 1] = 0;
        let error = YcdDictionary::parse(&synthetic_image(image)).unwrap_err();
        assert!(
            matches!(error, YcdError::BadClipNameEncoding(_)),
            "{error}"
        );

        // Same for a name with no terminator inside the cap.
        let mut image = roof_image();
        let long = vec![b'a'; MAX_CLIP_NAME_LEN + 100];
        image[NAME_AT..NAME_AT + long.len()].copy_from_slice(&long);
        image[NAME_AT + long.len()] = 0;
        let error = YcdDictionary::parse(&synthetic_image(image)).unwrap_err();
        assert!(matches!(error, YcdError::BadClipName(_)), "{error}");
    }

    /// Adds a clip-tagged phantom record with a terminated non-UTF-8 name and
    /// an entry hash naming it. Returns the entry offset used.
    fn add_bad_name_phantom(image: &mut [u8], entry_at: usize, record: usize, name: usize) {
        image[name] = 0xFF;
        image[name + 1] = 0;
        write_u32(image, record, ANIM_CLIP_VFTABLE);
        write_u32(image, record + 4, 1);
        write_u64(image, record + 0x18, system_pointer(name));
        write_entry(
            image,
            entry_at,
            jenkins_one_at_a_time(b"phantom"),
            record,
        );
    }

    #[test]
    fn parse_reports_the_count_mismatch_when_clips_were_recovered() {
        // One genuine clip recovered, declared count 2, plus a phantom whose
        // record fails with BadClipNameEncoding. The count mismatch carries the
        // recovered/declared numbers, so it must win over the phantom error.
        let mut image = roof_image();
        add_bad_name_phantom(
            &mut image,
            ENTRY_BASE + 0x20,
            CHUNK_BASE + 0x80,
            NAME_BASE + NAME_STRIDE,
        );
        image[0x20] = 2;
        image[0x21] = 2;
        let error = YcdDictionary::parse(&synthetic_image(image)).unwrap_err();
        assert!(
            matches!(
                error,
                YcdError::ClipCountMismatch {
                    recovered: 1,
                    count8: 2,
                    ..
                }
            ),
            "{error}"
        );
    }

    #[test]
    fn parse_reports_the_count_mismatch_on_the_early_bail_path() {
        // Two genuine clips but the root declares one, with a phantom error
        // recorded first (its entry sits before the genuine entries). The
        // early bail must report the count mismatch, not the phantom.
        let mut image = build_image(
            &[
                SyntheticClip {
                    name: "pack:/roof.clip",
                    hash_name: "roof",
                    duration: 1.7,
                    chunk_frames: &[52],
                },
                SyntheticClip {
                    name: "pack:/drophatch.clip",
                    hash_name: "drophatch",
                    duration: 2.0,
                    chunk_frames: &[61],
                },
            ],
            [1, 1, 0, 0],
        );
        add_bad_name_phantom(&mut image, 0x40, CHUNK_BASE + 0x80, NAME_BASE + 2 * NAME_STRIDE);
        let error = YcdDictionary::parse(&synthetic_image(image)).unwrap_err();
        assert!(
            matches!(
                error,
                YcdError::ClipCountMismatch {
                    recovered: 2,
                    count8: 1,
                    ..
                }
            ),
            "{error}"
        );
    }

    #[test]
    fn parse_prefers_a_resolved_count_over_a_phantom_error() {
        // The phantom fails record validation but the genuine clip resolves the
        // declared count, so the phantom error stays discarded.
        let mut image = roof_image();
        let phantom = CHUNK_BASE + 0x80;
        write_u32(&mut image, phantom, ANIM_CLIP_VFTABLE);
        write_u32(&mut image, phantom + 4, 1);
        write_entry(
            &mut image,
            ENTRY_BASE + 0x20,
            jenkins_one_at_a_time(b"phantom"),
            phantom,
        );
        let dictionary = YcdDictionary::parse(&synthetic_image(image)).expect("parses");
        assert_eq!(dictionary.len(), 1);
    }

    #[test]
    fn rejects_unexpected_hierarchy_vftable() {
        let mut image = roof_image();
        write_u32(&mut image, HIERARCHY_AT, 0xDEAD_BEEF);
        let error = parse_clip(&synthetic_image(image), CLIP_AT).unwrap_err();
        assert!(matches!(error, YcdError::Malformed(_)), "{error}");
    }

    #[test]
    fn record_vftable_high_half_is_part_of_the_signature() {
        // Every observed record stores the full x64 vftable word, e.g.
        // 0x1_405A_4088 for a clip: the low half is the class tag and the high
        // half is 1. Matching only the tag would accept a record whose other
        // four bytes are garbage.

        // Root.
        let mut image = roof_image();
        write_u32(&mut image, 4, 0xDEAD_BEEF);
        let error = YcdDictionary::parse(&synthetic_image(image)).unwrap_err();
        assert!(matches!(error, YcdError::Malformed(_)), "{error}");

        // Clip: a tag-only match must not become a clip.
        let mut image = roof_image();
        write_u32(&mut image, CLIP_AT + 4, 0xDEAD_BEEF);
        let error = YcdDictionary::parse(&synthetic_image(image)).unwrap_err();
        assert!(
            matches!(error, YcdError::ClipCountMismatch { recovered: 0, .. }),
            "{error}"
        );

        // Hierarchy.
        let mut image = roof_image();
        write_u32(&mut image, HIERARCHY_AT + 4, 0xDEAD_BEEF);
        let error = parse_clip(&synthetic_image(image), CLIP_AT).unwrap_err();
        assert!(matches!(error, YcdError::Malformed(_)), "{error}");
    }

    #[test]
    fn rejects_hierarchy_duration_that_differs_from_the_clip() {
        let mut image = roof_image();
        write_f32(&mut image, HIERARCHY_AT + 0x18, 2.0);
        let error = parse_clip(&synthetic_image(image), CLIP_AT).unwrap_err();
        assert!(matches!(error, YcdError::Malformed(_)), "{error}");
    }

    #[test]
    fn rejects_frame_count_inconsistent_with_duration() {
        let mut image = roof_image();
        // Hierarchy still stores 52 frames, but 2.0 s implies 61.
        write_f32(&mut image, CLIP_AT + 0x5C, 2.0);
        write_f32(&mut image, HIERARCHY_AT + 0x18, 2.0);
        let error = parse_clip(&synthetic_image(image), CLIP_AT).unwrap_err();
        assert!(
            matches!(
                error,
                YcdError::FrameCountMismatch {
                    frame_count: 52,
                    expected: 61,
                    ..
                }
            ),
            "{error}"
        );
    }

    #[test]
    fn rejects_non_finite_duration() {
        for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, -1.0] {
            let mut image = roof_image();
            write_f32(&mut image, CLIP_AT + 0x5C, bad);
            write_f32(&mut image, HIERARCHY_AT + 0x18, bad);
            let error = parse_clip(&synthetic_image(image), CLIP_AT).unwrap_err();
            assert!(matches!(error, YcdError::Malformed(_)), "{bad}: {error}");
        }
    }

    #[test]
    fn zero_duration_is_a_one_frame_pose() {
        for duration in [0.0f32, -0.0] {
            let image = build_single("pack:/pose.clip", "pose", duration, &[1]);
            let dictionary = YcdDictionary::parse(&synthetic_image(image)).expect("parses");
            assert_eq!(dictionary.clips[0].frame_count, 1);
            assert_eq!(dictionary.clips[0].expected_frame_count(), Some(1));
        }
    }

    #[test]
    fn expected_frame_count_pins_half_boundaries() {
        assert_eq!(expected_frame_count(1.7), Some(52));
        // Widened f64 intermediates: 11 and 32. Naive f32 arithmetic rounds
        // 10.5 + 1 and 31.5 + 1 away from zero and would give 12 and 33.
        assert_eq!(expected_frame_count(0.35), Some(11));
        assert_eq!(expected_frame_count(1.05), Some(32));
        // No representable frame count rather than a saturating cast.
        assert_eq!(expected_frame_count(f32::NAN), None);
        assert_eq!(expected_frame_count(-1.0), None);
        assert_eq!(expected_frame_count(f32::INFINITY), None);
        assert_eq!(expected_frame_count(1e30), None);
    }

    #[test]
    fn clip_name_length_cap_is_exact() {
        // Exactly MAX_CLIP_NAME_LEN bytes followed by a NUL is accepted.
        let mut image = roof_image();
        let name = vec![b'a'; MAX_CLIP_NAME_LEN];
        image[NAME_AT..NAME_AT + name.len()].copy_from_slice(&name);
        image[NAME_AT + name.len()] = 0;
        let clip = parse_clip(&synthetic_image(image), CLIP_AT).expect("cap-length name parses");
        assert_eq!(clip.name.len(), MAX_CLIP_NAME_LEN);

        // One byte more is rejected: the terminator falls outside the cap.
        let mut image = roof_image();
        let name = vec![b'a'; MAX_CLIP_NAME_LEN + 1];
        image[NAME_AT..NAME_AT + name.len()].copy_from_slice(&name);
        image[NAME_AT + name.len()] = 0;
        let error = parse_clip(&synthetic_image(image), CLIP_AT).unwrap_err();
        assert!(matches!(error, YcdError::BadClipName(_)), "{error}");
    }

    #[test]
    fn rejects_huge_duration_with_a_typed_malformed_error() {
        // 1e30 s is finite and positive, but has no representable frame count;
        // it must not reach the frame-count comparison as a saturated u32.
        let mut image = roof_image();
        write_f32(&mut image, CLIP_AT + 0x5C, 1e30);
        write_f32(&mut image, HIERARCHY_AT + 0x18, 1e30);
        let error = parse_clip(&synthetic_image(image), CLIP_AT).unwrap_err();
        assert!(matches!(error, YcdError::Malformed(_)), "{error}");
        assert_eq!(expected_frame_count(1e30), None);
    }

    #[test]
    fn clip_by_hash_tolerates_a_stale_private_index() {
        // `clips` is public; a caller can shrink it while the private index
        // still points past the end. Lookup must degrade to None, not panic.
        let hash = jenkins_one_at_a_time(b"roof");
        let dictionary = YcdDictionary {
            clips: Vec::new(),
            hash_index: vec![(hash, 7)],
        };
        assert!(dictionary.clip_by_hash(hash).is_none());
        assert!(dictionary.clip_by_name("roof").is_none());
    }

    #[test]
    fn rejects_chunk_size_invariant_violation() {
        let mut image = roof_image();
        write_u32(&mut image, CHUNK_BASE + 0x10, 0x121);
        let error = parse_chunk(&synthetic_image(image), CHUNK_BASE).unwrap_err();
        assert!(
            matches!(
                error,
                YcdError::ChunkSizeMismatch {
                    size_a: 0x100,
                    size_b: 0x121
                }
            ),
            "{error}"
        );
    }

    #[test]
    fn rejects_chunk_section_larger_than_total() {
        let mut image = roof_image();
        write_u32(&mut image, CHUNK_BASE + 0x0C, 0x200);
        let error = parse_chunk(&synthetic_image(image), CHUNK_BASE).unwrap_err();
        assert!(matches!(error, YcdError::Malformed(_)), "{error}");
    }

    #[test]
    fn rejects_empty_chunk_payload() {
        let mut image = roof_image();
        write_u32(&mut image, CHUNK_BASE + 0x04, 0);
        write_u32(&mut image, CHUNK_BASE + 0x10, 32);
        let error = parse_chunk(&synthetic_image(image), CHUNK_BASE).unwrap_err();
        assert!(matches!(error, YcdError::Malformed(_)), "{error}");
    }

    #[test]
    fn rejects_chunk_payload_past_the_image_end() {
        let mut image = roof_image();
        write_u32(&mut image, CHUNK_BASE + 0x04, 1_000_000);
        write_u32(&mut image, CHUNK_BASE + 0x10, 1_000_032);
        let error = parse_chunk(&synthetic_image(image), CHUNK_BASE).unwrap_err();
        assert!(
            matches!(error, YcdError::ChunkOutOfBounds { .. }),
            "{error}"
        );
    }

    #[test]
    fn rejects_truncated_chunk_header() {
        // A chunk header is 40 bytes; 32 bytes of image cannot hold one.
        let image = synthetic_image(vec![0u8; 0x20]);
        let error = parse_chunk(&image, 0).unwrap_err();
        assert!(matches!(error, YcdError::Truncated { .. }), "{error}");
    }

    #[test]
    fn rejects_chunk_frame_sum_mismatch() {
        // 1.7 s -> 52 frames; two chunks of 30 sum to 60, not 53.
        let image = build_single("pack:/roof.clip", "roof", 1.7, &[30, 30]);
        let error = parse_clip(&synthetic_image(image), CLIP_AT).unwrap_err();
        assert!(
            matches!(
                error,
                YcdError::ChunkFrameSumMismatch {
                    frame_count: 52,
                    chunks: 2,
                    summed: 60,
                    expected: 53
                }
            ),
            "{error}"
        );
    }

    #[test]
    fn rejects_chunk_array_count_above_capacity() {
        let mut image = roof_image();
        write_u16(&mut image, HIERARCHY_AT + 0x48, 2);
        let error = parse_clip(&synthetic_image(image), CLIP_AT).unwrap_err();
        assert!(
            matches!(
                error,
                YcdError::BadChunkArray {
                    count: 2,
                    capacity: 1
                }
            ),
            "{error}"
        );
    }

    #[test]
    fn public_helpers_do_not_panic_on_mutated_values() {
        // 70,000 chunks of 65,535 frames overflow u32 but not u64.
        let chunk = YcdChunkHeader {
            size_a: 0,
            size_b: 32,
            size_c: 0,
            frame_count: u16::MAX,
        };
        let clip = YcdClip {
            name: "huge".into(),
            duration: 1.0,
            frame_count: 1,
            chunks: vec![chunk; 70_000],
        };
        assert_eq!(clip.chunk_frame_sum(), 70_000 * u64::from(u16::MAX));
        assert!(!clip.has_consistent_chunk_frames());

        // A caller can clear the public clips field; lookups must not panic.
        let mut dictionary = YcdDictionary::parse(&synthetic_image(roof_image())).expect("parses");
        let hash = jenkins_one_at_a_time(b"roof");
        assert!(dictionary.clip_by_hash(hash).is_some());
        dictionary.clips.clear();
        assert!(dictionary.clip_by_hash(hash).is_none());
    }

    #[test]
    fn hash_entry_scan_stays_linear() {
        fn scan_image(count: usize) -> RageImage {
            let mut image = vec![0u8; 0x100 + count * YCD_HASH_ENTRY_SIZE];
            write_u64(&mut image, 0, vftable_word(ANIM_DICTIONARY_VFTABLE));
            write_u64(&mut image, 0x40, vftable_word(ANIM_HIERARCHY_VFTABLE));
            for index in 0..count {
                write_entry(
                    &mut image,
                    0x100 + index * YCD_HASH_ENTRY_SIZE,
                    index as u32 + 1,
                    0x40,
                );
            }
            synthetic_image(image)
        }
        fn best_of_three(image: &RageImage) -> Duration {
            (0..3)
                .map(|_| {
                    let start = Instant::now();
                    let dictionary = YcdDictionary::parse(image).expect("parses");
                    assert!(dictionary.is_empty());
                    start.elapsed()
                })
                .min()
                .expect("three runs")
        }

        let small = best_of_three(&scan_image(4_000)).max(Duration::from_millis(2));
        let large = best_of_three(&scan_image(16_000));
        // Four times the entries is linear (4x) or quadratic (16x); allow 12x.
        assert!(
            large < small * 12,
            "hash entry scan is not linear: {small:?} for 4k entries, {large:?} for 16k"
        );
    }

    #[test]
    fn from_rpf_path_decodes_a_synthetic_resource() {
        let image = roof_image();
        let archive_bytes = create_synthetic_resource_rpf(&[SyntheticResourceEntry {
            name: "va_test.ycd",
            system_flags: 0x2002_0000,
            graphics_flags: 0xE000_0000,
            image: &image,
        }]);
        let mut archive = RpfArchive::from_bytes(archive_bytes).expect("synthetic RPF parses");

        let dictionary =
            YcdDictionary::from_rpf_path(&mut archive, "va_test.ycd").expect("dictionary parses");
        assert_eq!(dictionary.len(), 1);
        assert_eq!(dictionary.clips[0].basename(), "roof");
    }

    #[test]
    fn from_rpf_path_rejects_non_ycd_names() {
        let image = roof_image();
        let archive_bytes = create_synthetic_resource_rpf(&[SyntheticResourceEntry {
            name: "evil.ytd",
            system_flags: 0x2002_0000,
            graphics_flags: 0xE000_0000,
            image: &image,
        }]);
        let mut archive = RpfArchive::from_bytes(archive_bytes).expect("synthetic RPF parses");
        let error = YcdDictionary::from_rpf_path(&mut archive, "evil.ytd").unwrap_err();
        assert!(matches!(error, YcdError::Malformed(_)), "{error}");
    }

    #[test]
    fn rpf_open_validates_toc_claims_before_allocating() {
        // A 16-byte archive claiming 10M entries and a 1 MiB name table must be
        // rejected on the claim itself, not after reserving ~160 MiB.
        let mut bytes = Vec::new();
        bytes.extend_from_slice(&crate::rpf::RPF7_MAGIC.to_le_bytes());
        bytes.extend_from_slice(&10_000_000u32.to_le_bytes());
        bytes.extend_from_slice(&1_048_576u32.to_le_bytes());
        bytes.extend_from_slice(&crate::rpf::RPF7_OPEN_ENCRYPTION.to_le_bytes());
        let error = match RpfArchive::from_bytes(bytes) {
            Ok(_) => panic!("a 16-byte archive cannot back a huge TOC claim"),
            Err(error) => error,
        };
        assert!(matches!(error, crate::rpf::RpfError::InvalidTOC(_)), "{error}");
    }

    #[test]
    fn from_rpf_path_reports_a_missing_entry() {
        let image = roof_image();
        let archive_bytes = create_synthetic_resource_rpf(&[SyntheticResourceEntry {
            name: "va_test.ycd",
            system_flags: 0x2002_0000,
            graphics_flags: 0xE000_0000,
            image: &image,
        }]);
        let mut archive = RpfArchive::from_bytes(archive_bytes).expect("synthetic RPF parses");
        let error = YcdDictionary::from_rpf_path(&mut archive, "missing.ycd").unwrap_err();
        assert!(matches!(error, YcdError::Rpf(_)), "{error}");
    }

    /// Bounded read-only view over a region of a file.
    ///
    /// The inner `vehicles.rpf` is ~770 MiB; streaming its TOC and the 12 tiny
    /// `.ycd` payloads avoids materialising the whole archive in the test.
    struct BoundedFile {
        file: std::fs::File,
        start: u64,
        len: u64,
        position: u64,
    }

    impl BoundedFile {
        fn open(path: &str, start: u64, len: u64) -> std::io::Result<Self> {
            let mut file = std::fs::File::open(path)?;
            file.seek(SeekFrom::Start(start))?;
            Ok(BoundedFile {
                file,
                start,
                len,
                position: 0,
            })
        }
    }

    impl Read for BoundedFile {
        fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
            let remaining = self.len.saturating_sub(self.position);
            if remaining == 0 || buffer.is_empty() {
                return Ok(0);
            }
            let wanted = buffer.len().min(remaining as usize);
            let read = self.file.read(&mut buffer[..wanted])?;
            self.position += read as u64;
            Ok(read)
        }
    }

    impl Seek for BoundedFile {
        fn seek(&mut self, from: SeekFrom) -> std::io::Result<u64> {
            let target: i128 = match from {
                SeekFrom::Start(offset) => i128::from(offset),
                SeekFrom::Current(delta) => i128::from(self.position) + i128::from(delta),
                SeekFrom::End(delta) => i128::from(self.len) + i128::from(delta),
            };
            if target < 0 || target > i128::from(self.len) {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidInput,
                    "seek outside the bounded RPF region",
                ));
            }
            self.position = target as u64;
            self.file
                .seek(SeekFrom::Start(self.start + self.position))?;
            Ok(self.position)
        }
    }

    const X64E_RPF: &str = r"D:\Games\Grand Theft Auto V\mods\x64e.rpf";
    const VEHICLES_RPF: &str = "levels/gta5/vehicles.rpf";

    const EXPECTED_VEHICLE_DICTIONARIES: [&str; 12] = [
        "va_carbonizzare.ycd",
        "va_cogcabrio.ycd",
        "va_cuban800.ycd",
        "va_felon2.ycd",
        "va_issi2.ycd",
        "va_ninef2.ycd",
        "va_rapidgt2.ycd",
        "va_sentinel2.ycd",
        "va_surano.ycd",
        "va_tornado2.ycd",
        "va_utillitruck.ycd",
        "va_zion2.ycd",
    ];

    /// Validates the documented 12 single-clip vehicle dictionaries.
    fn validate_vehicle_population<R: Read + Seek>(archive: &mut RpfArchive<R>) {
        if !archive.encryption().is_unencrypted() {
            eprintln!(
                "skipping .ycd population checks: vehicles.rpf is encrypted ({:?})",
                archive.encryption()
            );
            return;
        }

        let mut paths: Vec<String> = archive
            .entries()
            .iter()
            .filter(|entry| matches!(entry, RpfEntry::ResourceFile(_)))
            .filter(|entry| {
                let name = entry.name().to_ascii_lowercase();
                name.starts_with("va_") && name.ends_with(".ycd")
            })
            .map(|entry| entry.virtual_path().to_string())
            .collect();
        paths.sort();

        assert_eq!(
            paths.len(),
            EXPECTED_VEHICLE_DICTIONARIES.len(),
            "expected the 12 documented single-clip vehicle dictionaries, found {paths:?}"
        );
        for expected in EXPECTED_VEHICLE_DICTIONARIES {
            assert!(
                paths
                    .iter()
                    .any(|path| path.to_ascii_lowercase().ends_with(expected)),
                "missing {expected} in {paths:?}"
            );
        }

        for path in &paths {
            let dictionary = YcdDictionary::from_rpf_path(archive, path)
                .unwrap_or_else(|error| panic!("{path}: {error}"));
            assert_eq!(
                dictionary.len(),
                1,
                "{path}: every readable vehicle dictionary holds exactly one clip"
            );
            let clip = &dictionary.clips[0];
            assert!(clip.duration > 0.0, "{path}: positive duration");
            assert_eq!(
                clip.expected_frame_count(),
                Some(u32::from(clip.frame_count)),
                "{path}: frameCount {} != duration {} * 30 + 1",
                clip.frame_count,
                clip.duration
            );
            let summed: u32 = clip
                .chunks
                .iter()
                .map(|chunk| u32::from(chunk.frame_count))
                .sum();
            assert_eq!(
                summed,
                u32::from(clip.frame_count) + clip.chunks.len() as u32 - 1,
                "{path}: chunk frame counts must sum to frameCount + chunks - 1"
            );
            for chunk in &clip.chunks {
                assert_eq!(
                    chunk.size_b,
                    chunk.size_a + 32,
                    "{path}: sizeB must equal sizeA + 32"
                );
            }
            assert!(
                dictionary.clip_by_name(clip.basename()).is_some(),
                "{path}: Jenkins-OAT lookup for {:?}",
                clip.basename()
            );
            eprintln!(
                "{path}: clip {:?}, {:.4} s, {} frames, {} chunks",
                clip.basename(),
                clip.duration,
                clip.frame_count,
                clip.chunks.len()
            );
        }
    }

    #[test]
    fn parses_local_vehicle_clip_dictionaries() {
        if !std::path::Path::new(X64E_RPF).exists() {
            eprintln!("skipping .ycd population checks: {X64E_RPF} is not present");
            return;
        }

        let mut outer = RpfArchive::open(X64E_RPF).expect("open x64e.rpf");
        match outer.get_entry(VEHICLES_RPF).cloned() {
            Some(RpfEntry::BinaryFile(file)) if !file.is_compressed() => {
                let reader = BoundedFile::open(X64E_RPF, file.file_offset, file.on_disk_size())
                    .expect("open the vehicles.rpf region");
                let mut inner =
                    RpfArchive::from_reader(reader).expect("parse the inner vehicles.rpf");
                validate_vehicle_population(&mut inner);
            }
            Some(_) => {
                let bytes = outer
                    .read_decompressed_by_path(VEHICLES_RPF)
                    .expect("read the inner vehicles.rpf");
                let mut inner =
                    RpfArchive::from_bytes(bytes).expect("parse the inner vehicles.rpf");
                validate_vehicle_population(&mut inner);
            }
            None => {
                eprintln!(
                    "skipping .ycd population checks: {VEHICLES_RPF} is not present in {X64E_RPF}"
                );
            }
        }
    }

    // -----------------------------------------------------------------------
    // Deterministic hostile-input sweep (ycd-fuzz)
    // -----------------------------------------------------------------------
    //
    // `YcdDictionary` parses untrusted RAGE memory images: record pointers,
    // counts, chunk extents and name strings are attacker-controlled, and
    // records may alias, overlap or point at each other. This is a normal
    // `#[test]`, not a `cargo-fuzz` target, following the RPF sweep in
    // `rpf.rs`: the corpus is generated from valid in-tree seeds with a fixed
    // xorshift seed, so every failure is reproducible byte for byte and the
    // sweep needs no new dependency.
    //
    // Per case the sweep asserts:
    // - no panic (caught and reported with the exact input),
    // - bounded work: the entry scan and every record parse are linear in the
    //   image, and a whole-sweep watchdog turns a loop into a failure rather
    //   than a stuck suite,
    // - bounded allocation: every allocation sized from an untrusted count is
    //   visible in the returned dictionary (`clips`, per-clip `chunks` and
    //   `name` capacities), is capped by its constant, and the total stays a
    //   constant multiple of the input length; every other buffer grows only
    //   with data actually observed in the image, so it is linear too,
    // - typed rejects: a parse either succeeds with every record identity
    //   holding or fails with a `YcdError` variant, never a panic or a
    //   silently truncated success.

    use std::sync::mpsc;

    /// xorshift32 with a fixed seed: the corpus is identical on every run.
    struct SweepRng(u32);

    impl SweepRng {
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

        fn below(&mut self, bound: usize) -> usize {
            (self.next_u32() as usize) % bound.max(1)
        }

        fn byte(&mut self) -> u8 {
            (self.next_u32() >> 24) as u8
        }
    }

    /// 4-byte words on the parser's branch boundaries: zero and maximal
    /// counts, sizes that overflow `sizeA + 32`, and the record tags.
    const SWEEP_WORDS: [u32; 16] = [
        0,
        1,
        2,
        0x20,
        0xFF,
        0x100,
        0xFFFF,
        0x7FFF_FFFF,
        0x8000_0000,
        0xFFFF_FFE0,
        0xFFFF_FFFF,
        ANIM_DICTIONARY_VFTABLE,
        ANIM_CLIP_VFTABLE,
        ANIM_HIERARCHY_VFTABLE,
        0xDEAD_BEEF,
        0x1234_5678,
    ];

    /// Record fields the parser reads, as `(record offset, field offset)`.
    const SWEEP_FIELD_WORDS: &[(usize, usize)] = &[
        (0, 0),                        // dictionary root tag
        (0, 4),                        // dictionary root high half
        (0, 0x20),                     // dictionary count/capacity
        (CLIP_AT, 0),                  // clip tag
        (CLIP_AT, 4),                  // clip high half
        (CLIP_AT, 0x5C),               // clip duration
        (HIERARCHY_AT, 0),              // hierarchy tag
        (HIERARCHY_AT, 4),             // hierarchy high half
        (HIERARCHY_AT, 0x14),          // hierarchy frame count
        (HIERARCHY_AT, 0x18),          // hierarchy duration
        (HIERARCHY_AT, 0x48),          // chunk count
        (HIERARCHY_AT, 0x4A),          // chunk capacity
        (CHUNK_BASE, 0x04),            // chunk sizeA
        (CHUNK_BASE, 0x0C),            // chunk sizeC
        (CHUNK_BASE, 0x10),            // chunk sizeB
        (CHUNK_BASE, 0x16),            // chunk frame count
    ];

    /// 8-byte pointer slots the parser dereferences.
    const SWEEP_POINTER_FIELDS: &[(usize, usize)] = &[
        (CLIP_AT, 0x18),      // clip name pointer
        (CLIP_AT, 0x50),      // clip hierarchy pointer
        (HIERARCHY_AT, 0x40), // chunk array pointer
        (ARRAY_BASE, 0),      // first chunk pointer
        (ENTRY_BASE, 8),      // first hash-entry pointer
    ];

    /// 8-byte pointers on the resolution boundaries of a `len`-byte image:
    /// null, both arenas, the last byte, one past the end, and garbage high
    /// halves.
    fn sweep_pointers(len: usize) -> Vec<u64> {
        let last = len.saturating_sub(1) as u64;
        vec![
            0,
            1,
            RAGE_SYSTEM_BASE,
            RAGE_SYSTEM_BASE + last / 2,
            RAGE_SYSTEM_BASE + last,
            RAGE_SYSTEM_BASE + len as u64,
            RAGE_SYSTEM_BASE + len as u64 + 1,
            RAGE_GRAPHICS_BASE,
            RAGE_GRAPHICS_BASE + last / 2,
            0x1_0000_0000,
            0xFFFF_FFFF,
            0xFFFF_FFFF_0000_0000 | (RAGE_SYSTEM_BASE + 0x100),
            u64::MAX,
        ]
    }

    /// One-clip dictionary whose chunk array claims `chunk_count` chunks that
    /// all point at a single valid one-frame chunk header (a 1-frame pose).
    ///
    /// With the per-clip cap this is a typed `BadChunkArray`; without it the
    /// parser preallocates one header per claimed chunk from an ~850-byte
    /// image, so the sweep's capacity assertion catches the missing bound.
    fn dense_chunk_array(chunk_count: u16) -> Vec<u8> {
        // The hierarchy record ends at 0xC0 + 0x4C, so the array starts clear
        // of it (an overlapping array would overwrite the hierarchy's own
        // chunk-array pointer).
        let array = 0x110usize;
        let chunk = array + usize::from(chunk_count) * 8;
        let entries = chunk + YCD_CHUNK_HEADER_SIZE + 4;
        let mut image = vec![0u8; entries + 2 * YCD_HASH_ENTRY_SIZE];

        write_u32(&mut image, 0, ANIM_DICTIONARY_VFTABLE);
        write_u32(&mut image, 4, 1);
        image[0x20..0x24].copy_from_slice(&[1, 1, 0, 0]);

        let name = 0x40usize;
        image[name..name + "pack:/pose.clip".len()].copy_from_slice(b"pack:/pose.clip");

        let clip = 0x60usize;
        write_u32(&mut image, clip, ANIM_CLIP_VFTABLE);
        write_u32(&mut image, clip + 4, 1);
        write_u64(&mut image, clip + 0x18, system_pointer(name));
        write_u64(&mut image, clip + 0x50, system_pointer(0xC0));
        write_f32(&mut image, clip + 0x5C, 0.0);

        let hierarchy = 0xC0usize;
        write_u32(&mut image, hierarchy, ANIM_HIERARCHY_VFTABLE);
        write_u32(&mut image, hierarchy + 4, 1);
        write_u16(&mut image, hierarchy + 0x14, 1);
        write_f32(&mut image, hierarchy + 0x18, 0.0);
        write_u64(&mut image, hierarchy + 0x40, system_pointer(array));
        write_u16(&mut image, hierarchy + 0x48, chunk_count);
        write_u16(&mut image, hierarchy + 0x4A, chunk_count);

        for index in 0..usize::from(chunk_count) {
            write_u64(&mut image, array + index * 8, system_pointer(chunk));
        }

        write_u32(&mut image, chunk, 0xDEAD_BEEF);
        write_u32(&mut image, chunk + 0x04, 1);
        write_u32(&mut image, chunk + 0x0C, 0);
        write_u32(&mut image, chunk + 0x10, 33);
        write_u16(&mut image, chunk + 0x16, 1);

        let hash = jenkins_one_at_a_time(b"pose");
        write_entry(&mut image, entries, hash, clip);
        write_entry(&mut image, entries + YCD_HASH_ENTRY_SIZE, hash, hierarchy);
        image
    }

    /// Valid dictionaries as seeds, plus hostile shapes the parser must
    /// reject. Every seed is also tried as every short prefix and a sample of
    /// longer ones, unmutated and mutated.
    fn sweep_seeds() -> Vec<Vec<u8>> {
        // A dictionary whose only clip has a cap-length basename.
        let mut max_name = roof_image();
        let name = vec![b'a'; MAX_CLIP_NAME_LEN];
        max_name[NAME_AT..NAME_AT + name.len()].copy_from_slice(&name);
        max_name[NAME_AT + name.len()] = 0;
        write_entry(
            &mut max_name,
            ENTRY_BASE,
            jenkins_one_at_a_time(&name),
            CLIP_AT,
        );

        vec![
            roof_image(),
            build_single("pack:/roof.clip", "roof", 6.7, &[112, 91]),
            build_image(
                &[
                    SyntheticClip {
                        name: "pack:/roof.clip",
                        hash_name: "roof",
                        duration: 1.7,
                        chunk_frames: &[52],
                    },
                    SyntheticClip {
                        name: "pack:/drophatch.clip",
                        hash_name: "drophatch",
                        duration: 2.0,
                        chunk_frames: &[61],
                    },
                ],
                [2, 0, 2, 0],
            ),
            build_single("pack:/pose.clip", "pose", 0.0, &[1]),
            max_name,
            dense_chunk_array(MAX_CLIP_CHUNKS as u16 + 1),
        ]
    }

    /// One mutation of `seed`, biased towards the fields the parser reads:
    /// bit flips, truncation, extension, splicing, targeted record words and
    /// pointers, lying root counts and non-UTF-8 names.
    fn mutate_ycd(rng: &mut SweepRng, seed: &[u8], corpus: &[Vec<u8>]) -> Vec<u8> {
        let mut bytes = seed.to_vec();
        match rng.below(12) {
            0 if !bytes.is_empty() => {
                let at = rng.below(bytes.len());
                bytes[at] ^= 1 << rng.below(8);
            }
            1 if !bytes.is_empty() => {
                let at = rng.below(bytes.len());
                bytes[at] = rng.byte();
            }
            2 => bytes.truncate(rng.below(bytes.len() + 1)),
            3 => {
                for _ in 0..1 + rng.below(8) {
                    bytes.push(rng.byte());
                }
            }
            4 if !bytes.is_empty() => {
                let at = rng.below(bytes.len());
                let end = (at + 1 + rng.below(8)).min(bytes.len());
                bytes.drain(at..end);
            }
            5 => {
                let other = &corpus[rng.below(corpus.len())];
                if !other.is_empty() {
                    let from = rng.below(other.len());
                    let to = from + rng.below(other.len() - from + 1);
                    let at = rng.below(bytes.len() + 1);
                    bytes.splice(at..at, other[from..to].iter().copied());
                }
            }
            6 if bytes.len() >= 4 => {
                // Any 4-byte word: record tags, counts, sizes, frame counts.
                let at = 4 * rng.below(bytes.len() / 4);
                let word = SWEEP_WORDS[rng.below(SWEEP_WORDS.len())];
                bytes[at..at + 4].copy_from_slice(&word.to_le_bytes());
            }
            7 if bytes.len() >= 8 => {
                // Any 8-byte pointer slot.
                let at = 8 * rng.below(bytes.len() / 8);
                let pointers = sweep_pointers(bytes.len());
                let pointer = pointers[rng.below(pointers.len())];
                bytes[at..at + 8].copy_from_slice(&pointer.to_le_bytes());
            }
            8 if bytes.len() >= 0x24 => {
                // Lying root count/capacity quadruple.
                const QUADRUPLES: [[u8; 4]; 6] = [
                    [0, 0, 0, 0],
                    [0xFF, 0xFF, 0xFF, 0xFF],
                    [2, 1, 0, 0],
                    [1, 0, 1, 0],
                    [0, 1, 0, 1],
                    [0xFF, 0, 0xFF, 0],
                ];
                bytes[0x20..0x24].copy_from_slice(&QUADRUPLES[rng.below(QUADRUPLES.len())]);
            }
            9 if !bytes.is_empty() => {
                // Non-UTF-8 or unterminated name bytes.
                let at = rng.below(bytes.len());
                let end = (at + 1 + rng.below(16)).min(bytes.len());
                for byte in &mut bytes[at..end] {
                    *byte = if rng.below(2) == 0 { 0xFF } else { 0x80 };
                }
            }
            10 if bytes.len() >= 8 => {
                // Force the dictionary root so the parser is reached.
                bytes[0..4].copy_from_slice(&ANIM_DICTIONARY_VFTABLE.to_le_bytes());
                bytes[4..8].copy_from_slice(&1u32.to_le_bytes());
            }
            _ => {}
        }
        bytes
    }

    /// Deterministic field-extreme cases: every branch the random mutations
    /// reach by chance, exercised exactly.
    fn extreme_cases() -> Vec<(Vec<u8>, u32)> {
        let base = roof_image();
        let mut cases: Vec<(Vec<u8>, u32)> = Vec::new();

        // Both magics and a non-RSC7 header.
        cases.push((base.clone(), RSC7_MAGIC));
        cases.push((base.clone(), RSC7_ALT_MAGIC));
        cases.push((base.clone(), 0));

        // Root count/capacity quadruples, including the u16 layout and lying
        // count > capacity pairs.
        for quadruple in [
            [0, 0, 0, 0],
            [0xFF, 0xFF, 0xFF, 0xFF],
            [2, 0, 2, 0],
            [1, 0, 1, 0],
            [0, 1, 0, 1],
            [0xFF, 0, 0xFF, 0],
        ] {
            let mut image = base.clone();
            image[0x20..0x24].copy_from_slice(&quadruple);
            cases.push((image, RSC7_MAGIC));
        }

        // Every interesting word at every record field the parser reads.
        for &(record, field) in SWEEP_FIELD_WORDS {
            for word in SWEEP_WORDS {
                let mut image = base.clone();
                write_u32(&mut image, record + field, word);
                cases.push((image, RSC7_MAGIC));
            }
        }

        // Every boundary pointer at every pointer slot.
        for &(record, field) in SWEEP_POINTER_FIELDS {
            for pointer in sweep_pointers(base.len()) {
                let mut image = base.clone();
                write_u64(&mut image, record + field, pointer);
                cases.push((image, RSC7_MAGIC));
            }
        }

        // Chunk payload extents: an overflowing sizeB, a huge sizeA whose
        // header is in bounds, a zero payload and a tiny valid one.
        for (size_a, size_b) in [
            (u32::MAX, u32::MAX),
            (0xFFFF_FFF0, 0x10),
            (0, 32),
            (1, 33),
        ] {
            let mut image = base.clone();
            write_u32(&mut image, CHUNK_BASE + 0x04, size_a);
            write_u32(&mut image, CHUNK_BASE + 0x10, size_b);
            cases.push((image, RSC7_MAGIC));
        }

        // Records aliasing each other: a hierarchy that is a clip, a chunk
        // array that is a hierarchy, a chunk that is a clip, and so on. Cycles
        // degrade to typed errors because every pointer is bounds-checked.
        for (field, target) in [
            (CLIP_AT + 0x50, HIERARCHY_AT),
            (CLIP_AT + 0x50, CLIP_AT),
            (HIERARCHY_AT + 0x40, HIERARCHY_AT),
            (HIERARCHY_AT + 0x40, CLIP_AT),
            (ARRAY_BASE, HIERARCHY_AT),
            (ARRAY_BASE, CLIP_AT),
            (CLIP_AT + 0x18, CLIP_AT),
        ] {
            let mut image = base.clone();
            write_u64(&mut image, field, system_pointer(target));
            cases.push((image, RSC7_MAGIC));
        }

        // Hash entries whose pointer lands on each kind of record.
        for target in [0, CLIP_AT, HIERARCHY_AT, CHUNK_BASE] {
            let mut image = base.clone();
            write_entry(
                &mut image,
                ENTRY_BASE,
                jenkins_one_at_a_time(b"roof"),
                target,
            );
            cases.push((image, RSC7_MAGIC));
        }

        // Names: no NUL inside the cap, invalid UTF-8, exact cap (accepted),
        // and one byte past it.
        let mut image = base.clone();
        image[NAME_AT..NAME_AT + MAX_CLIP_NAME_LEN + 1].fill(b'a');
        cases.push((image, RSC7_MAGIC));

        let mut image = base.clone();
        image[NAME_AT] = 0xFF;
        image[NAME_AT + 1] = 0;
        cases.push((image, RSC7_MAGIC));

        let mut image = base.clone();
        let name = vec![b'a'; MAX_CLIP_NAME_LEN];
        image[NAME_AT..NAME_AT + name.len()].copy_from_slice(&name);
        image[NAME_AT + name.len()] = 0;
        write_entry(
            &mut image,
            ENTRY_BASE,
            jenkins_one_at_a_time(&name),
            CLIP_AT,
        );
        cases.push((image, RSC7_MAGIC));

        let mut image = base.clone();
        let name = vec![b'a'; MAX_CLIP_NAME_LEN + 1];
        image[NAME_AT..NAME_AT + name.len()].copy_from_slice(&name);
        image[NAME_AT + name.len()] = 0;
        cases.push((image, RSC7_MAGIC));

        cases
    }

    /// Prefix lengths swept for a seed: every prefix up to the cap, then a
    /// deterministic sample up to the full length.
    fn prefix_lengths(len: usize) -> Vec<usize> {
        let mut lengths: Vec<usize> = (0..=len.min(SWEEP_PREFIX_CAP)).collect();
        if len > SWEEP_PREFIX_CAP {
            let step = (len / SWEEP_PREFIX_SAMPLES).max(1);
            let mut at = SWEEP_PREFIX_CAP;
            while at < len {
                at = (at + step).min(len);
                lengths.push(at);
            }
        }
        lengths
    }

    /// One bucket per `YcdError` variant, for the printed histogram.
    const ERROR_KINDS: usize = 14;

    fn error_kind(error: &YcdError) -> usize {
        match error {
            YcdError::Rage(_) => 0,
            YcdError::Rpf(_) => 1,
            YcdError::Truncated { .. } => 2,
            YcdError::BadPointer { .. } => 3,
            YcdError::ClipCountMismatch { .. } => 4,
            YcdError::DuplicateClipHash(_) => 5,
            YcdError::BadClipName(_) => 6,
            YcdError::BadClipNameEncoding(_) => 7,
            YcdError::BadChunkArray { .. } => 8,
            YcdError::ChunkOutOfBounds { .. } => 9,
            YcdError::FrameCountMismatch { .. } => 10,
            YcdError::ChunkSizeMismatch { .. } => 11,
            YcdError::ChunkFrameSumMismatch { .. } => 12,
            YcdError::Malformed(_) => 13,
        }
    }

    fn error_name(kind: usize) -> &'static str {
        const NAMES: [&str; ERROR_KINDS] = [
            "rage",
            "rpf",
            "truncated",
            "bad-pointer",
            "clip-count",
            "duplicate-hash",
            "bad-name",
            "bad-name-encoding",
            "bad-chunk-array",
            "chunk-oob",
            "frame-count",
            "chunk-size",
            "chunk-frame-sum",
            "malformed",
        ];
        NAMES[kind]
    }

    /// Aggregate sweep counters, printed with `--nocapture`.
    #[derive(Default)]
    struct SweepStats {
        cases: usize,
        parsed: usize,
        rejected: usize,
        max_clips: usize,
        max_chunks: usize,
        max_name: usize,
        max_capacity: usize,
        errors: [usize; ERROR_KINDS],
    }

    const SWEEP_MUTATIONS_PER_SEED: usize = 48;
    const SWEEP_RANDOM_CASES: usize = 300;
    const SWEEP_PREFIX_CAP: usize = 512;
    const SWEEP_PREFIX_SAMPLES: usize = 64;
    const SWEEP_WATCHDOG: Duration = Duration::from_secs(120);

    /// Retained heap bytes allowed for a successful parse of a `len`-byte
    /// image.
    ///
    /// A recovered clip retains at most a `MAX_CLIP_NAME_LEN` name and
    /// `MAX_CLIP_CHUNKS` chunk headers, and every clip needs a distinct
    /// 16-byte hash entry, so the worst case is about
    /// `len / 16 * (1024 + 256 * size_of::<YcdChunkHeader>())`, i.e. ~400x the
    /// input; 1024x leaves headroom. The per-record caps (not this total) are
    /// what catch a count-driven preallocation from a lying field.
    fn sweep_allocation_budget(len: usize) -> usize {
        4096 + 1024 * len
    }

    fn sweep_hex(bytes: &[u8]) -> String {
        let shown = &bytes[..bytes.len().min(64)];
        let mut text = String::with_capacity(shown.len() * 2 + 8);
        for byte in shown {
            text.push_str(&format!("{byte:02x}"));
        }
        if bytes.len() > shown.len() {
            text.push_str("..");
        }
        text
    }

    fn sweep_panic_message(payload: Box<dyn std::any::Any + Send>) -> String {
        payload
            .downcast_ref::<&str>()
            .map(|text| (*text).to_string())
            .or_else(|| payload.downcast_ref::<String>().cloned())
            .unwrap_or_else(|| "non-string panic payload".to_string())
    }

    /// Runs `work`, turning a panic into a failure that names the input.
    fn no_panic<T>(label: &str, input: &[u8], work: impl FnOnce() -> T) -> T {
        match std::panic::catch_unwind(std::panic::AssertUnwindSafe(work)) {
            Ok(value) => value,
            Err(payload) => panic!(
                "{label} panicked on a {}-byte input ({}): {}",
                input.len(),
                sweep_hex(input),
                sweep_panic_message(payload)
            ),
        }
    }

    /// One sweep case: parse `bytes` with a header carrying `magic`, asserting
    /// no panic and recording the outcome.
    fn drive_case(bytes: &[u8], magic: u32, stats: &mut SweepStats) {
        let image = RageImage {
            header: RageHeader {
                magic,
                version: 0,
                system_flags: 0,
                graphics_flags: 0,
            },
            image: bytes.to_vec(),
        };
        let result = no_panic("YCD dictionary", bytes, || YcdDictionary::parse(&image));

        stats.cases += 1;
        match result {
            Ok(dictionary) => {
                stats.parsed += 1;
                probe_dictionary(bytes, &dictionary, stats);
            }
            Err(error) => {
                stats.rejected += 1;
                stats.errors[error_kind(&error)] += 1;
                assert!(
                    magic != RSC7_MAGIC || !matches!(error, YcdError::Rage(RageError::BadMagic(_))),
                    "RSC7 magic present but rejected as bad magic: {error}"
                );
            }
        }
    }

    /// Invariants every accepted dictionary must satisfy, plus the allocation
    /// bound on everything it retains.
    fn probe_dictionary(input: &[u8], dictionary: &YcdDictionary, stats: &mut SweepStats) {
        // The root count is the final gate: an accepted dictionary never
        // recovered more clips than the largest self-consistent declaration.
        if input.len() >= 0x24 {
            let count_bytes = [input[0x20], input[0x21], input[0x22], input[0x23]];
            assert!(
                dictionary.len() <= max_plausible_clip_count(count_bytes),
                "recovered {} clips past the declared maximum ({count_bytes:?})",
                dictionary.len()
            );
        }

        let mut capacity = dictionary.clips.capacity() * std::mem::size_of::<YcdClip>();
        for clip in &dictionary.clips {
            // Every record identity parse_clip validated still holds.
            assert!(
                clip.has_expected_frame_count(),
                "accepted clip {:?} lost its frame-count identity",
                clip.name
            );
            assert!(
                clip.has_consistent_chunk_frames(),
                "accepted clip {:?} lost its chunk-frame identity",
                clip.name
            );
            assert!(
                !clip.chunks.is_empty(),
                "accepted clip {:?} has no chunks",
                clip.name
            );
            for chunk in &clip.chunks {
                assert!(
                    chunk.is_size_consistent(),
                    "accepted chunk {chunk:?} lost its size identity"
                );
            }
            // Every allocation sized from an untrusted count is capped.
            assert!(
                clip.name.len() <= MAX_CLIP_NAME_LEN,
                "accepted a {}-byte clip name (cap {MAX_CLIP_NAME_LEN})",
                clip.name.len()
            );
            assert!(
                clip.name.capacity() <= MAX_CLIP_NAME_LEN,
                "retained a {}-byte clip name buffer (cap {MAX_CLIP_NAME_LEN})",
                clip.name.capacity()
            );
            assert!(
                clip.chunks.len() <= MAX_CLIP_CHUNKS,
                "accepted {} chunks in one clip (cap {MAX_CLIP_CHUNKS})",
                clip.chunks.len()
            );
            assert!(
                clip.chunks.capacity() <= MAX_CLIP_CHUNKS,
                "preallocated {} chunk headers (cap {MAX_CLIP_CHUNKS})",
                clip.chunks.capacity()
            );
            // The recovered lookup index resolves every clip.
            assert!(
                dictionary.clip_by_name(clip.basename()).is_some(),
                "clip {:?} is not reachable through the hash index",
                clip.name
            );

            stats.max_clips = stats.max_clips.max(dictionary.len());
            stats.max_chunks = stats.max_chunks.max(clip.chunks.len());
            stats.max_name = stats.max_name.max(clip.name.len());
            capacity += clip.chunks.capacity() * std::mem::size_of::<YcdChunkHeader>()
                + clip.name.capacity();
        }

        stats.max_capacity = stats.max_capacity.max(capacity);
        let budget = sweep_allocation_budget(input.len());
        assert!(
            capacity <= budget,
            "YCD retained {capacity} bytes for a {}-byte input (budget {budget}): {}",
            input.len(),
            sweep_hex(input)
        );
    }

    fn run_sweep() -> SweepStats {
        let seeds = sweep_seeds();
        let mut rng = SweepRng::new(0xF0_0D_BA_11);
        let mut stats = SweepStats::default();

        // Every seed as-is and every prefix (all short ones, sampled long
        // ones): truncation is the classic parser bug.
        for seed in &seeds {
            for len in prefix_lengths(seed.len()) {
                drive_case(&seed[..len], RSC7_MAGIC, &mut stats);
            }
        }

        // Seeded mutations, biased towards record fields.
        for _ in 0..seeds.len() * SWEEP_MUTATIONS_PER_SEED {
            let seed = &seeds[rng.below(seeds.len())];
            let mutated = mutate_ycd(&mut rng, seed, &seeds);
            drive_case(&mutated, RSC7_MAGIC, &mut stats);
        }

        // Deterministic field extremes.
        for (image, magic) in extreme_cases() {
            drive_case(&image, magic, &mut stats);
        }

        // Random images, half of them with a coherent dictionary root so the
        // hash-entry scan and record parse are reached.
        for index in 0..SWEEP_RANDOM_CASES {
            let len = rng.below(1024);
            let mut bytes: Vec<u8> = (0..len).map(|_| rng.byte()).collect();
            if index % 2 == 0 && bytes.len() >= 8 {
                bytes[0..4].copy_from_slice(&ANIM_DICTIONARY_VFTABLE.to_le_bytes());
                bytes[4..8].copy_from_slice(&1u32.to_le_bytes());
            }
            drive_case(&bytes, RSC7_MAGIC, &mut stats);
        }

        stats
    }

    #[test]
    fn ycd_survives_hostile_inputs_without_panics_hangs_or_unbounded_allocation() {
        // A hang would never return; run the sweep on a worker and turn a
        // missed deadline into a failure instead of a stuck suite. The
        // deadline is two orders of magnitude above the ~1 s a debug build
        // needs.
        let (sender, receiver) = mpsc::channel();
        let _ = std::thread::spawn(move || {
            let outcome = std::panic::catch_unwind(run_sweep).map_err(sweep_panic_message);
            let _ = sender.send(outcome);
        });
        let stats = match receiver.recv_timeout(SWEEP_WATCHDOG) {
            Ok(Ok(stats)) => stats,
            Ok(Err(message)) => panic!("{message}"),
            Err(_) => panic!(
                "the YCD sweep did not finish within {} s (possible hang)",
                SWEEP_WATCHDOG.as_secs()
            ),
        };

        let histogram: Vec<String> = (0..ERROR_KINDS)
            .filter(|&kind| stats.errors[kind] > 0)
            .map(|kind| format!("{}={}", error_name(kind), stats.errors[kind]))
            .collect();
        println!(
            "ycd sweep: {} inputs; parsed {}; rejected {}; max clips {}; max chunks {}; \
             max name {} B; max retained capacity {} B; rejects [{}]",
            stats.cases,
            stats.parsed,
            stats.rejected,
            stats.max_clips,
            stats.max_chunks,
            stats.max_name,
            stats.max_capacity,
            histogram.join(", ")
        );
        assert!(
            stats.cases >= 2000,
            "the corpus must stay substantial: {}",
            stats.cases
        );
        assert!(
            stats.parsed > 0,
            "no hostile input parsed: the record path was never reached"
        );
        assert!(
            stats.rejected > 0,
            "no hostile input was rejected: the corpus is not hostile"
        );
    }
}
