//! The binary glTF (GLB) container: a 12-byte header followed by a JSON chunk
//! and a BIN chunk.
//!
//! Layout:
//! ```text
//! offset  size  contents
//! 0       4     magic   "glTF" (0x46546C67 little-endian)
//! 4       4     version 2
//! 8       4     total file length
//! 12      4     chunk[0] length (JSON)
//! 16      4     chunk[0] type 0x4E4F534A ("JSON")
//! 20      len   JSON, padded with spaces to a multiple of 4
//! 20+len  4     chunk[1] length (BIN)
//! 24+len  4     chunk[1] type 0x004E4942 ("BIN\0")
//! 28+len  len   binary buffer, padded with zeros to a multiple of 4
//! ```

/// GLB magic: `glTF` read as a little-endian word.
pub const GLB_MAGIC: u32 = 0x46546C67;

/// Chunk type for the JSON payload.
pub const CHUNK_TYPE_JSON: u32 = 0x4E4F534A;

/// Chunk type for the binary payload.
pub const CHUNK_TYPE_BIN: u32 = 0x004E4942;

/// The 12-byte GLB file header.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GlbHeader {
    pub magic: u32,
    pub version: u32,
    pub length: u32,
}

/// A chunk found in the GLB body.
#[derive(Debug, Clone, PartialEq)]
pub struct GlbChunk {
    pub chunk_type: u32,
    /// Byte offset of the chunk's payload relative to the start of the file.
    pub offset: usize,
    pub length: usize,
}

/// Where a GLB failed to parse.
#[derive(Debug, Clone, PartialEq)]
pub enum GlbError {
    TooShort,
    BadMagic(u32),
    UnsupportedVersion(u32),
    LengthMismatch { declared: u32, actual: usize },
    TruncatedChunk { at: usize, need: usize, have: usize },
    UnknownChunkType(u32),
    /// No chunk of the requested type exists (e.g. no JSON chunk).
    MissingChunk(u32),
    /// The JSON chunk is not valid UTF-8.
    InvalidJsonUtf8,
}

impl std::fmt::Display for GlbError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            GlbError::TooShort => write!(f, "GLB file is shorter than its 12-byte header"),
            GlbError::BadMagic(m) => write!(f, "GLB magic mismatch: 0x{:08X}", m),
            GlbError::UnsupportedVersion(v) => {
                write!(f, "unsupported GLB version {} (only 2 is supported)", v)
            }
            GlbError::LengthMismatch { declared, actual } => write!(
                f,
                "GLB header declares {} bytes but the file holds {}",
                declared, actual
            ),
            GlbError::TruncatedChunk { at, need, have } => write!(
                f,
                "chunk at byte {} needs {} bytes but only {} remain",
                at, need, have
            ),
            GlbError::UnknownChunkType(t) => {
                write!(f, "unknown GLB chunk type 0x{:08X}", t)
            }
            GlbError::MissingChunk(t) => {
                write!(f, "GLB has no chunk of type 0x{:08X}", t)
            }
            GlbError::InvalidJsonUtf8 => write!(f, "GLB JSON chunk is not valid UTF-8"),
        }
    }
}

impl std::error::Error for GlbError {}

