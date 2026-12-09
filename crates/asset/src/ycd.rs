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
//! 1. **Dictionary root** at image offset 0 (0x30 bytes). `+0x20/+0x21` are
//!    the clip count and capacity bytes (`01 01` for a one-clip dictionary;
//!    the field width is not established, see below).
//! 2. **Hash entries** are 16-byte records `{ u32 hash; u32 reserved; u64
//!    pointer }`. The hash is [`jenkins_one_at_a_time`] of the clip basename
//!    (`roof`, `drophatch`, `crane`, …), verified in the local population.
//!    The bucket-slot array that indexes them is *not* decoded, so entries are
//!    recovered by scanning the image for the observed entry shape and
//!    requiring the pointer to land on a record with an observed vftable word.
//! 3. **Clip record** (`gr::AnimClip`): name string pointer at `+0x18`,
//!    hierarchy pointer at `+0x50`, duration `f32` at `+0x5C`.
//! 4. **Hierarchy record** (`gr::AnimHierarchy`): frame count `u16` at
//!    `+0x14`, chunk array at `+0x40` (`{ u64 data; u16 count; u16 capacity }`
//!    followed by pointers to chunk blobs).
//! 5. **Chunk header** (40 bytes): `sizeA` at `+0x04`, `sizeC` at `+0x0C`,
//!    `sizeB = sizeA + 32` at `+0x10`, frame count `u16` at `+0x16`.
//!
//! Two identities are validated while parsing:
//! `frameCount == round(duration * 30 + 1)` and
//! `Σ chunkFrames == frameCount + chunkCount - 1` (chunks partition the frame
//! range with a shared boundary frame).
//!
//! # Out of scope
//!
//! Per-frame packed animation decoding (channel application, quantisation,
//! bone mapping) is **not** implemented: the encoding inside a chunk is not
//! established. The chunk header `hash` word, the packed fields at
//! `+0x14/+0x18/+0x1C`, the hierarchy `+0x16` value and `+0x1C` hash remain
//! undecoded. Multi-clip dictionaries cannot be verified on this machine
//! because ped clip-sets live in AES-encrypted archives; the parser is
//! written for the general shape but only validated on single-clip vehicle
//! files.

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

/// Observed vftable word of `gr::AnimClip` records (`0x1405A4088` as a u64:
/// the low half is this tag, the high half is the refcount).
const ANIM_CLIP_VFTABLE: u32 = 0x405A_4088;

/// Observed vftable word of `gr::AnimHierarchy` records.
const ANIM_HIERARCHY_VFTABLE: u32 = 0x405A_58F0;

/// Upper bound on the chunks of one clip.
const MAX_CLIP_CHUNKS: usize = 256;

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

    /// Frame count implied by [`YcdClip::duration`].
    pub fn expected_frame_count(&self) -> u32 {
        expected_frame_count(self.duration)
    }

    /// True when `frameCount == round(duration * 30 + 1)`.
    pub fn has_expected_frame_count(&self) -> bool {
        self.expected_frame_count() == u32::from(self.frame_count)
    }

    /// Sum of the chunk frame counts.
    pub fn chunk_frame_sum(&self) -> u32 {
        self.chunks
            .iter()
            .map(|chunk| u32::from(chunk.frame_count))
            .sum()
    }

    /// True when `Σ chunkFrames == frameCount + chunks - 1`.
    ///
    /// Time-partitioned chunks share their boundary frame, so `n` chunks
    /// covering `frameCount` frames sum to `frameCount + n - 1`.
    pub fn has_consistent_chunk_frames(&self) -> bool {
        !self.chunks.is_empty()
            && self.chunk_frame_sum() == u32::from(self.frame_count) + self.chunks.len() as u32 - 1
    }
}

/// Frame count implied by a clip duration: `round(duration * 30 + 1)`.
///
/// The hierarchy record stores exactly this value in all 12 readable local
/// vehicle dictionaries (`docs/re/format-gaps.md` §1.4). Non-finite or
/// negative durations have no meaningful frame count; callers should reject
/// them first (the parser does).
pub fn expected_frame_count(duration: f32) -> u32 {
    (duration * YCD_FRAMES_PER_SECOND + 1.0).round() as u32
}