fn read_u32_le(bytes: &[u8], at: usize) -> Option<u32> {
    let end = at.checked_add(4)?;
    let slice = bytes.get(at..end)?;
    Some(u32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

/// Describes the chunks in a GLB body without copying the payload.
///
/// The returned offsets point into the original byte slice, so the caller can
/// borrow the JSON and BIN payloads directly instead of allocating copies of
/// what may be tens of megabytes of geometry.
pub fn read_glb_chunks(bytes: &[u8]) -> Result<(GlbHeader, Vec<GlbChunk>), GlbError> {
    if bytes.len() < 12 {
        return Err(GlbError::TooShort);
    }

    let magic = read_u32_le(bytes, 0).ok_or(GlbError::TooShort)?;
    if magic != GLB_MAGIC {
        return Err(GlbError::BadMagic(magic));
    }

    let version = read_u32_le(bytes, 4).ok_or(GlbError::TooShort)?;
    if version != 2 {
        return Err(GlbError::UnsupportedVersion(version));
    }

    // The header's length is the total size of the container: it is the
    // authoritative bound, so trailing bytes are rejected instead of being
    // parsed as extra chunks.
    let length = read_u32_le(bytes, 8).ok_or(GlbError::TooShort)?;
    let declared_len = length as usize;
    if declared_len != bytes.len() {
        return Err(GlbError::LengthMismatch {
            declared: length,
            actual: bytes.len(),
        });
    }

    let mut chunks = Vec::new();
    let mut cursor = 12usize;

    while cursor < declared_len {
        let declared = read_u32_le(bytes, cursor).ok_or(GlbError::TruncatedChunk {
            at: cursor,
            need: 4,
            have: declared_len - cursor,
        })?;
        let type_at = cursor.checked_add(4).ok_or(GlbError::TruncatedChunk {
            at: cursor,
            need: 8,
            have: declared_len - cursor,
        })?;
        let chunk_type = read_u32_le(bytes, type_at).ok_or(GlbError::TruncatedChunk {
            at: type_at,
            need: 4,
            have: declared_len.saturating_sub(type_at),
        })?;

        if chunk_type != CHUNK_TYPE_JSON && chunk_type != CHUNK_TYPE_BIN {
            return Err(GlbError::UnknownChunkType(chunk_type));
        }

        let payload_offset = type_at + 4;
        let payload_length = declared as usize;
        let payload_end = payload_offset
            .checked_add(payload_length)
            .ok_or(GlbError::TruncatedChunk {
                at: payload_offset,
                need: payload_length,
                have: declared_len.saturating_sub(payload_offset),
            })?;
        if payload_end > declared_len {
            return Err(GlbError::TruncatedChunk {
                at: payload_offset,
                need: payload_length,
                have: declared_len - payload_offset,
            });
        }

        chunks.push(GlbChunk {
            chunk_type,
            offset: payload_offset,
            length: payload_length,
        });

        // Chunks are padded to 4-byte alignment; skip any padding. The
        // cursor always advances by at least the 8-byte chunk header, so the
        // loop terminates.
        let padded = pad4_checked(payload_length).ok_or(GlbError::TruncatedChunk {
            at: payload_offset,
            need: payload_length,
            have: declared_len.saturating_sub(payload_offset),
        })?;
        cursor = payload_offset
            .checked_add(padded)
            .ok_or(GlbError::TruncatedChunk {
                at: payload_offset,
                need: padded,
                have: declared_len.saturating_sub(payload_offset),
            })?;
    }

    Ok((GlbHeader { magic, version, length }, chunks))
}

/// Rounds `n` up to the next multiple of four.
///
/// Saturates at the top of `usize` instead of overflowing.
pub fn pad4(n: usize) -> usize {
    n.saturating_add(3) & !3
}

fn pad4_checked(n: usize) -> Option<usize> {
    Some(n.checked_add(3)? & !3)
}

/// Extracts the JSON payload as a string.
pub fn json_payload<'a>(bytes: &'a [u8], chunks: &[GlbChunk]) -> Result<&'a str, GlbError> {
    let chunk = chunks
        .iter()
        .find(|chunk| chunk.chunk_type == CHUNK_TYPE_JSON)
        .ok_or(GlbError::MissingChunk(CHUNK_TYPE_JSON))?;
    let end = chunk
        .offset
        .checked_add(chunk.length)
        .ok_or(GlbError::TruncatedChunk {
            at: chunk.offset,
            need: chunk.length,
            have: bytes.len().saturating_sub(chunk.offset),
        })?;
    let slice = bytes
        .get(chunk.offset..end)
        .ok_or(GlbError::TruncatedChunk {
            at: chunk.offset,
            need: chunk.length,
            have: bytes.len().saturating_sub(chunk.offset),
        })?;
    std::str::from_utf8(slice).map_err(|_| GlbError::InvalidJsonUtf8)
}

/// Extracts the binary payload.
pub fn bin_payload<'a>(bytes: &'a [u8], chunks: &[GlbChunk]) -> &'a [u8] {
    for chunk in chunks {
        if chunk.chunk_type == CHUNK_TYPE_BIN {
            if let Some(end) = chunk.offset.checked_add(chunk.length) {
                if let Some(slice) = bytes.get(chunk.offset..end) {
                    return slice;
                }
            }
        }
    }
    &[]
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Builds a GLB from `(chunk type, payload)` pairs, padding each payload
    /// to four bytes and writing the exact total length into the header.
    fn build(chunks: &[(u32, &[u8])]) -> Vec<u8> {
        let mut body = Vec::new();
        for (chunk_type, payload) in chunks {
            body.extend_from_slice(&(payload.len() as u32).to_le_bytes());
            body.extend_from_slice(&chunk_type.to_le_bytes());
            body.extend_from_slice(payload);
            body.extend(std::iter::repeat_n(
                0u8,
                pad4(payload.len()) - payload.len(),
            ));
        }
        let total = 12 + body.len();
        let mut out = Vec::with_capacity(total);
        out.extend_from_slice(&GLB_MAGIC.to_le_bytes());
        out.extend_from_slice(&2u32.to_le_bytes());
        out.extend_from_slice(&(total as u32).to_le_bytes());
        out.extend_from_slice(&body);
        out
    }

    #[test]
    fn the_declared_length_is_the_authoritative_bound() {
        // A second chunk exists on disk but lies past the declared length:
        // it must not be parsed as part of the container.
        let bytes = build(&[
            (CHUNK_TYPE_JSON, b"{}"),
            (CHUNK_TYPE_BIN, &[1, 2, 3, 4]),
        ]);
        let json_chunk_end = 12 + 8 + 4;
        let mut truncated = bytes.clone();
        truncated[8..12].copy_from_slice(&(json_chunk_end as u32).to_le_bytes());
        assert_eq!(
            read_glb_chunks(&truncated),
            Err(GlbError::LengthMismatch {
                declared: json_chunk_end as u32,
                actual: bytes.len()
            })
        );
    }

    #[test]
    fn chunk_payload_beyond_the_file_is_a_typed_truncation() {
        let mut bytes = build(&[(CHUNK_TYPE_JSON, b"{}")]);
        bytes[12..16].copy_from_slice(&16u32.to_le_bytes());
        assert!(matches!(
            read_glb_chunks(&bytes),
            Err(GlbError::TruncatedChunk { .. })
        ));
    }

    #[test]
    fn zero_length_chunks_terminate() {
        let bytes = build(&[(CHUNK_TYPE_JSON, b""), (CHUNK_TYPE_BIN, b"")]);
        let (_, chunks) = read_glb_chunks(&bytes).unwrap();
        assert_eq!(chunks.len(), 2);
    }

    #[test]
    fn invalid_json_utf8_is_reported_distinctly() {
        let bytes = build(&[(CHUNK_TYPE_JSON, &[0xFF, 0xFE])]);
        let (_, chunks) = read_glb_chunks(&bytes).unwrap();
        assert_eq!(json_payload(&bytes, &chunks), Err(GlbError::InvalidJsonUtf8));
    }

    #[test]
    fn missing_json_chunk_is_reported_as_missing() {
        let bytes = build(&[(CHUNK_TYPE_BIN, &[1, 2, 3, 4])]);
        let (_, chunks) = read_glb_chunks(&bytes).unwrap();
        assert_eq!(
            json_payload(&bytes, &chunks),
            Err(GlbError::MissingChunk(CHUNK_TYPE_JSON))
        );
    }

    #[test]
    fn padding_rounds_up_without_overflowing() {
        assert_eq!(pad4(0), 0);
        assert_eq!(pad4(1), 4);
        assert_eq!(pad4(4), 4);
        assert_eq!(pad4(5), 8);
        // Must not panic in debug builds.
        assert_eq!(pad4(usize::MAX), usize::MAX & !3);
        assert_eq!(pad4_checked(usize::MAX), None);
    }

    #[test]
    fn a_chunk_ending_exactly_at_the_declared_length_is_accepted() {
        let bytes = build(&[(CHUNK_TYPE_JSON, b"{}")]);
        let (header, chunks) = read_glb_chunks(&bytes).unwrap();
        assert_eq!(header.length as usize, bytes.len());
        assert_eq!(
            chunks,
            vec![GlbChunk {
                chunk_type: CHUNK_TYPE_JSON,
                offset: 20,
                length: 2,
            }]
        );
        assert_eq!(json_payload(&bytes, &chunks).unwrap(), "{}");
    }

    #[test]
    fn a_huge_chunk_length_is_a_typed_truncation() {
        let mut bytes = build(&[(CHUNK_TYPE_JSON, b"{}")]);
        bytes[12..16].copy_from_slice(&u32::MAX.to_le_bytes());
        assert!(matches!(
            read_glb_chunks(&bytes),
            Err(GlbError::TruncatedChunk { .. })
        ));
    }

    #[test]
    fn a_partial_chunk_header_is_a_typed_truncation() {
        // Header plus half a chunk header, with an exact declared length.
        let mut bytes = vec![0u8; 16];
        bytes[0..4].copy_from_slice(&GLB_MAGIC.to_le_bytes());
        bytes[4..8].copy_from_slice(&2u32.to_le_bytes());
        bytes[8..12].copy_from_slice(&16u32.to_le_bytes());
        assert_eq!(
            read_glb_chunks(&bytes),
            Err(GlbError::TruncatedChunk {
                at: 16,
                need: 4,
                have: 0,
            })
        );
    }

    #[test]
    fn accessors_bound_chunks_that_did_not_come_from_the_reader() {
        // `GlbChunk` fields are public, so the accessors must not trust them.
        let bytes = [0u8; 8];
        let json = GlbChunk {
            chunk_type: CHUNK_TYPE_JSON,
            offset: usize::MAX,
            length: 4,
        };
        let bin = GlbChunk {
            chunk_type: CHUNK_TYPE_BIN,
            offset: usize::MAX,
            length: 4,
        };
        assert!(matches!(
            json_payload(&bytes, &[json]),
            Err(GlbError::TruncatedChunk { .. })
        ));
        assert_eq!(bin_payload(&bytes, &[bin]), &[]);
    }
}