/// A parsed clip dictionary.
#[derive(Debug, Clone, PartialEq)]
pub struct YcdDictionary {
    /// Clips in hash-entry scan order.
    pub clips: Vec<YcdClip>,
    /// Recovered `(Jenkins-OAT hash, clip index)` pairs.
    hash_index: Vec<(u32, usize)>,
}

impl YcdDictionary {
    /// Parses the dictionary from an already decoded RAGE memory image.
    ///
    /// The image is validated structurally: the root's clip count must fit its
    /// capacity, every recovered clip must satisfy the frame-count and
    /// chunk-sum identities, and the number of recovered clips must equal the
    /// count declared by the root.
    pub fn parse(image: &RageImage) -> Result<Self, YcdError> {
        if image.len() < YCD_ROOT_SIZE {
            return Err(YcdError::Truncated {
                what: "dictionary root",
                offset: 0,
                size: YCD_ROOT_SIZE,
                len: image.len(),
            });
        }
        let declared = read_u8(image, 0x20, "dictionary clip count")?;
        let capacity = read_u8(image, 0x21, "dictionary clip capacity")?;
        if declared > capacity {
            return Err(YcdError::BadClipCount {
                count: u32::from(declared),
                capacity: u32::from(capacity),
            });
        }

        let mut clips = Vec::new();
        let mut hash_index = Vec::new();
        let mut seen_targets: Vec<usize> = Vec::new();

        for entry in scan_hash_entries(image) {
            if seen_targets.contains(&entry.target) {
                continue;
            }
            // Hierarchy records share the hash map with clip records; only
            // clip records become clips (the hierarchy is reached from the
            // clip at +0x50).
            if image.u32_at(entry.target) != Some(ANIM_CLIP_VFTABLE) {
                continue;
            }
            let clip = parse_clip(image, entry.target)?;
            hash_index.push((entry.hash, clips.len()));
            clips.push(clip);
            seen_targets.push(entry.target);
        }

        if clips.len() != usize::from(declared) {
            return Err(YcdError::ClipCountMismatch {
                declared: u32::from(declared),
                recovered: clips.len(),
            });
        }

        Ok(YcdDictionary { clips, hash_index })
    }

    /// Reads a `.ycd` resource out of an RPF archive and parses it.
    ///
    /// Convenience wrapper around [`RpfArchive::read_resource_image_by_path`]
    /// followed by [`YcdDictionary::parse`].
    pub fn from_rpf_path<R: Read + Seek>(
        archive: &mut RpfArchive<R>,
        path: &str,
    ) -> Result<Self, YcdError> {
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
            .map(|&(_, index)| &self.clips[index])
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
    BadPointer {
        /// Field holding the pointer.
        field: &'static str,
        /// The pointer value.
        pointer: u64,
    },
    /// The root declares an impossible clip count/capacity.
    BadClipCount {
        /// Declared count.
        count: u32,
        /// Declared capacity.
        capacity: u32,
    },
    /// The number of recovered clips differs from the root's declared count.
    ClipCountMismatch {
        /// Count declared by the root.
        declared: u32,
        /// Clips recovered from hash entries.
        recovered: usize,
    },
    /// A clip name pointer does not address a NUL-terminated UTF-8 string.
    BadClipName(u64),
    /// The hierarchy's chunk array header is inconsistent.
    BadChunkArray {
        /// Array count.
        count: u16,
        /// Array capacity.
        capacity: u16,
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
            YcdError::BadClipCount { count, capacity } => {
                write!(
                    f,
                    "YCD dictionary declares {count} clips with capacity {capacity}"
                )
            }
            YcdError::ClipCountMismatch {
                declared,
                recovered,
            } => write!(
                f,
                "YCD dictionary declares {declared} clips but {recovered} were recovered"
            ),
            YcdError::BadClipName(pointer) => {
                write!(
                    f,
                    "YCD clip name pointer 0x{pointer:016X} is not a UTF-8 string"
                )
            }
            YcdError::BadChunkArray { count, capacity } => {
                write!(
                    f,
                    "YCD chunk array has count {count} and capacity {capacity}"
                )
            }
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
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct RawHashEntry {
    /// Jenkins-OAT name hash.
    hash: u32,
    /// Resolved image offset of the referenced record.
    target: usize,
}

/// Recovers hash entries of the observed 16-byte shape.
///
/// The bucket-slot array encoding was never decoded, so entries are found by
/// scanning every 4-byte-aligned window for `{ hash != 0; reserved == 0;
/// pointer }` where the pointer resolves to a record starting with an observed
/// `gr::AnimClip` or `gr::AnimHierarchy` vftable word. Requiring the vftable
/// tag keeps false positives out of random data.
fn scan_hash_entries(image: &RageImage) -> Vec<RawHashEntry> {
    let mut entries = Vec::new();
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
        if hash == 0 || reserved != 0 {
            continue;
        }
        let Some(target) = image.system_ptr(pointer) else {
            continue;
        };
        let Some(tag) = image.u32_at(target) else {
            continue;
        };
        if tag != ANIM_CLIP_VFTABLE && tag != ANIM_HIERARCHY_VFTABLE {
            continue;
        }
        let entry = RawHashEntry { hash, target };
        if !entries.contains(&entry) {
            entries.push(entry);
        }
    }
    entries
}

/// Parses one clip record, its hierarchy and the chunk headers.
fn parse_clip(image: &RageImage, offset: usize) -> Result<YcdClip, YcdError> {
    let name_pointer = read_u64(image, offset + 0x18, "clip name pointer")?;
    let name = image
        .cstr_at(name_pointer)
        .ok_or(YcdError::BadClipName(name_pointer))?
        .to_string();

    let duration = read_f32(image, offset + 0x5C, "clip duration")?;
    if !duration.is_finite() || duration < 0.0 {
        return Err(YcdError::Malformed(
            "clip duration is not a finite, non-negative number",
        ));
    }

    let hierarchy_pointer = read_u64(image, offset + 0x50, "clip hierarchy pointer")?;
    let hierarchy = resolve_system(image, hierarchy_pointer, "clip hierarchy pointer")?;
    if read_u32(image, hierarchy, "hierarchy vftable")? != ANIM_HIERARCHY_VFTABLE {
        return Err(YcdError::Malformed(
            "clip hierarchy record has an unexpected vftable word",
        ));
    }

    let frame_count = read_u16(image, hierarchy + 0x14, "hierarchy frame count")?;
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

    let expected = expected_frame_count(duration);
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
    if size_c > size_a {
        return Err(YcdError::Malformed(
            "chunk f32 section (sizeC) is larger than the total payload (sizeA)",
        ));
    }

    Ok(YcdChunkHeader {
        size_a,
        size_b,
        size_c,
        frame_count,
    })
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
fn resolve_system(image: &RageImage, pointer: u64, field: &'static str) -> Result<usize, YcdError> {
    image
        .system_ptr(pointer)
        .ok_or(YcdError::BadPointer { field, pointer })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rage::{RageHeader, RAGE_SYSTEM_BASE, RSC7_MAGIC};
    use crate::rpf::{create_synthetic_resource_rpf, RpfEntry, SyntheticResourceEntry};
    use std::io::{Read, Seek, SeekFrom};

    const IMAGE_SIZE: usize = 0x1000;
    const NAME_AT: usize = 0x080;
    const CLIP_AT: usize = 0x100;
    const HIERARCHY_AT: usize = 0x200;
    const CHUNK_ARRAY_AT: usize = 0x300;
    const CHUNK_BASE: usize = 0x400;
    const ENTRY_AT: usize = 0x600;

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

    /// Builds a one-clip dictionary image matching the observed layout.
    fn build_image(name: &str, hash_name: &str, duration: f32, chunk_frames: &[u16]) -> Vec<u8> {
        let mut image = vec![0u8; IMAGE_SIZE];
        // Dictionary root: one clip, one slot.
        write_u32(&mut image, 0, 0x4057_0818);
        write_u32(&mut image, 4, 1);
        image[0x20] = 1; // clip count
        image[0x21] = 1; // clip capacity
                         // Clip name string.
        image[NAME_AT..NAME_AT + name.len()].copy_from_slice(name.as_bytes());
        // Clip record.
        write_u32(&mut image, CLIP_AT, ANIM_CLIP_VFTABLE);
        write_u32(&mut image, CLIP_AT + 4, 1);
        write_u64(&mut image, CLIP_AT + 0x18, system_pointer(NAME_AT));
        write_u64(&mut image, CLIP_AT + 0x50, system_pointer(HIERARCHY_AT));
        write_f32(&mut image, CLIP_AT + 0x5C, duration);
        // Hierarchy record.
        write_u32(&mut image, HIERARCHY_AT, ANIM_HIERARCHY_VFTABLE);
        write_u32(&mut image, HIERARCHY_AT + 4, 1);
        write_u16(&mut image, HIERARCHY_AT + 0x10, 0x0101);
        write_u16(
            &mut image,
            HIERARCHY_AT + 0x14,
            expected_frame_count(duration) as u16,
        );
        write_f32(&mut image, HIERARCHY_AT + 0x18, duration);
        write_u64(
            &mut image,
            HIERARCHY_AT + 0x40,
            system_pointer(CHUNK_ARRAY_AT),
        );
        write_u16(&mut image, HIERARCHY_AT + 0x48, chunk_frames.len() as u16);
        write_u16(&mut image, HIERARCHY_AT + 0x4A, chunk_frames.len() as u16);
        // Chunk pointer array and chunk headers.
        for (index, &frames) in chunk_frames.iter().enumerate() {
            let chunk = CHUNK_BASE + index * 0x40;
            write_u64(
                &mut image,
                CHUNK_ARRAY_AT + index * 8,
                system_pointer(chunk),
            );
            write_u32(&mut image, chunk, 0xDEAD_BEEF); // chunk hash: not decoded
            write_u32(&mut image, chunk + 0x04, 0x100 + index as u32);
            write_u32(&mut image, chunk + 0x0C, 0x20);
            write_u32(&mut image, chunk + 0x10, 0x100 + index as u32 + 32);
            write_u16(&mut image, chunk + 0x16, frames);
        }
        // Hash-map entries: one for the clip, one for the hierarchy.
        let hash = jenkins_one_at_a_time(hash_name.as_bytes());
        write_entry(&mut image, ENTRY_AT, hash, CLIP_AT);
        write_entry(
            &mut image,
            ENTRY_AT + YCD_HASH_ENTRY_SIZE,
            hash,
            HIERARCHY_AT,
        );
        image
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
        let image = build_image("pack:/roof.clip", "roof", 1.7, &[52]);
        let dictionary = YcdDictionary::parse(&synthetic_image(image)).expect("parses");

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
        let mut image = build_image("pack:/roof.clip", "roof", 1.7, &[52]);
        // A second hash map references the same clip record.
        write_entry(
            &mut image,
            ENTRY_AT + 2 * YCD_HASH_ENTRY_SIZE,
            jenkins_one_at_a_time(b"roof"),
            CLIP_AT,
        );
        let dictionary = YcdDictionary::parse(&synthetic_image(image)).expect("parses");
        assert_eq!(dictionary.len(), 1);
    }

    #[test]
    fn parses_multi_chunk_dictionary_with_shared_boundary_frames() {
        // 6.7 s -> 202 frames; two chunks 112 + 91 = 203 = 202 + 2 - 1.
        let image = build_image("pack:/roof.clip", "roof", 6.7, &[112, 91]);
        let dictionary = YcdDictionary::parse(&synthetic_image(image)).expect("parses");
        let clip = &dictionary.clips[0];
        assert_eq!(clip.frame_count, 202);
        assert_eq!(clip.chunks.len(), 2);
        assert_eq!(clip.chunk_frame_sum(), 203);
        assert!(clip.has_consistent_chunk_frames());

        // 10.7 s -> 322 frames; three chunks 112 + 112 + 100 = 324 = 322 + 3 - 1.
        let image = build_image("pack:/roof.clip", "roof", 10.7, &[112, 112, 100]);
        let dictionary = YcdDictionary::parse(&synthetic_image(image)).expect("parses");
        let clip = &dictionary.clips[0];
        assert_eq!(clip.frame_count, 322);
        assert_eq!(clip.chunk_frame_sum(), 324);
        assert!(clip.has_consistent_chunk_frames());
    }

    #[test]
    fn rejects_truncated_dictionary_root() {
        let mut image = build_image("pack:/roof.clip", "roof", 1.7, &[52]);
        image.truncate(0x20);
        let error = YcdDictionary::parse(&synthetic_image(image)).unwrap_err();
        assert!(matches!(error, YcdError::Truncated { .. }), "{error}");
    }

    #[test]
    fn rejects_clip_count_above_capacity() {
        let mut image = build_image("pack:/roof.clip", "roof", 1.7, &[52]);
        image[0x20] = 2;
        image[0x21] = 1;
        let error = YcdDictionary::parse(&synthetic_image(image)).unwrap_err();
        assert!(
            matches!(
                error,
                YcdError::BadClipCount {
                    count: 2,
                    capacity: 1
                }
            ),
            "{error}"
        );
    }

    #[test]
    fn rejects_undeclared_clip_when_hash_entries_are_missing() {
        let mut image = build_image("pack:/roof.clip", "roof", 1.7, &[52]);
        let entries = ENTRY_AT..ENTRY_AT + 2 * YCD_HASH_ENTRY_SIZE;
        for byte in &mut image[entries] {
            *byte = 0;
        }
        let error = YcdDictionary::parse(&synthetic_image(image)).unwrap_err();
        assert!(
            matches!(
                error,
                YcdError::ClipCountMismatch {
                    declared: 1,
                    recovered: 0
                }
            ),
            "{error}"
        );
    }

    #[test]
    fn rejects_clip_name_that_is_not_utf8() {
        let mut image = build_image("pack:/roof.clip", "roof", 1.7, &[52]);
        image[NAME_AT] = 0xFF;
        image[NAME_AT + 1] = 0;
        let error = YcdDictionary::parse(&synthetic_image(image)).unwrap_err();
        assert!(matches!(error, YcdError::BadClipName(_)), "{error}");
    }

    #[test]
    fn rejects_unresolvable_hierarchy_pointer() {
        let mut image = build_image("pack:/roof.clip", "roof", 1.7, &[52]);
        write_u64(
            &mut image,
            CLIP_AT + 0x50,
            RAGE_SYSTEM_BASE + IMAGE_SIZE as u64,
        );
        let error = YcdDictionary::parse(&synthetic_image(image)).unwrap_err();
        assert!(matches!(error, YcdError::BadPointer { .. }), "{error}");
    }

    #[test]
    fn rejects_unexpected_hierarchy_vftable() {
        let mut image = build_image("pack:/roof.clip", "roof", 1.7, &[52]);
        write_u32(&mut image, HIERARCHY_AT, 0xDEAD_BEEF);
        let error = YcdDictionary::parse(&synthetic_image(image)).unwrap_err();
        assert!(matches!(error, YcdError::Malformed(_)), "{error}");
    }

    #[test]
    fn rejects_frame_count_inconsistent_with_duration() {
        let mut image = build_image("pack:/roof.clip", "roof", 1.7, &[52]);
        // Hierarchy still stores 52 frames, but 2.0 s implies 61.
        write_f32(&mut image, CLIP_AT + 0x5C, 2.0);
        let error = YcdDictionary::parse(&synthetic_image(image)).unwrap_err();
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
        let mut image = build_image("pack:/roof.clip", "roof", 1.7, &[52]);
        write_f32(&mut image, CLIP_AT + 0x5C, f32::NAN);
        let error = YcdDictionary::parse(&synthetic_image(image)).unwrap_err();
        assert!(matches!(error, YcdError::Malformed(_)), "{error}");
    }

    #[test]
    fn rejects_chunk_size_invariant_violation() {
        let mut image = build_image("pack:/roof.clip", "roof", 1.7, &[52]);
        write_u32(&mut image, CHUNK_BASE + 0x10, 0x121);
        let error = YcdDictionary::parse(&synthetic_image(image)).unwrap_err();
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
        let mut image = build_image("pack:/roof.clip", "roof", 1.7, &[52]);
        write_u32(&mut image, CHUNK_BASE + 0x0C, 0x200);
        let error = YcdDictionary::parse(&synthetic_image(image)).unwrap_err();
        assert!(matches!(error, YcdError::Malformed(_)), "{error}");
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
        let image = build_image("pack:/roof.clip", "roof", 1.7, &[30, 30]);
        let error = YcdDictionary::parse(&synthetic_image(image)).unwrap_err();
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
        let mut image = build_image("pack:/roof.clip", "roof", 1.7, &[52]);
        write_u16(&mut image, HIERARCHY_AT + 0x48, 2);
        let error = YcdDictionary::parse(&synthetic_image(image)).unwrap_err();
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
    fn from_rpf_path_decodes_a_synthetic_resource() {
        let image = build_image("pack:/roof.clip", "roof", 1.7, &[52]);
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
    fn from_rpf_path_reports_a_missing_entry() {
        let image = build_image("pack:/roof.clip", "roof", 1.7, &[52]);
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
                u32::from(clip.frame_count),
                expected_frame_count(clip.duration),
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
}
