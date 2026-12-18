//! Clean-room Rockstar RAGE resource image decoder and GTA 5 drawable/skeleton reader.
//!
//! This module implements the parts of the RAGE resource container that were
//! established empirically against real GTA 5 `.ydr` / `.ydd` / `.yft` / `.ytd`
//! resources (see `docs/RAGE_FORMAT_NOTES.md` for the recorded observations):
//!
//! 1. **Container.** A RSC7 resource is a 16-byte header
//!    `{ u32 magic, u32 version, u32 system_flags, u32 graphics_flags }`
//!    followed by **one** raw-DEFLATE stream. Decompression yields a memory
//!    image whose length is an exact multiple of the 4 KiB RAGE page size.
//!    The image is simultaneously the *system* (CPU metadata) and *graphics*
//!    (vertex / index buffers) segment: a structure pointer of `0x50xxxxxx`
//!    addresses system offset `ptr - 0x5000_0000`, and `0x60xxxxxx` addresses
//!    graphics offset `ptr - 0x6000_0000`.
//!
//! 2. **Drawable.** The system segment of a `.ydr` begins with the
//!    `gr::Drawable` record, whose layout was cross-validated against an
//!    independent CodeWalker XML dump of the same asset.
//!
//! 3. **Shader group.** Each `gr::Shader` entry is 48 bytes and carries the
//!    shader name pointer, the Jenkins-style name hash, the file name hash and
//!    the parameter count.
//!
//! 4. **Skeleton.** `gr::Skeleton` stores 80-byte bone records with a
//!    NUL-terminated, contiguous name pool.
//!
//! 5. **Vertex layout.** The "GTAV1" vertex layout is
//!    `Position, BlendWeights, BlendIndices, Normal, Colour0, TexCoord0, Tangent`
//!    with a 60-byte stride.
//!
//! The parser is deliberately tolerant: every field that could not be
//! confirmed is reported as `Option`/`unknown` rather than guessed, so callers
//! can distinguish observed data from inference.

use ow_math::{Vec2, Vec3, Vec4};

/// Standard little-endian 32-bit RSC7 magic (`RSC7` in ASCII).
pub const RSC7_MAGIC: u32 = 0x3743_5352;

/// Alternative RSC7 magic (`RSC\x07`).
pub const RSC7_ALT_MAGIC: u32 = 0x0743_5352;

/// Resource version for standalone 3D model drawables (`.ydr`).
pub const RSC7_VERSION_DRAWABLE: u32 = 165;

/// Resource version for drawable dictionaries (`.ydd`).
pub const RSC7_VERSION_DRAWABLE_DICT: u32 = 165;

/// Resource version for fragments / destructible models (`.yft`).
pub const RSC7_VERSION_FRAGMENT: u32 = 162;

/// Resource version for texture dictionaries (`.ytd`).
pub const RSC7_VERSION_TEXTURE_DICT: u32 = 13;

/// Resource version for static collision bounds (`.ybn`).
pub const RSC7_VERSION_BOUNDS: u32 = 43;

/// Base virtual address of the system (CPU metadata) arena.
pub const RAGE_SYSTEM_BASE: u64 = 0x5000_0000;

/// Base virtual address of the graphics (vertex / index buffer) arena.
pub const RAGE_GRAPHICS_BASE: u64 = 0x6000_0000;

/// RAGE virtual memory page size. Decompressed resource images are always an
/// exact multiple of this value.
pub const RAGE_PAGE_SIZE: usize = 0x1000;

/// Size of the RSC7 container header in bytes.
pub const RSC7_HEADER_SIZE: usize = 16;

/// Largest decompressed resource image accepted by [`RageImage::decode`].
///
/// The compressed body is untrusted input (a resource can come from a
/// downloaded archive), and a few kilobytes of DEFLATE can expand to
/// gigabytes. Real GTA 5 resource images are a few megabytes, so 256 MiB
/// leaves ample headroom while bounding the allocation. Use
/// [`RageImage::decode_with_limit`] to choose a different cap.
pub const MAX_RESOURCE_IMAGE_SIZE: usize = 256 * 1024 * 1024;

/// Errors produced while decoding RAGE resources.
#[derive(Debug)]
pub enum RageError {
    /// The buffer is shorter than the requested structure.
    Truncated { need: usize, have: usize },
    /// The container magic is not `RSC7`.
    BadMagic(u32),
    /// The resource version is outside the range this build understands.
    UnsupportedVersion(u32),
    /// The compressed body could not be inflated.
    Inflate(String),
    /// The decompressed image would exceed the configured size limit.
    TooLarge { limit: usize },
    /// A structure pointer did not resolve inside the resource image.
    BadPointer(u64),
    /// The resource is structurally valid but semantically unexpected.
    Malformed(&'static str),
}

impl std::fmt::Display for RageError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            RageError::Truncated { need, have } => {
                write!(f, "RAGE resource truncated: need {need} bytes, have {have}")
            }
            RageError::BadMagic(m) => write!(f, "not an RSC7 resource (magic 0x{m:08X})"),
            RageError::UnsupportedVersion(v) => write!(f, "unsupported RAGE resource version {v}"),
            RageError::Inflate(msg) => write!(f, "RAGE resource inflate failed: {msg}"),
            RageError::TooLarge { limit } => {
                write!(f, "RAGE resource image exceeds the {limit}-byte size limit")
            }
            RageError::BadPointer(p) => write!(f, "RAGE pointer 0x{p:016X} outside the resource image"),
            RageError::Malformed(what) => write!(f, "malformed RAGE resource: {what}"),
        }
    }
}

impl std::error::Error for RageError {}

/// The 16-byte RSC7 container header.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RageHeader {
    /// `RSC7` magic.
    pub magic: u32,
    /// Resource type version (165 = drawable, 162 = fragment, 13 = texture dict).
    pub version: u32,
    /// System-segment page allocation descriptor.
    pub system_flags: u32,
    /// Graphics-segment page allocation descriptor.
    pub graphics_flags: u32,
}

impl RageHeader {
    /// Parses the container header from the first 16 bytes of a resource.
    pub fn parse(bytes: &[u8]) -> Result<Self, RageError> {
        if bytes.len() < RSC7_HEADER_SIZE {
            return Err(RageError::Truncated {
                need: RSC7_HEADER_SIZE,
                have: bytes.len(),
            });
        }
        let magic = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
        if magic != RSC7_MAGIC && magic != RSC7_ALT_MAGIC {
            return Err(RageError::BadMagic(magic));
        }
        Ok(RageHeader {
            magic,
            version: u32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]),
            system_flags: u32::from_le_bytes([bytes[8], bytes[9], bytes[10], bytes[11]]),
            graphics_flags: u32::from_le_bytes([bytes[12], bytes[13], bytes[14], bytes[15]]),
        })
    }

    /// True when the magic matches a known RSC7 variant.
    pub fn is_rsc7(&self) -> bool {
        self.magic == RSC7_MAGIC || self.magic == RSC7_ALT_MAGIC
    }
}

/// A decoded RAGE resource: the header plus the flattened memory image.
///
/// The image is a single flat buffer. Structure pointers are *virtual* and
/// are resolved against the two arena bases through [`RageImage::system_ptr`]
/// and [`RageImage::graphics_ptr`].
#[derive(Debug, Clone)]
pub struct RageImage {
    /// Container header.
    pub header: RageHeader,
    /// Decompressed, page-aligned memory image.
    pub image: Vec<u8>,
}

impl RageImage {
    /// Decodes a complete RSC7 resource from disk bytes.
    ///
    /// The body after the header is a single raw-DEFLATE stream. Some RAGE
    /// writers emit a zlib-wrapped stream instead, so both are attempted.
    /// The decompressed image is capped at [`MAX_RESOURCE_IMAGE_SIZE`];
    /// use [`RageImage::decode_with_limit`] to pick another cap.
    pub fn decode(bytes: &[u8]) -> Result<Self, RageError> {
        Self::decode_with_limit(bytes, MAX_RESOURCE_IMAGE_SIZE)
    }

    /// Decodes a complete RSC7 resource, rejecting images larger than
    /// `max_image_size` bytes.
    ///
    /// The limit is enforced by the inflater while it produces output, so a
    /// highly compressible "decompression bomb" is rejected without ever
    /// allocating more than the limit.
    pub fn decode_with_limit(bytes: &[u8], max_image_size: usize) -> Result<Self, RageError> {
        let header = RageHeader::parse(bytes)?;
        let body = &bytes[RSC7_HEADER_SIZE..];
        let image = inflate_resource_body(body, max_image_size)?;
        Ok(RageImage { header, image })
    }

    /// Length of the memory image in bytes.
    pub fn len(&self) -> usize {
        self.image.len()
    }

    /// True when the image holds no data.
    pub fn is_empty(&self) -> bool {
        self.image.is_empty()
    }

    /// Resolves a virtual pointer into a system-segment offset.
    ///
    /// Accepts both 32-bit and 64-bit encodings of the pointer, but rejects
    /// values whose upper 32 bits are set.
    pub fn system_ptr(&self, pointer: u64) -> Option<usize> {
        self.resolve(pointer, RAGE_SYSTEM_BASE)
    }

    /// Resolves a virtual pointer into a graphics-segment offset.
    ///
    /// Accepts both 32-bit and 64-bit encodings of the pointer, but rejects
    /// values whose upper 32 bits are set.
    pub fn graphics_ptr(&self, pointer: u64) -> Option<usize> {
        self.resolve(pointer, RAGE_GRAPHICS_BASE)
    }

    /// Resolves a virtual pointer that may target either arena.
    ///
    /// System pointers win when the value falls in the system range, otherwise
    /// the graphics range is tried. This mirrors how RAGE's own loader treats
    /// the two arenas as two views over one image.
    pub fn resolve_any(&self, pointer: u64) -> Option<usize> {
        self.system_ptr(pointer).or_else(|| self.graphics_ptr(pointer))
    }

    fn resolve(&self, pointer: u64, base: u64) -> Option<usize> {
        if pointer == 0 {
            return None;
        }
        // RAGE stores 64-bit pointers whose upper half is zero on x64. A
        // value with the upper half set is malformed: masking it would make
        // it resolve to an unrelated address, so it is rejected instead.
        if pointer >> 32 != 0 {
            return None;
        }
        let address = pointer;
        if address < base {
            return None;
        }
        let offset = (address - base) as usize;
        if offset >= self.image.len() {
            return None;
        }
        Some(offset)
    }

    /// Reads a NUL-terminated UTF-8 string starting at `offset`.
    pub fn cstr(&self, offset: usize) -> Option<&str> {
        self.cstr_bounded(offset, usize::MAX)
    }

    /// Reads a NUL-terminated UTF-8 string of at most `max` bytes at `offset`.
    ///
    /// Returns `None` when no terminator appears within the first `max` bytes,
    /// so a hostile image without a NUL cannot force a scan of the whole tail.
    pub fn cstr_bounded(&self, offset: usize, max: usize) -> Option<&str> {
        let rest = self.image.get(offset..)?;
        let window = &rest[..rest.len().min(max)];
        let end = window.iter().position(|&b| b == 0)?;
        std::str::from_utf8(&window[..end]).ok()
    }

    /// Reads a NUL-terminated string at a virtual pointer.
    pub fn cstr_at(&self, pointer: u64) -> Option<&str> {
        self.resolve_any(pointer).and_then(|o| self.cstr(o))
    }

    /// Reads a NUL-terminated string of at most `max` bytes at a virtual
    /// pointer.
    pub fn cstr_at_bounded(&self, pointer: u64, max: usize) -> Option<&str> {
        self.resolve_any(pointer)
            .and_then(|offset| self.cstr_bounded(offset, max))
    }

    /// Reads a little-endian `u8` at `offset`.
    pub fn u8_at(&self, offset: usize) -> Option<u8> {
        self.image.get(offset).copied()
    }

    /// Reads a little-endian `u16` at `offset`.
    pub fn u16_at(&self, offset: usize) -> Option<u16> {
        let b = self.image.get(offset..)?.get(..2)?;
        Some(u16::from_le_bytes([b[0], b[1]]))
    }

    /// Reads a little-endian `u32` at `offset`.
    pub fn u32_at(&self, offset: usize) -> Option<u32> {
        let b = self.image.get(offset..)?.get(..4)?;
        Some(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }

    /// Reads a little-endian `i32` at `offset`.
    pub fn i32_at(&self, offset: usize) -> Option<i32> {
        self.u32_at(offset).map(|v| v as i32)
    }

    /// Reads a little-endian `u64` at `offset`.
    pub fn u64_at(&self, offset: usize) -> Option<u64> {
        let b = self.image.get(offset..)?.get(..8)?;
        Some(u64::from_le_bytes([
            b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7],
        ]))
    }

    /// Reads a little-endian `f32` at `offset`.
    pub fn f32_at(&self, offset: usize) -> Option<f32> {
        self.u32_at(offset).map(f32::from_bits)
    }

    /// Reads three consecutive `f32` values as a vector.
    pub fn vec3_at(&self, offset: usize) -> Option<Vec3> {
        Some(Vec3::new(
            self.f32_at(offset)?,
            self.f32_at(offset + 4)?,
            self.f32_at(offset + 8)?,
        ))
    }

    /// Reads two consecutive `f32` values as a vector.
    pub fn vec2_at(&self, offset: usize) -> Option<Vec2> {
        Some(Vec2::new(self.f32_at(offset)?, self.f32_at(offset + 4)?))
    }

    /// Reads four consecutive `f32` values as a vector.
    pub fn vec4_at(&self, offset: usize) -> Option<Vec4> {
        Some(Vec4::new(
            self.f32_at(offset)?,
            self.f32_at(offset + 4)?,
            self.f32_at(offset + 8)?,
            self.f32_at(offset + 12)?,
        ))
    }
}

/// Inflates a RAGE resource body, rejecting output larger than `limit`.
///
/// Real GTA 5 resources use a single raw-DEFLATE stream. A zlib-wrapped
/// stream is accepted as a fallback because some community tools re-emit
/// resources in that form. Both attempts are bounded by `limit`, which the
/// inflater enforces as it produces output (not after the fact), so a
/// decompression bomb cannot allocate past the cap.
fn inflate_resource_body(body: &[u8], limit: usize) -> Result<Vec<u8>, RageError> {
    // Real GTA 5 resources are raw DEFLATE; a zlib wrapper is only a
    // compatibility fallback for re-emitted files. If the raw interpretation
    // hits the size cap the input is a bomb under the canonical encoding, so
    // the fallback is not attempted (it would only allocate another capped
    // buffer).
    let candidate = match inflate_with_limit(body, false, limit) {
        Ok(image) => image,
        Err(RageError::TooLarge { .. }) => return Err(RageError::TooLarge { limit }),
        Err(raw_error) => match inflate_with_limit(body, true, limit) {
            Ok(image) => image,
            Err(RageError::TooLarge { .. }) => return Err(RageError::TooLarge { limit }),
            Err(_) => return Err(raw_error),
        },
    };

    if candidate.len() > limit {
        return Err(RageError::TooLarge { limit });
    }
    if candidate.is_empty() {
        return Err(RageError::Inflate("decompressed to zero bytes".into()));
    }
    // RAGE images are always an exact multiple of the page size.
    if candidate.len() % RAGE_PAGE_SIZE != 0 {
        return Err(RageError::Inflate(format!(
            "decompressed {} bytes, not a multiple of the {}-byte page size",
            candidate.len(),
            RAGE_PAGE_SIZE
        )));
    }
    Ok(candidate)
}

/// Inflates one interpretation (raw DEFLATE or zlib-wrapped) with a cap.
fn inflate_with_limit(body: &[u8], zlib: bool, limit: usize) -> Result<Vec<u8>, RageError> {
    let result = if zlib {
        miniz_oxide::inflate::decompress_to_vec_zlib_with_limit(body, limit)
    } else {
        miniz_oxide::inflate::decompress_to_vec_with_limit(body, limit)
    };
    match result {
        Ok(image) if image.len() > limit => Err(RageError::TooLarge { limit }),
        Ok(image) => Ok(image),
        Err(error) if error.status == miniz_oxide::inflate::TINFLStatus::HasMoreOutput => {
            Err(RageError::TooLarge { limit })
        }
        Err(error) => {
            // `DecompressError` owns the partial output; never Debug-format it.
            // That would materialise the whole buffer as decimal text (several
            // times the size cap) while the buffer is still alive. The status
            // alone identifies the failure.
            let status = error.status;
            drop(error);
            Err(RageError::Inflate(format!("{status:?}")))
        }
    }
}

/// Semantic of a vertex channel, matching the RAGE channel bit assignments.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VertexSemantic {
    /// Object-space position.
    Position,
    /// Normalised skin blend weights.
    BlendWeights,
    /// Skin bone indices.
    BlendIndices,
    /// Object-space normal.
    Normal,
    /// Primary vertex colour.
    Color0,
    /// Secondary vertex colour.
    Color1,
    /// Primary texture coordinate set.
    TexCoord0,
    /// Secondary texture coordinate set.
    TexCoord1,
    /// Tangent vector (with handedness in `w`).
    Tangent,
    /// A semantic this build does not name.
    Other(u8),
}

impl VertexSemantic {
    /// Maps a RAGE channel bit to a semantic.
    pub fn from_bit(bit: u8) -> Self {
        match bit {
            0 => VertexSemantic::Position,
            1 => VertexSemantic::BlendWeights,
            2 => VertexSemantic::BlendIndices,
            3 => VertexSemantic::Normal,
            4 => VertexSemantic::Color0,
            5 => VertexSemantic::Color1,
            6 => VertexSemantic::TexCoord0,
            7 => VertexSemantic::TexCoord1,
            14 => VertexSemantic::Tangent,
            other => VertexSemantic::Other(other),
        }
    }
}

/// Storage format of a vertex channel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VertexFormat {
    /// One 32-bit float.
    Float1,
    /// Two 32-bit floats.
    Float2,
    /// Three 32-bit floats.
    Float3,
    /// Four 32-bit floats.
    Float4,
    /// Four unsigned bytes, normalised to `[0, 1]`.
    UByte4Norm,
    /// Four unsigned bytes, used as bone indices.
    UByte4,
    /// Two 16-bit signed integers.
    Short2,
    /// Four 16-bit signed integers.
    Short4,
    /// Two 16-bit floats.
    Half2,
    /// Four 16-bit floats.
    Half4,
    /// A format this build does not name.
    Unknown(u8),
}

impl VertexFormat {
    /// Size of one element of this format in bytes.
    pub fn byte_size(self) -> usize {
        match self {
            VertexFormat::Float1 => 4,
            VertexFormat::Float2 => 8,
            VertexFormat::Float3 => 12,
            VertexFormat::Float4 => 16,
            VertexFormat::UByte4Norm | VertexFormat::UByte4 => 4,
            VertexFormat::Short2 => 4,
            VertexFormat::Short4 => 8,
            VertexFormat::Half2 => 4,
            VertexFormat::Half4 => 8,
            VertexFormat::Unknown(_) => 0,
        }
    }

    /// Number of components in one element of this format.
    pub fn component_count(self) -> usize {
        match self {
            VertexFormat::Float1 => 1,
            VertexFormat::Float2 | VertexFormat::Half2 => 2,
            VertexFormat::Float3 => 3,
            VertexFormat::Float4 | VertexFormat::Half4 => 4,
            VertexFormat::UByte4Norm | VertexFormat::UByte4 | VertexFormat::Short4 => 4,
            VertexFormat::Short2 => 2,
            VertexFormat::Unknown(_) => 0,
        }
    }
}

/// One channel of a vertex declaration.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VertexChannel {
    /// Channel meaning.
    pub semantic: VertexSemantic,
    /// Storage format.
    pub format: VertexFormat,
    /// Byte offset of the channel inside one vertex.
    pub offset: usize,
}

/// A vertex declaration: the ordered channel list plus the vertex stride.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VertexDeclaration {
    /// RAGE semantic bitmask of the channels present.
    pub flags: u32,
    /// Distance in bytes between consecutive vertices.
    pub stride: u32,
    /// Channels in declaration order.
    pub channels: Vec<VertexChannel>,
}

/// Packed format nibbles observed in every real vertex declaration examined:
/// nibble *b* is the storage format of semantic bit *b*.
const OBSERVED_PACKED_FORMATS: u64 = 0x7755_5555_5599_6996;

/// The real GTAV1 semantic bitmask: Position, BlendWeights, BlendIndices,
/// Normal, Colour0, TexCoord0, Tangent.
const GTAV1_FLAGS: u32 = 0x405F;

impl VertexDeclaration {
    /// The GTA V "GTAV1" layout: `Position, BlendWeights, BlendIndices, Normal,
    /// Colour0, TexCoord0, Tangent` with a 60-byte stride.
    ///
    /// `0x405F` is the flag word observed on real weapon declarations.
    /// `0x0059` is a different 36-byte static-prop layout (Position, Normal,
    /// Colour0, TexCoord0), not GTAV1.
    ///
    /// This layout was cross-validated against an independent CodeWalker XML
    /// dump of the same weapon asset: the blend weights, blend indices, vertex
    /// colour and texture coordinates decoded from real resource bytes match
    /// the XML values exactly.
    pub fn gta_v1() -> Self {
        // The constants above are the real GTAV1 word, whose formats are all
        // known; an empty fallback keeps the function panic-free.
        let channels = decode_channels(GTAV1_FLAGS, OBSERVED_PACKED_FORMATS).unwrap_or_default();
        let stride = channels
            .last()
            .map(|channel| channel.offset + channel.format.byte_size())
            .unwrap_or(0) as u32;
        VertexDeclaration {
            flags: GTAV1_FLAGS,
            stride,
            channels,
        }
    }

    /// Finds the channel with the given semantic.
    pub fn channel(&self, semantic: VertexSemantic) -> Option<&VertexChannel> {
        self.channels.iter().find(|c| c.semantic == semantic)
    }
}

/// Decodes a channel list from a declaration's semantic bitmask and packed
/// format word.
///
/// The format of semantic bit *b* is nibble *b* of the packed word,
/// `(packed >> (4 * b)) & 0xF`; the nibbles are *not* consumed by a cursor
/// over the set bits. Channels are laid out contiguously in ascending bit
/// order starting at offset 0.
///
/// Returns `None` when a set bit carries an unknown format: such a channel has
/// no known size, and dropping it would silently shift every later channel
/// toward zero, so the whole declaration is rejected instead.
fn decode_channels(flags: u32, packed: u64) -> Option<Vec<VertexChannel>> {
    let mut channels = Vec::new();
    let mut offset = 0usize;
    // The packed word holds 16 nibbles.
    for bit in 0..16u8 {
        if flags & (1u32 << bit) == 0 {
            continue;
        }
        let format = VertexFormat::from_packed(((packed >> (u32::from(bit) * 4)) & 0xF) as u32);
        let size = format.byte_size();
        if size == 0 {
            return None;
        }
        channels.push(VertexChannel {
            semantic: VertexSemantic::from_bit(bit),
            format,
            offset,
        });
        offset += size;
    }
    Some(channels)
}

/// A decoded vertex in the engine-neutral layout.
///
/// Channel values are decoded bit-for-bit from the resource: non-finite floats
/// (NaN / infinity) are preserved rather than sanitised, so callers must
/// validate them before feeding a vertex into transforms or rendering.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RageVertex {
    /// Object-space position.
    pub position: Vec3,
    /// Normalised skin blend weights.
    pub blend_weights: [f32; 4],
    /// Skin bone indices.
    pub blend_indices: [u32; 4],
    /// Object-space normal.
    pub normal: Vec3,
    /// Vertex colour in `[0, 1]`.
    pub color: [f32; 4],
    /// Primary texture coordinates.
    pub uv0: Vec2,
    /// Tangent with handedness in `w`.
    pub tangent: Vec4,
}

impl Default for RageVertex {
    fn default() -> Self {
        RageVertex {
            position: Vec3::ZERO,
            blend_weights: [1.0, 0.0, 0.0, 0.0],
            blend_indices: [0, 0, 0, 0],
            normal: Vec3::UP,
            color: [1.0, 1.0, 1.0, 1.0],
            uv0: Vec2::ZERO,
            tangent: Vec4::new(1.0, 0.0, 0.0, 1.0),
        }
    }
}

/// A decoded geometry (one sub-mesh) of a drawable.
#[derive(Debug, Clone)]
pub struct RageGeometry {    /// Index of the owning LOD.
    pub lod_index: usize,
    /// Index of the geometry inside its LOD.
    pub geometry_index: usize,
    /// Vertex declaration used by the buffers.
    pub declaration: VertexDeclaration,
    /// Decoded vertices.
    pub vertices: Vec<RageVertex>,
    /// Triangle indices.
    pub indices: Vec<u32>,
}

impl RageGeometry {
    /// Parses a geometry record at an explicit image offset.
    ///
    /// Ped `.ydd` files wrap their drawables differently from `.ydr`, so the
    /// geometry records are reached by scanning rather than by a fixed
    /// drawable layout.
    pub fn parse_at(
        image: &RageImage,
        offset: usize,
        lod_index: usize,
        geometry_index: usize,
    ) -> Option<Self> {
        parse_geometry(image, offset, lod_index, geometry_index)
    }
}

/// A shader entry of a `gr::ShaderGroup`.
#[derive(Debug, Clone)]
pub struct RageShader {
    /// Shader name, when the name pool could be read.
    pub name: Option<String>,
    /// Hash of the shader name.
    pub name_hash: u32,
    /// Hash of the shader file name.
    pub file_name_hash: u32,
    /// RAGE shader flags.
    pub flags: u32,
    /// Number of shader parameters bound by this shader.
    pub parameter_count: u32,
    /// Number of those parameters that are texture samplers.
    pub texture_parameter_count: u32,
    /// First of the two small `u16` fields, whose meaning is not established.
    pub bucket: u16,
    /// Second of the two small `u16` fields, whose meaning is not established.
    pub unknown_u16: u16,
}

/// A bounding volume attached to a drawable.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RageBound {
    /// Bounding sphere centre.
    pub sphere_center: Vec3,
    /// Bounding sphere radius.
    pub sphere_radius: f32,
    /// Axis-aligned bounding box minimum.
    pub box_min: Vec3,
    /// Axis-aligned bounding box maximum.
    pub box_max: Vec3,
}

/// A decoded `gr::Drawable` (a `.ydr`, or the drawable half of a `.yft`).
#[derive(Debug, Clone)]
pub struct RageDrawable {
    /// Bounding volume.
    pub bound: RageBound,
    /// LOD switch distances, high to low.
    pub lod_distances: [f32; 4],
    /// Packed LOD flags.
    pub flags: u32,
    /// Shaders bound by this drawable.
    pub shaders: Vec<RageShader>,
    /// Decoded geometry, grouped by LOD.
    pub lods: Vec<Vec<RageGeometry>>,
}

/// Offsets inside the `gr::Drawable` record, relative to the record start.
mod drawable_layout {
    pub const LOD_ARRAY: usize = 0x00;
    #[allow(dead_code)]
    pub const GEOMETRY_ARRAY: usize = 0x08;
    pub const SHADER_GROUP: usize = 0x08;
    pub const SPHERE_CENTER: usize = 0x18;
    pub const SPHERE_RADIUS: usize = 0x24;
    pub const BOX_MIN: usize = 0x28;
    pub const BOX_MAX: usize = 0x38;
    pub const LOD_DISTANCES: usize = 0x68;
    pub const FLAGS: usize = 0x78;
}

/// Byte size of one `gr::Shader` entry.
const SHADER_ENTRY_SIZE: usize = 48;

/// Upper bound for the shader slots read from one `gr::ShaderGroup`.
///
/// A group normally holds one entry per LOD (eight at most), but the count
/// field is attacker-controlled, so the loop is bounded.
const MAX_SHADER_SLOTS: usize = 64;

/// Byte size of one `gr::Skeleton` bone record.
const BONE_RECORD_SIZE: usize = 80;

impl RageDrawable {
    /// Parses a drawable from the start of a resource image.
    ///
    /// `image` is expected to be the system segment of a `.ydr` (or of the
    /// drawable portion of a `.yft`).
    pub fn parse(image: &RageImage) -> Result<Self, RageError> {
        // The drawable record starts 8 bytes into the resource image: the first
        // eight bytes hold a file-info pointer and a resource counter.
        Self::parse_at(image, 0x08)
    }

    /// Parses a drawable record at an explicit image offset.
    ///
    /// Ped component `.ydd` files are drawable dictionaries, so their
    /// individual drawables live at arbitrary system-segment offsets rather
    /// than at the start of the image.
    pub fn parse_at(image: &RageImage, base: usize) -> Result<Self, RageError> {
        let record_end = base
            .checked_add(drawable_layout::FLAGS + 4)
            .ok_or(RageError::Truncated {
                need: usize::MAX,
                have: image.len(),
            })?;
        if image.len() < record_end {
            return Err(RageError::Truncated {
                need: record_end,
                have: image.len(),
            });
        }
        let bound = RageBound {
            sphere_center: image.vec3_at(base + drawable_layout::SPHERE_CENTER).unwrap_or(Vec3::ZERO),
            sphere_radius: image
                .f32_at(base + drawable_layout::SPHERE_RADIUS)
                .unwrap_or(0.0),
            box_min: image.vec3_at(base + drawable_layout::BOX_MIN).unwrap_or(Vec3::ZERO),
            box_max: image.vec3_at(base + drawable_layout::BOX_MAX).unwrap_or(Vec3::ZERO),
        };
        let mut lod_distances = [0.0f32; 4];
        for (i, slot) in lod_distances.iter_mut().enumerate() {
            *slot = image
                .f32_at(base + drawable_layout::LOD_DISTANCES + i * 4)
                .unwrap_or(0.0);
        }
        let flags = image.u32_at(base + drawable_layout::FLAGS).unwrap_or(0);

        let shader_group = image
            .u64_at(base + drawable_layout::SHADER_GROUP)
            .unwrap_or(0);
        let shaders = match image.resolve_any(shader_group) {
            Some(offset) => parse_shader_group(image, offset),
            None => Vec::new(),
        };

        let lods = match image
            .resolve_any(image.u64_at(base + drawable_layout::LOD_ARRAY).unwrap_or(0))
        {
            Some(offset) => parse_lods(image, offset),
            None => Vec::new(),
        };

        Ok(RageDrawable {
            bound,
            lod_distances,
            flags,
            shaders,
            lods,
        })
    }
}

/// One skinned drawable of a ped component dictionary.
#[derive(Debug, Clone, Default)]
pub struct RagePedDrawable {
    /// Shaders bound by the drawable's shader group.
    pub shaders: Vec<RageShader>,
    /// Textures embedded in the drawable's shader group (diffuse, normal,
    /// specular and masks).
    pub textures: Vec<RageTexture>,
    /// Merged geometry of the preferred LOD, with skin attributes.
    pub geometries: Vec<RageGeometry>,
}

/// A `.ydd` drawable dictionary (`pgDictionary<grmDrawable>`).
///
/// Ped component files hold one or more drawables keyed by name hash. The
/// dictionary header carries two `atArray` records (hashes and entry
/// pointers) at `+0x20` / `+0x30`; each entry points at a `grmDrawable`.
#[derive(Debug, Clone, Default)]
pub struct RageDrawableDictionary {
    pub drawables: Vec<RagePedDrawable>,
}

impl RageDrawableDictionary {
    pub fn parse(image: &RageImage) -> Result<Self, RageError> {
        let mut drawables = Vec::new();
        let entries_pointer = image.u64_at(0x30).unwrap_or(0);
        let entries_count = image.u16_at(0x38).unwrap_or(0) as usize;
        let Some(entries) = image.resolve_any(entries_pointer) else {
            return Ok(Self { drawables });
        };
        // Repeated entry pointers must not parse (and clone) one drawable
        // dozens of times.
        let mut seen = std::collections::HashSet::new();
        for index in 0..entries_count {
            let Some(drawable) = image
                .u64_at(entries + index * 8)
                .and_then(|pointer| image.resolve_any(pointer))
            else {
                continue;
            };
            if !seen.insert(drawable) {
                continue;
            }
            drawables.push(parse_ped_drawable(image, drawable));
        }
        Ok(Self { drawables })
    }
}

/// Reads the model lists of one ped drawable and merges the first usable LOD.
fn parse_ped_drawable(image: &RageImage, drawable: usize) -> RagePedDrawable {
    let shader_group = image
        .u64_at(drawable + 0x10)
        .and_then(|pointer| image.resolve_any(pointer));
    let shaders = shader_group
        .map(|offset| parse_shader_group(image, offset))
        .unwrap_or_default();
    let textures = shader_group
        .and_then(|offset| image.u64_at(offset + 0x08))
        .and_then(|pointer| image.resolve_any(pointer))
        .and_then(|dictionary| RageTextureDictionary::parse_at(image, dictionary).ok())
        .map(|dictionary| dictionary.textures)
        .unwrap_or_default();
    // Model-list headers (ResourcePointerListHeader) hang off the drawable.
    // The exact slot differs between the drawable flavours, so every list slot
    // is tried and the first one that yields geometry wins.
    for field in [0x50usize, 0x58, 0x60, 0x68, 0x48] {
        let Some(header) = image
            .u64_at(drawable + field)
            .and_then(|pointer| image.resolve_any(pointer))
        else {
            continue;
        };
        let array_pointer = image.u64_at(header).unwrap_or(0);
        let model_count = image.u16_at(header + 8).unwrap_or(0) as usize;
        if model_count == 0 {
            continue;
        }
        let Some(array) = image.resolve_any(array_pointer) else {
            continue;
        };

        let mut geometries = Vec::new();
        let mut seen: Vec<usize> = Vec::new();
        for model_index in 0..model_count {
            let Some(model) = image
                .u64_at(array + model_index * 8)
                .and_then(|pointer| image.resolve_any(pointer))
            else {
                continue;
            };
            let geometry_pointer = image.u64_at(model + 0x08).unwrap_or(0);
            let geometry_count = image.u16_at(model + 0x10).unwrap_or(0) as usize;
            let Some(geometry_list) = image.resolve_any(geometry_pointer) else {
                continue;
            };
            for geometry_index in 0..geometry_count {
                let Some(geometry_offset) = image
                    .u64_at(geometry_list + geometry_index * 8)
                    .and_then(|pointer| image.resolve_any(pointer))
                else {
                    continue;
                };
                if seen.contains(&geometry_offset) {
                    continue;
                }
                seen.push(geometry_offset);
                if let Some(geometry) = parse_geometry(image, geometry_offset, 0, geometries.len()) {
                    if !geometry.vertices.is_empty() {
                        geometries.push(geometry);
                    }
                }
            }
        }
        if !geometries.is_empty() {
            return RagePedDrawable { shaders, textures, geometries };
        }
    }
    RagePedDrawable {
        shaders,
        textures,
        geometries: Vec::new(),
    }
}

/// One texture from a `.ytd` dictionary.
#[derive(Debug, Clone)]
pub struct RageTexture {
    pub name: Option<String>,
    pub width: u16,
    pub height: u16,
    pub levels: u8,
    pub stride: u16,
    /// Legacy D3D format code (`DXT1`, `DXT5`, `A8R8G8B8`, ...).
    pub format: u32,
    /// Raw mip chain, level 0 first.
    pub data: Vec<u8>,
}

/// Legacy D3D format codes observed in GTA V texture dictionaries.
pub mod texture_format {
    pub const A8R8G8B8: u32 = 21;
    pub const X8R8G8B8: u32 = 22;
    pub const A1R5G5B5: u32 = 25;
    pub const A8: u32 = 28;
    pub const A8B8G8R8: u32 = 32;
    pub const L8: u32 = 50;
    pub const DXT1: u32 = 0x3154_5844;
    pub const DXT3: u32 = 0x3354_5844;
    pub const DXT5: u32 = 0x3554_5844;
    pub const ATI1: u32 = 0x3149_5441;
    pub const ATI2: u32 = 0x3249_5441;
    pub const BC7: u32 = 0x2037_4342;
}

impl RageTexture {
    /// Decodes mip 0 into tightly packed RGBA8.
    ///
    /// Returns `None` for an unknown format, a zero-sized texture, or one
    /// whose RGBA output would exceed [`MAX_DECODED_TEXTURE_BYTES`].
    pub fn decode_rgba(&self) -> Option<Vec<u8>> {
        let width = self.width as usize;
        let height = self.height as usize;
        if width == 0 || height == 0 {
            return None;
        }
        // Check the format before allocating: an unknown format must not
        // reserve the (possibly maximal) output buffer first.
        if !is_supported_texture_format(self.format) {
            return None;
        }
        let byte_len = width.checked_mul(height)?.checked_mul(4)?;
        if byte_len > MAX_DECODED_TEXTURE_BYTES {
            return None;
        }
        // Padded rows are repacked once so every decoder below sees tight rows.
        let data = repack_first_mip(&self.data, self.format, width, height, self.stride);
        let data = data.as_ref();
        let mut out = vec![0u8; byte_len];
        match self.format {
            texture_format::DXT1 => decode_bc1(data, width, height, &mut out, false),
            texture_format::DXT3 => decode_bc2(data, width, height, &mut out),
            texture_format::DXT5 => decode_bc3(data, width, height, &mut out),
            texture_format::ATI1 => decode_bc4(data, width, height, &mut out),
            texture_format::ATI2 => decode_bc5(data, width, height, &mut out),
            texture_format::BC7 => decode_bc7(data, width, height, &mut out),
            texture_format::A1R5G5B5 => {
                for (source, target) in data
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .zip(out.as_chunks_mut::<4>().0.iter_mut())
                {
                    let color = u16::from_le_bytes([source[0], source[1]]);
                    target[0] = expand5(u32::from((color >> 10) & 0x1F));
                    target[1] = expand5(u32::from((color >> 5) & 0x1F));
                    target[2] = expand5(u32::from(color & 0x1F));
                    target[3] = if color & 0x8000 != 0 { 255 } else { 0 };
                }
            }
            texture_format::A8R8G8B8 | texture_format::X8R8G8B8 => {
                // Stored as BGRA bytes.
                for (source, target) in data
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .zip(out.as_chunks_mut::<4>().0.iter_mut())
                {
                    target[0] = source[2];
                    target[1] = source[1];
                    target[2] = source[0];
                    target[3] = if self.format == texture_format::A8R8G8B8 {
                        source[3]
                    } else {
                        255
                    };
                }
            }
            texture_format::A8B8G8R8 => {
                let length = out.len().min(data.len());
                out[..length].copy_from_slice(&data[..length]);
            }
            texture_format::L8 => {
                for (source, target) in data.iter().zip(out.as_chunks_mut::<4>().0.iter_mut()) {
                    target[0] = *source;
                    target[1] = *source;
                    target[2] = *source;
                    target[3] = 255;
                }
            }
            texture_format::A8 => {
                for (source, target) in data.iter().zip(out.as_chunks_mut::<4>().0.iter_mut()) {
                    target[0] = 255;
                    target[1] = 255;
                    target[2] = 255;
                    target[3] = *source;
                }
            }
            _ => return None,
        }
        Some(out)
    }
}

/// True when [`RageTexture::decode_rgba`] has a decoder for `format`.
fn is_supported_texture_format(format: u32) -> bool {
    matches!(
        format,
        texture_format::DXT1
            | texture_format::DXT3
            | texture_format::DXT5
            | texture_format::ATI1
            | texture_format::ATI2
            | texture_format::BC7
            | texture_format::A1R5G5B5
            | texture_format::A8R8G8B8
            | texture_format::X8R8G8B8
            | texture_format::A8B8G8R8
            | texture_format::L8
            | texture_format::A8
    )
}

/// Row layout of the first mip: number of rows, tightly packed row bytes and
/// whether a row is a block row (four texel rows) of a block-compressed format.
fn first_mip_row_layout(
    format: u32,
    width: usize,
    height: usize,
) -> Option<(usize, usize, bool)> {
    let block_width = width.div_ceil(4);
    let block_rows = height.div_ceil(4);
    let blocks = |block_size: usize| Some((block_rows, block_width * block_size, true));
    match format {
        texture_format::DXT1 | texture_format::ATI1 => blocks(8),
        texture_format::DXT3
        | texture_format::DXT5
        | texture_format::ATI2
        | texture_format::BC7 => blocks(16),
        texture_format::A8R8G8B8 | texture_format::X8R8G8B8 | texture_format::A8B8G8R8 => {
            Some((height, width * 4, false))
        }
        texture_format::A1R5G5B5 => Some((height, width * 2, false)),
        texture_format::L8 | texture_format::A8 => Some((height, width, false)),
        _ => None,
    }
}

/// Repacks the first mip into tightly packed rows when the record's stride
/// pads them.
///
/// `stride` is the byte pitch of one texel row, which is what the mip-chain
/// sizing in the dictionary parser assumes; for block-compressed formats one
/// block row spans four texel rows. A stride of zero, or one smaller than the
/// tight pitch, is ignored (the data is read tightly packed).
fn repack_first_mip<'a>(
    data: &'a [u8],
    format: u32,
    width: usize,
    height: usize,
    stride: u16,
) -> std::borrow::Cow<'a, [u8]> {
    use std::borrow::Cow;
    let Some((rows, tight_row, block_rows)) = first_mip_row_layout(format, width, height) else {
        return Cow::Borrowed(data);
    };
    let source_pitch = if block_rows {
        (stride as usize).saturating_mul(4)
    } else {
        stride as usize
    };
    if source_pitch <= tight_row {
        return Cow::Borrowed(data);
    }
    let Some(total) = rows.checked_mul(tight_row) else {
        return Cow::Borrowed(data);
    };
    let mut packed = vec![0u8; total];
    for row in 0..rows {
        let Some(start) = row.checked_mul(source_pitch) else {
            break;
        };
        let Some(source) = data.get(start..) else {
            break;
        };
        let length = tight_row.min(source.len());
        let target = row * tight_row;
        packed[target..target + length].copy_from_slice(&source[..length]);
    }
    Cow::Owned(packed)
}

/// Largest RGBA8 output accepted by [`RageTexture::decode_rgba`].
///
/// Width and height come from an untrusted resource record, so a corrupt
/// header could otherwise request a multi-gigabyte allocation (65535x65535
/// would need ~16 GiB). Real GTA V textures top out at 4096x4096 (64 MiB);
/// 256 MiB leaves headroom for 8192x8192 while keeping decode memory bounded.
pub const MAX_DECODED_TEXTURE_BYTES: usize = 256 * 1024 * 1024;

/// Longest texture name accepted from a dictionary record. GTA texture names
/// are short; the bound only stops a crafted image from forcing a huge clone.
const MAX_TEXTURE_NAME: usize = 256;

/// A `.ytd` texture dictionary (`pgDictionary<grcTexture>`).
#[derive(Debug, Clone, Default)]
pub struct RageTextureDictionary {
    pub textures: Vec<RageTexture>,
}

impl RageTextureDictionary {
    /// Parses a texture dictionary at the start of a resource image.
    pub fn parse(image: &RageImage) -> Result<Self, RageError> {
        Self::parse_at(image, 0)
    }

    /// Parses a texture dictionary at an explicit image offset (ped `.ydd`
    /// files embed one inside their shader group).
    ///
    /// Entries resolving to the same texture record are parsed once, and the
    /// total mip bytes copied stay proportional to the resource image, so
    /// repeated pointers cannot amplify memory use.
    pub fn parse_at(image: &RageImage, offset: usize) -> Result<Self, RageError> {
        let mut textures = Vec::new();
        // Reject header offsets whose field arithmetic would overflow.
        let Some(header_end) = offset.checked_add(0x3A) else {
            return Ok(Self { textures });
        };
        if header_end > image.len() {
            return Ok(Self { textures });
        }
        let list_pointer = image.u64_at(offset + 0x30).unwrap_or(0);
        let count = image.u16_at(offset + 0x38).unwrap_or(0) as usize;
        let Some(list) = image.resolve_any(list_pointer) else {
            return Ok(Self { textures });
        };
        // Deduplicate repeated record pointers and budget the copied mip
        // bytes: every entry clones from the same image, so without this a
        // small resource with 65 535 entries pointing at one record clones
        // its data tens of thousands of times.
        let mut seen = std::collections::HashSet::new();
        let mut copied = 0usize;
        let budget = image.len().saturating_mul(2);
        for index in 0..count {
            let Some(texture) = image
                .u64_at(list + index * 8)
                .and_then(|pointer| image.resolve_any(pointer))
            else {
                continue;
            };
            if !seen.insert(texture) {
                continue;
            }
            let name = image
                .u64_at(texture + 0x28)
                .and_then(|pointer| image.cstr_at_bounded(pointer, MAX_TEXTURE_NAME))
                .map(str::to_string);
            let width = image.u16_at(texture + 0x50).unwrap_or(0);
            let height = image.u16_at(texture + 0x52).unwrap_or(0);
            let stride = image.u16_at(texture + 0x56).unwrap_or(0);
            let format = image.u32_at(texture + 0x58).unwrap_or(0);
            let levels = image.u8_at(texture + 0x5D).unwrap_or(1).max(1);
            let Some(data_offset) = image
                .u64_at(texture + 0x70)
                .and_then(|pointer| image.resolve_any(pointer))
            else {
                continue;
            };
            // Mip chain size: stride*height for level 0, quartered per level.
            // Clamp to the bytes actually present so a truncated resource keeps
            // its partial last block instead of losing every mip.
            let mut length = (stride as usize).saturating_mul(height as usize);
            let mut total = 0usize;
            for _ in 0..levels {
                total = total.saturating_add(length);
                length /= 4;
            }
            let available = image.image.len().saturating_sub(data_offset);
            let length = total.min(available);
            if copied.saturating_add(length) > budget {
                continue;
            }
            copied += length;
            let data = image.image[data_offset..data_offset + length].to_vec();
            textures.push(RageTexture {
                name,
                width,
                height,
                levels,
                stride,
                format,
                data,
            });
        }
        Ok(Self { textures })
    }
}

/// Widens a 5-bit channel to eight bits by bit replication.
///
/// This is not the same as rounding `v * 255 / 31`, and the difference is
/// observable in known-vector tests, so the spec formula is used.
fn expand5(value: u32) -> u8 {
    ((value << 3) | (value >> 2)) as u8
}

/// Expands a 16-bit RGB565 colour to RGBA8.
///
/// The 5- and 6-bit components are widened by bit replication, as the D3D
/// BC1 specification defines: `(v << n) | (v >> (bits - n))`.
fn rgba565(color: u16) -> [u8; 4] {
    let r = ((color >> 11) & 0x1F) as u32;
    let g = ((color >> 5) & 0x3F) as u32;
    let b = (color & 0x1F) as u32;
    [expand5(r), ((g << 2) | (g >> 4)) as u8, expand5(b), 255]
}

fn decode_bc1(data: &[u8], width: usize, height: usize, out: &mut [u8], force_four: bool) {
    let block_width = width.div_ceil(4);
    let block_height = height.div_ceil(4);
    for by in 0..block_height {
        for bx in 0..block_width {
            let offset = (by * block_width + bx) * 8;
            let Some(block) = data.get(offset..offset + 8) else {
                return;
            };
            let c0 = u16::from_le_bytes([block[0], block[1]]);
            let c1 = u16::from_le_bytes([block[2], block[3]]);
            let bits = u32::from_le_bytes([block[4], block[5], block[6], block[7]]);
            let mut palette = [[0u8; 4]; 4];
            palette[0] = rgba565(c0);
            palette[1] = rgba565(c1);
            if c0 > c1 || force_four {
                palette[2] = [
                    ((palette[0][0] as u16 * 2 + palette[1][0] as u16) / 3) as u8,
                    ((palette[0][1] as u16 * 2 + palette[1][1] as u16) / 3) as u8,
                    ((palette[0][2] as u16 * 2 + palette[1][2] as u16) / 3) as u8,
                    255,
                ];
                palette[3] = [
                    ((palette[1][0] as u16 * 2 + palette[0][0] as u16) / 3) as u8,
                    ((palette[1][1] as u16 * 2 + palette[0][1] as u16) / 3) as u8,
                    ((palette[1][2] as u16 * 2 + palette[0][2] as u16) / 3) as u8,
                    255,
                ];
            } else {
                palette[2] = [
                    ((palette[0][0] as u16 + palette[1][0] as u16) / 2) as u8,
                    ((palette[0][1] as u16 + palette[1][1] as u16) / 2) as u8,
                    ((palette[0][2] as u16 + palette[1][2] as u16) / 2) as u8,
                    255,
                ];
                palette[3] = [0, 0, 0, 0];
            }
            for py in 0..4 {
                for px in 0..4 {
                    let x = bx * 4 + px;
                    let y = by * 4 + py;
                    if x >= width || y >= height {
                        continue;
                    }
                    let selector = ((bits >> (2 * (py * 4 + px))) & 0x3) as usize;
                    let target = (y * width + x) * 4;
                    out[target..target + 4].copy_from_slice(&palette[selector]);
                }
            }
        }
    }
}

fn decode_bc2(data: &[u8], width: usize, height: usize, out: &mut [u8]) {
    let block_width = width.div_ceil(4);
    let block_height = height.div_ceil(4);
    for by in 0..block_height {
        for bx in 0..block_width {
            let offset = (by * block_width + bx) * 16;
            let Some(block) = data.get(offset..offset + 16) else {
                return;
            };
            let alpha = u64::from_le_bytes([
                block[0], block[1], block[2], block[3], block[4], block[5], block[6], block[7],
            ]);
            let mut color = [0u8; 4 * 4 * 4];
            decode_bc1(&block[8..16], 4, 4, &mut color, true);
            for py in 0..4 {
                for px in 0..4 {
                    let x = bx * 4 + px;
                    let y = by * 4 + py;
                    if x >= width || y >= height {
                        continue;
                    }
                    let nibble = ((alpha >> (4 * (py * 4 + px))) & 0xF) as u8;
                    let target = (y * width + x) * 4;
                    let source = (py * 4 + px) * 4;
                    out[target..target + 3].copy_from_slice(&color[source..source + 3]);
                    out[target + 3] = nibble * 17;
                }
            }
        }
    }
}

/// Builds the eight-entry palette shared by BC3 alpha and BC4 blocks.
///
/// With `a0 > a1` the six interior entries interpolate in sevenths; otherwise
/// four entries interpolate in fifths and the last two are 0 and 255.
fn bc_alpha_palette(a0: u8, a1: u8) -> [u8; 8] {
    let a0 = a0 as u16;
    let a1 = a1 as u16;
    let mut alpha = [0u8; 8];
    alpha[0] = a0 as u8;
    alpha[1] = a1 as u8;
    if a0 > a1 {
        for i in 0..6 {
            alpha[i + 2] = (((6 - i) as u16 * a0 + (i + 1) as u16 * a1) / 7) as u8;
        }
    } else {
        for i in 0..4 {
            alpha[i + 2] = (((4 - i) as u16 * a0 + (i + 1) as u16 * a1) / 5) as u8;
        }
        alpha[6] = 0;
        alpha[7] = 255;
    }
    alpha
}

fn decode_bc3(data: &[u8], width: usize, height: usize, out: &mut [u8]) {
    let block_width = width.div_ceil(4);
    let block_height = height.div_ceil(4);
    for by in 0..block_height {
        for bx in 0..block_width {
            let offset = (by * block_width + bx) * 16;
            let Some(block) = data.get(offset..offset + 16) else {
                return;
            };
            let alpha = bc_alpha_palette(block[0], block[1]);
            let bits = u64::from_le_bytes([
                block[2], block[3], block[4], block[5], block[6], block[7], 0, 0,
            ]);
            let mut color = [0u8; 4 * 4 * 4];
            decode_bc1(&block[8..16], 4, 4, &mut color, true);
            for py in 0..4 {
                for px in 0..4 {
                    let x = bx * 4 + px;
                    let y = by * 4 + py;
                    if x >= width || y >= height {
                        continue;
                    }
                    let selector = ((bits >> (3 * (py * 4 + px))) & 0x7) as usize;
                    let target = (y * width + x) * 4;
                    let source = (py * 4 + px) * 4;
                    out[target..target + 3].copy_from_slice(&color[source..source + 3]);
                    out[target + 3] = alpha[selector];
                }
            }
        }
    }
}

/// Decodes one BC4 (ATI1) block into 16 single-channel values in raster order.
fn decode_bc4_block(block: &[u8]) -> [u8; 16] {
    let palette = bc_alpha_palette(block[0], block[1]);
    let bits = u64::from_le_bytes([
        block[2], block[3], block[4], block[5], block[6], block[7], 0, 0,
    ]);
    let mut values = [0u8; 16];
    for (pixel, value) in values.iter_mut().enumerate() {
        *value = palette[((bits >> (3 * pixel)) & 0x7) as usize];
    }
    values
}

/// Decodes BC4 (ATI1) blocks into RGBA8.
///
/// The single stored channel is written to red; green and blue are zero and
/// alpha is opaque. A truncated final block leaves the remaining texels zeroed.
fn decode_bc4(data: &[u8], width: usize, height: usize, out: &mut [u8]) {
    let block_width = width.div_ceil(4);
    let block_height = height.div_ceil(4);
    for by in 0..block_height {
        for bx in 0..block_width {
            let offset = (by * block_width + bx) * 8;
            let Some(block) = data.get(offset..offset + 8) else {
                return;
            };
            let values = decode_bc4_block(block);
            for py in 0..4 {
                for px in 0..4 {
                    let x = bx * 4 + px;
                    let y = by * 4 + py;
                    if x >= width || y >= height {
                        continue;
                    }
                    let target = (y * width + x) * 4;
                    out[target] = values[py * 4 + px];
                    out[target + 1] = 0;
                    out[target + 2] = 0;
                    out[target + 3] = 255;
                }
            }
        }
    }
}

/// Decodes BC5 (ATI2) blocks into RGBA8.
///
/// Each block is two BC4 blocks: the first is the red (X) channel and the
/// second is the green (Y) channel. Blue is zero and alpha is opaque; the
/// consuming shader reconstructs Z for tangent-space normal maps. A truncated
/// final block leaves the remaining texels zeroed.
fn decode_bc5(data: &[u8], width: usize, height: usize, out: &mut [u8]) {
    let block_width = width.div_ceil(4);
    let block_height = height.div_ceil(4);
    for by in 0..block_height {
        for bx in 0..block_width {
            let offset = (by * block_width + bx) * 16;
            let Some(block) = data.get(offset..offset + 16) else {
                return;
            };
            let red = decode_bc4_block(&block[..8]);
            let green = decode_bc4_block(&block[8..]);
            for py in 0..4 {
                for px in 0..4 {
                    let x = bx * 4 + px;
                    let y = by * 4 + py;
                    if x >= width || y >= height {
                        continue;
                    }
                    let pixel = py * 4 + px;
                    let target = (y * width + x) * 4;
                    out[target] = red[pixel];
                    out[target + 1] = green[pixel];
                    out[target + 2] = 0;
                    out[target + 3] = 255;
                }
            }
        }
    }
}

/// BC7 partition patterns for two subsets.
///
/// Each row assigns a subset (0 or 1) to each of the 16 texels in raster
/// order. A value with bit 7 set marks the fix-up (anchor) texel of that
/// subset: its most significant index bit is implicit zero and is therefore
/// not stored in the block.
const BC7_PARTITION_2: [[u8; 16]; 64] = [
    [0x80, 0, 1, 1, 0, 0, 1, 1, 0, 0, 1, 1, 0, 0, 1, 0x81],
    [0x80, 0, 0, 1, 0, 0, 0, 1, 0, 0, 0, 1, 0, 0, 0, 0x81],
    [0x80, 1, 1, 1, 0, 1, 1, 1, 0, 1, 1, 1, 0, 1, 1, 0x81],
    [0x80, 0, 0, 1, 0, 0, 1, 1, 0, 0, 1, 1, 0, 1, 1, 0x81],
    [0x80, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0, 1, 0, 0, 1, 0x81],
    [0x80, 0, 1, 1, 0, 1, 1, 1, 0, 1, 1, 1, 1, 1, 1, 0x81],
    [0x80, 0, 0, 1, 0, 0, 1, 1, 0, 1, 1, 1, 1, 1, 1, 0x81],
    [0x80, 0, 0, 0, 0, 0, 0, 1, 0, 0, 1, 1, 0, 1, 1, 0x81],
    [0x80, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 0, 0, 1, 0x81],
    [0x80, 0, 1, 1, 0, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 0x81],
    [0x80, 0, 0, 0, 0, 0, 0, 1, 0, 1, 1, 1, 1, 1, 1, 0x81],
    [0x80, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 0, 1, 1, 0x81],
    [0x80, 0, 0, 1, 0, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 0x81],
    [0x80, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 1, 1, 1, 0x81],
    [0x80, 0, 0, 0, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 0x81],
    [0x80, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 0x81],
    [0x80, 0, 0, 0, 1, 0, 0, 0, 1, 1, 1, 0, 1, 1, 1, 0x81],
    [0x80, 1, 0x81, 1, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0],
    [0x80, 0, 0, 0, 0, 0, 0, 0, 0x81, 0, 0, 0, 1, 1, 1, 0],
    [0x80, 1, 0x81, 1, 0, 0, 1, 1, 0, 0, 0, 1, 0, 0, 0, 0],
    [0x80, 0, 0x81, 1, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0],
    [0x80, 0, 0, 0, 1, 0, 0, 0, 0x81, 1, 0, 0, 1, 1, 1, 0],
    [0x80, 0, 0, 0, 0, 0, 0, 0, 0x81, 0, 0, 0, 1, 1, 0, 0],
    [0x80, 1, 1, 1, 0, 0, 1, 1, 0, 0, 1, 1, 0, 0, 0, 0x81],
    [0x80, 0, 0x81, 1, 0, 0, 0, 1, 0, 0, 0, 1, 0, 0, 0, 0],
    [0x80, 0, 0, 0, 1, 0, 0, 0, 0x81, 0, 0, 0, 1, 1, 0, 0],
    [0x80, 1, 0x81, 0, 0, 1, 1, 0, 0, 1, 1, 0, 0, 1, 1, 0],
    [0x80, 0, 0x81, 1, 0, 1, 1, 0, 0, 1, 1, 0, 1, 1, 0, 0],
    [0x80, 0, 0, 1, 0, 1, 1, 1, 0x81, 1, 1, 0, 1, 0, 0, 0],
    [0x80, 0, 0, 0, 1, 1, 1, 1, 0x81, 1, 1, 1, 0, 0, 0, 0],
    [0x80, 1, 0x81, 1, 0, 0, 0, 1, 1, 0, 0, 0, 1, 1, 1, 0],
    [0x80, 0, 0x81, 1, 1, 0, 0, 1, 1, 0, 0, 1, 1, 1, 0, 0],
    [0x80, 1, 0, 1, 0, 1, 0, 1, 0, 1, 0, 1, 0, 1, 0, 0x81],
    [0x80, 0, 0, 0, 1, 1, 1, 1, 0, 0, 0, 0, 1, 1, 1, 0x81],
    [0x80, 1, 0, 1, 1, 0, 0x81, 0, 0, 1, 0, 1, 1, 0, 1, 0],
    [0x80, 0, 1, 1, 0, 0, 1, 1, 0x81, 1, 0, 0, 1, 1, 0, 0],
    [0x80, 0, 0x81, 1, 1, 1, 0, 0, 0, 0, 1, 1, 1, 1, 0, 0],
    [0x80, 1, 0, 1, 0, 1, 0, 1, 0x81, 0, 1, 0, 1, 0, 1, 0],
    [0x80, 1, 1, 0, 1, 0, 0, 1, 0, 1, 1, 0, 1, 0, 0, 0x81],
    [0x80, 1, 0, 1, 1, 0, 1, 0, 1, 0, 1, 0, 0, 1, 0, 0x81],
    [0x80, 1, 0x81, 1, 0, 0, 1, 1, 1, 1, 0, 0, 1, 1, 1, 0],
    [0x80, 0, 0, 1, 0, 0, 1, 1, 0x81, 1, 0, 0, 1, 0, 0, 0],
    [0x80, 0, 0x81, 1, 0, 0, 1, 0, 0, 1, 0, 0, 1, 1, 0, 0],
    [0x80, 0, 0x81, 1, 1, 0, 1, 1, 1, 1, 0, 1, 1, 1, 0, 0],
    [0x80, 1, 0x81, 0, 1, 0, 0, 1, 1, 0, 0, 1, 0, 1, 1, 0],
    [0x80, 0, 1, 1, 1, 1, 0, 0, 1, 1, 0, 0, 0, 0, 1, 0x81],
    [0x80, 1, 1, 0, 0, 1, 1, 0, 1, 0, 0, 1, 1, 0, 0, 0x81],
    [0x80, 0, 0, 0, 0, 1, 0x81, 0, 0, 1, 1, 0, 0, 0, 0, 0],
    [0x80, 1, 0, 0, 1, 1, 0x81, 0, 0, 1, 0, 0, 0, 0, 0, 0],
    [0x80, 0, 0x81, 0, 0, 1, 1, 1, 0, 0, 1, 0, 0, 0, 0, 0],
    [0x80, 0, 0, 0, 0, 0, 0x81, 0, 0, 1, 1, 1, 0, 0, 1, 0],
    [0x80, 0, 0, 0, 0, 1, 0, 0, 0x81, 1, 1, 0, 0, 1, 0, 0],
    [0x80, 1, 1, 0, 1, 1, 0, 0, 1, 0, 0, 1, 0, 0, 1, 0x81],
    [0x80, 0, 1, 1, 0, 1, 1, 0, 1, 1, 0, 0, 1, 0, 0, 0x81],
    [0x80, 1, 0x81, 0, 0, 0, 1, 1, 1, 0, 0, 1, 1, 1, 0, 0],
    [0x80, 0, 0x81, 1, 1, 0, 0, 1, 1, 1, 0, 0, 0, 1, 1, 0],
    [0x80, 1, 1, 0, 1, 1, 0, 0, 1, 1, 0, 0, 1, 0, 0, 0x81],
    [0x80, 1, 1, 0, 0, 0, 1, 1, 0, 0, 1, 1, 1, 0, 0, 0x81],
    [0x80, 1, 1, 1, 1, 1, 1, 0, 1, 0, 0, 0, 0, 0, 0, 0x81],
    [0x80, 0, 0, 1, 1, 0, 0, 0, 1, 1, 1, 0, 0, 1, 1, 0x81],
    [0x80, 0, 0, 0, 1, 1, 1, 1, 0, 0, 1, 1, 0, 0, 1, 0x81],
    [0x80, 0, 0x81, 1, 0, 0, 1, 1, 1, 1, 1, 1, 0, 0, 0, 0],
    [0x80, 0, 0x81, 0, 0, 0, 1, 0, 1, 1, 1, 0, 1, 1, 1, 0],
    [0x80, 1, 0, 0, 0, 1, 0, 0, 0, 1, 1, 1, 0, 1, 1, 0x81],
];

/// BC7 partition patterns for three subsets (same encoding as
/// [`BC7_PARTITION_2`]).
const BC7_PARTITION_3: [[u8; 16]; 64] = [
    [0x80, 0, 1, 0x81, 0, 0, 1, 1, 0, 2, 2, 1, 2, 2, 2, 0x82],
    [0x80, 0, 0, 0x81, 0, 0, 1, 1, 0x82, 2, 1, 1, 2, 2, 2, 1],
    [0x80, 0, 0, 0, 2, 0, 0, 1, 0x82, 2, 1, 1, 2, 2, 1, 0x81],
    [0x80, 2, 2, 0x82, 0, 0, 2, 2, 0, 0, 1, 1, 0, 1, 1, 0x81],
    [0x80, 0, 0, 0, 0, 0, 0, 0, 0x81, 1, 2, 2, 1, 1, 2, 0x82],
    [0x80, 0, 1, 0x81, 0, 0, 1, 1, 0, 0, 2, 2, 0, 0, 2, 0x82],
    [0x80, 0, 2, 0x82, 0, 0, 2, 2, 1, 1, 1, 1, 1, 1, 1, 0x81],
    [0x80, 0, 1, 1, 0, 0, 1, 1, 0x82, 2, 1, 1, 2, 2, 1, 0x81],
    [0x80, 0, 0, 0, 0, 0, 0, 0, 0x81, 1, 1, 1, 2, 2, 2, 0x82],
    [0x80, 0, 0, 0, 1, 1, 1, 1, 0x81, 1, 1, 1, 2, 2, 2, 0x82],
    [0x80, 0, 0, 0, 1, 1, 0x81, 1, 2, 2, 2, 2, 2, 2, 2, 0x82],
    [0x80, 0, 1, 2, 0, 0, 0x81, 2, 0, 0, 1, 2, 0, 0, 1, 0x82],
    [0x80, 1, 1, 2, 0, 1, 0x81, 2, 0, 1, 1, 2, 0, 1, 1, 0x82],
    [0x80, 1, 2, 2, 0, 0x81, 2, 2, 0, 1, 2, 2, 0, 1, 2, 0x82],
    [0x80, 0, 1, 0x81, 0, 1, 1, 2, 1, 1, 2, 2, 1, 2, 2, 0x82],
    [0x80, 0, 1, 0x81, 2, 0, 0, 1, 0x82, 2, 0, 0, 2, 2, 2, 0],
    [0x80, 0, 0, 0x81, 0, 0, 1, 1, 0, 1, 1, 2, 1, 1, 2, 0x82],
    [0x80, 1, 1, 0x81, 0, 0, 1, 1, 0x82, 0, 0, 1, 2, 2, 0, 0],
    [0x80, 0, 0, 0, 1, 1, 2, 2, 0x81, 1, 2, 2, 1, 1, 2, 0x82],
    [0x80, 0, 2, 0x82, 0, 0, 2, 2, 0, 0, 2, 2, 1, 1, 1, 0x81],
    [0x80, 1, 1, 0x81, 0, 1, 1, 1, 0, 2, 2, 2, 0, 2, 2, 0x82],
    [0x80, 0, 0, 0x81, 0, 0, 0, 1, 0x82, 2, 2, 1, 2, 2, 2, 1],
    [0x80, 0, 0, 0, 0, 0, 0x81, 1, 0, 1, 2, 2, 0, 1, 2, 0x82],
    [0x80, 0, 0, 0, 1, 1, 0, 0, 0x82, 2, 0x81, 0, 2, 2, 1, 0],
    [0x80, 1, 2, 0x82, 0, 0x81, 2, 2, 0, 0, 1, 1, 0, 0, 0, 0],
    [0x80, 0, 1, 2, 0, 0, 1, 2, 0x81, 1, 2, 2, 2, 2, 2, 0x82],
    [0x80, 1, 1, 0, 1, 2, 0x82, 1, 0x81, 2, 2, 1, 0, 1, 1, 0],
    [0x80, 0, 0, 0, 0, 1, 0x81, 0, 1, 2, 0x82, 1, 1, 2, 2, 1],
    [0x80, 0, 2, 2, 1, 1, 0, 2, 0x81, 1, 0, 2, 0, 0, 2, 0x82],
    [0x80, 1, 1, 0, 0, 0x81, 1, 0, 2, 0, 0, 2, 2, 2, 2, 0x82],
    [0x80, 0, 1, 1, 0, 1, 2, 2, 0, 1, 0x82, 2, 0, 0, 1, 0x81],
    [0x80, 0, 0, 0, 2, 0, 0, 0, 0x82, 2, 1, 1, 2, 2, 2, 0x81],
    [0x80, 0, 0, 0, 0, 0, 0, 2, 0x81, 1, 2, 2, 1, 2, 2, 0x82],
    [0x80, 2, 2, 0x82, 0, 0, 2, 2, 0, 0, 1, 2, 0, 0, 1, 0x81],
    [0x80, 0, 1, 0x81, 0, 0, 1, 2, 0, 0, 2, 2, 0, 2, 2, 0x82],
    [0x80, 1, 2, 0, 0, 0x81, 2, 0, 0, 1, 0x82, 0, 0, 1, 2, 0],
    [0x80, 0, 0, 0, 1, 1, 0x81, 1, 2, 2, 0x82, 2, 0, 0, 0, 0],
    [0x80, 1, 2, 0, 1, 2, 0, 1, 0x82, 0, 0x81, 2, 0, 1, 2, 0],
    [0x80, 1, 2, 0, 2, 0, 1, 2, 0x81, 0x82, 0, 1, 0, 1, 2, 0],
    [0x80, 0, 1, 1, 2, 2, 0, 0, 1, 1, 0x82, 2, 0, 0, 1, 0x81],
    [0x80, 0, 1, 1, 1, 1, 0x82, 2, 2, 2, 0, 0, 0, 0, 1, 0x81],
    [0x80, 1, 0, 0x81, 0, 1, 0, 1, 2, 2, 2, 2, 2, 2, 2, 0x82],
    [0x80, 0, 0, 0, 0, 0, 0, 0, 0x82, 1, 2, 1, 2, 1, 2, 0x81],
    [0x80, 0, 2, 2, 1, 0x81, 2, 2, 0, 0, 2, 2, 1, 1, 2, 0x82],
    [0x80, 0, 2, 0x82, 0, 0, 1, 1, 0, 0, 2, 2, 0, 0, 1, 0x81],
    [0x80, 2, 2, 0, 1, 2, 0x82, 1, 0, 2, 2, 0, 1, 2, 2, 0x81],
    [0x80, 1, 0, 1, 2, 2, 0x82, 2, 2, 2, 2, 2, 0, 1, 0, 0x81],
    [0x80, 0, 0, 0, 2, 1, 2, 1, 0x82, 1, 2, 1, 2, 1, 2, 0x81],
    [0x80, 1, 0, 0x81, 0, 1, 0, 1, 0, 1, 0, 1, 2, 2, 2, 0x82],
    [0x80, 2, 2, 0x82, 0, 1, 1, 1, 0, 2, 2, 2, 0, 1, 1, 0x81],
    [0x80, 0, 0, 2, 1, 0x81, 1, 2, 0, 0, 0, 2, 1, 1, 1, 0x82],
    [0x80, 0, 0, 0, 2, 0x81, 1, 2, 2, 1, 1, 2, 2, 1, 1, 0x82],
    [0x80, 2, 2, 2, 0, 0x81, 1, 1, 0, 1, 1, 1, 0, 2, 2, 0x82],
    [0x80, 0, 0, 2, 1, 1, 1, 2, 0x81, 1, 1, 2, 0, 0, 0, 0x82],
    [0x80, 1, 1, 0, 0, 0x81, 1, 0, 0, 1, 1, 0, 2, 2, 2, 0x82],
    [0x80, 0, 0, 0, 0, 0, 0, 0, 2, 1, 0x81, 2, 2, 1, 1, 0x82],
    [0x80, 1, 1, 0, 0, 0x81, 1, 0, 2, 2, 2, 2, 2, 2, 2, 0x82],
    [0x80, 0, 2, 2, 0, 0, 1, 1, 0, 0, 0x81, 1, 0, 0, 2, 0x82],
    [0x80, 0, 2, 2, 1, 1, 2, 2, 0x81, 1, 2, 2, 0, 0, 2, 0x82],
    [0x80, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 2, 0x81, 1, 0x82],
    [0x80, 0, 0, 0x82, 0, 0, 0, 1, 0, 0, 0, 2, 0, 0, 0, 0x81],
    [0x80, 2, 2, 2, 1, 2, 2, 2, 0, 2, 2, 2, 0x81, 2, 2, 0x82],
    [0x80, 1, 0, 0x81, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 0x82],
    [0x80, 1, 1, 0x81, 2, 0, 1, 1, 0x82, 2, 0, 1, 2, 2, 2, 0],
];

/// Colour endpoint precision per BC7 mode, before the optional P-bit.
const BC7_COLOR_BITS: [u32; 8] = [4, 6, 5, 7, 5, 7, 7, 5];

/// Alpha endpoint precision per BC7 mode, before the optional P-bit. Modes
/// 0-3 store no alpha and decode to opaque.
const BC7_ALPHA_BITS: [u32; 8] = [0, 0, 0, 0, 6, 8, 7, 5];

/// Modes carrying P-bits (0, 1, 3, 6 and 7).
const BC7_PBIT_MODES: u8 = 0b1100_1011;

/// BC7 interpolation weights for 2-bit indices.
const BC7_WEIGHTS_2: [u32; 4] = [0, 21, 43, 64];
/// BC7 interpolation weights for 3-bit indices.
const BC7_WEIGHTS_3: [u32; 8] = [0, 9, 18, 27, 37, 46, 55, 64];
/// BC7 interpolation weights for 4-bit indices.
const BC7_WEIGHTS_4: [u32; 16] = [0, 4, 9, 13, 17, 21, 26, 30, 34, 38, 43, 47, 51, 55, 60, 64];

/// LSB-first bit reader over one 128-bit BC7 block.
struct Bc7Bits {
    bits: u128,
    position: u32,
}

impl Bc7Bits {
    fn read(&mut self, count: u32) -> u32 {
        let available = 128u32.saturating_sub(self.position);
        let take = count.min(available);
        if take == 0 {
            self.position = self.position.saturating_add(count);
            return 0;
        }
        let mask = if take >= 128 {
            u128::MAX
        } else {
            (1u128 << take) - 1
        };
        let value = ((self.bits >> self.position) & mask) as u32;
        self.position += count;
        value
    }
}

/// Expands a `precision`-bit endpoint component to eight bits by replicating
/// its most significant bits into the low bits.
fn bc7_expand(value: u8, precision: u32) -> u8 {
    if precision >= 8 {
        value
    } else {
        let shifted = value << (8 - precision);
        shifted | (shifted >> precision)
    }
}

/// Interpolates between two endpoint components with a BC7 weight.
fn bc7_interpolate(start: u8, end: u8, weight: u32) -> u8 {
    let value = start as u32 * (64 - weight) + end as u32 * weight + 32;
    (value >> 6) as u8
}

/// Weight table for an index width.
fn bc7_weights(index_bits: u32) -> &'static [u32] {
    match index_bits {
        2 => &BC7_WEIGHTS_2,
        3 => &BC7_WEIGHTS_3,
        _ => &BC7_WEIGHTS_4,
    }
}

/// Resolves the subset and fix-up (anchor) flag of one texel.
fn bc7_subset(subsets: usize, partition: usize, pixel: usize) -> (usize, bool) {
    if subsets == 1 {
        return (0, pixel == 0);
    }
    let pattern = if subsets == 2 {
        BC7_PARTITION_2[partition & 63][pixel]
    } else {
        BC7_PARTITION_3[partition & 63][pixel]
    };
    ((pattern & 0x03) as usize, pattern & 0x80 != 0)
}

/// Decodes one 16-byte BC7 block into 16 RGBA8 texels in raster order.
///
/// All eight BC7 modes are handled. A block with the reserved mode (the first
/// byte is zero) decodes to transparent black, matching the hardware
/// specification.
fn decode_bc7_block(block: &[u8]) -> [[u8; 4]; 16] {
    let mut raw = [0u8; 16];
    let length = block.len().min(16);
    raw[..length].copy_from_slice(&block[..length]);
    let mut bits = Bc7Bits {
        bits: u128::from_le_bytes(raw),
        position: 0,
    };

    // The mode is the number of leading zero bits before the first one.
    let mut mode = 0usize;
    while mode < 8 && bits.read(1) == 0 {
        mode += 1;
    }
    if mode == 8 {
        return [[0, 0, 0, 0]; 16];
    }

    let subsets = match mode {
        0 | 2 => 3,
        1 | 3 | 7 => 2,
        _ => 1,
    };
    let partition = match mode {
        0 => bits.read(4) as usize,
        1 | 2 | 3 | 7 => bits.read(6) as usize,
        _ => 0,
    };
    let rotation = if mode == 4 || mode == 5 {
        bits.read(2) as usize
    } else {
        0
    };
    let index_selection = if mode == 4 { bits.read(1) } else { 0 };

    // Endpoints are stored channel-major: every R endpoint, then G, B and A.
    let endpoint_count = subsets * 2;
    let mut endpoints = [[0u8; 4]; 6];
    for channel in 0..3 {
        for endpoint in endpoints.iter_mut().take(endpoint_count) {
            endpoint[channel] = bits.read(BC7_COLOR_BITS[mode]) as u8;
        }
    }
    if BC7_ALPHA_BITS[mode] > 0 {
        for endpoint in endpoints.iter_mut().take(endpoint_count) {
            endpoint[3] = bits.read(BC7_ALPHA_BITS[mode]) as u8;
        }
    }

    let has_pbit = BC7_PBIT_MODES & (1 << mode) != 0;
    if has_pbit {
        for endpoint in endpoints.iter_mut().take(endpoint_count) {
            for component in endpoint.iter_mut() {
                *component <<= 1;
            }
        }
        if mode == 1 {
            // Mode 1 shares one P-bit between the two endpoints of a subset.
            for subset in 0..subsets {
                let pbit = bits.read(1) as u8;
                for endpoint in &mut endpoints[subset * 2..subset * 2 + 2] {
                    for component in endpoint.iter_mut().take(3) {
                        *component |= pbit;
                    }
                }
            }
        } else {
            // The other P-bit modes store one P-bit per endpoint.
            for endpoint in endpoints.iter_mut().take(endpoint_count) {
                let pbit = bits.read(1) as u8;
                for component in endpoint.iter_mut() {
                    *component |= pbit;
                }
            }
        }
    }

    let has_pbit = if has_pbit { 1 } else { 0 };
    let color_precision = BC7_COLOR_BITS[mode] + has_pbit;
    let alpha_precision = BC7_ALPHA_BITS[mode] + has_pbit;
    for endpoint in endpoints.iter_mut().take(endpoint_count) {
        for component in endpoint.iter_mut().take(3) {
            *component = bc7_expand(*component, color_precision);
        }
        endpoint[3] = if BC7_ALPHA_BITS[mode] == 0 {
            255
        } else {
            bc7_expand(endpoint[3], alpha_precision)
        };
    }

    let index_bits = match mode {
        0 | 1 => 3,
        6 => 4,
        _ => 2,
    };
    let index2_bits = match mode {
        4 => 3,
        5 => 2,
        _ => 0,
    };

    let mut primary = [0u8; 16];
    for (pixel, slot) in primary.iter_mut().enumerate() {
        let (_, anchor) = bc7_subset(subsets, partition, pixel);
        *slot = bits.read(index_bits - if anchor { 1 } else { 0 }) as u8;
    }
    let mut secondary = [0u8; 16];
    if index2_bits > 0 {
        for (pixel, slot) in secondary.iter_mut().enumerate() {
            *slot = bits.read(index2_bits - if pixel == 0 { 1 } else { 0 }) as u8;
        }
    }

    let mut texels = [[0u8; 4]; 16];
    for (pixel, texel) in texels.iter_mut().enumerate() {
        let (subset, _) = bc7_subset(subsets, partition, pixel);
        let start = endpoints[subset * 2];
        let end = endpoints[subset * 2 + 1];

        let (color_index, color_weights, alpha_index, alpha_weights) = if index2_bits == 0 {
            let weights = bc7_weights(index_bits);
            (primary[pixel], weights, primary[pixel], weights)
        } else {
            let primary_weights = bc7_weights(index_bits);
            let secondary_weights = bc7_weights(index2_bits);
            if index_selection == 0 {
                (primary[pixel], primary_weights, secondary[pixel], secondary_weights)
            } else {
                (secondary[pixel], secondary_weights, primary[pixel], primary_weights)
            }
        };

        let color_weight = color_weights[color_index as usize];
        let alpha_weight = alpha_weights[alpha_index as usize];
        let mut rgba = [
            bc7_interpolate(start[0], end[0], color_weight),
            bc7_interpolate(start[1], end[1], color_weight),
            bc7_interpolate(start[2], end[2], color_weight),
            bc7_interpolate(start[3], end[3], alpha_weight),
        ];
        match rotation {
            1 => rgba.swap(0, 3),
            2 => rgba.swap(1, 3),
            3 => rgba.swap(2, 3),
            _ => {}
        }
        *texel = rgba;
    }
    texels
}

/// Decodes BC7 (BPTC) blocks into tightly packed RGBA8.
///
/// The output keeps the texture's native (sRGB) byte values; the G-buffer
/// shader applies the sRGB-to-linear conversion when it samples them.
fn decode_bc7(data: &[u8], width: usize, height: usize, out: &mut [u8]) {
    let block_width = width.div_ceil(4);
    let block_height = height.div_ceil(4);
    for by in 0..block_height {
        for bx in 0..block_width {
            let offset = (by * block_width + bx) * 16;
            let Some(block) = data.get(offset..offset + 16) else {
                // Truncated block: keep what has been decoded so far.
                return;
            };
            let texels = decode_bc7_block(block);
            for py in 0..4 {
                for px in 0..4 {
                    let x = bx * 4 + px;
                    let y = by * 4 + py;
                    if x >= width || y >= height {
                        continue;
                    }
                    let target = (y * width + x) * 4;
                    if let Some(slot) = out.get_mut(target..target + 4) {
                        slot.copy_from_slice(&texels[py * 4 + px]);
                    }
                }
            }
        }
    }
}

/// Decodes a `gr::ShaderGroup` at a system-segment offset.
///
/// The group stores a pointer to an array of per-LOD shader pointers. Each
/// pointer addresses exactly **one** 48-byte shader entry; the entries are not
/// a contiguous run terminated by a null pointer (they merely happen to sit
/// back-to-back in some resource pools).
fn parse_shader_group(image: &RageImage, group_offset: usize) -> Vec<RageShader> {
    let mut shaders = Vec::new();
    // The group record is `{ u64 file_info, u32 count, u32 pad, u64 arrays, ... }`.
    // `arrays` points at a list of per-LOD shader-entry pointers, terminated by
    // a null pointer; each pointer addresses one 48-byte entry.
    let Some(arrays_ptr) = image.u64_at(group_offset + 0x10) else {
        return shaders;
    };
    let Some(arrays_offset) = image.resolve_any(arrays_ptr) else {
        return shaders;
    };
    // `shaderCount` is a u16 at +0x18. Fall back to the original eight LOD
    // slots when the record does not carry it, and never trust it beyond a
    // fixed bound.
    let slot_count = image
        .u16_at(group_offset + 0x18)
        .map(usize::from)
        .filter(|count| *count > 0)
        .unwrap_or(8)
        .min(MAX_SHADER_SLOTS);
    for slot in 0..slot_count {
        let Some(entry_ptr) = image.u64_at(arrays_offset + slot * 8) else {
            break;
        };
        if entry_ptr == 0 {
            break;
        }
        // Each slot is independent: one bad pointer must not discard the
        // valid entries that follow it.
        let Some(entry_offset) = image.resolve_any(entry_ptr) else {
            continue;
        };
        if entry_offset
            .checked_add(SHADER_ENTRY_SIZE)
            .is_none_or(|end| end > image.len())
        {
            continue;
        }
        let Some(parameter_pointer) = image.u64_at(entry_offset) else {
            continue;
        };
        if parameter_pointer == 0 {
            continue;
        }
        let name_hash = image.u32_at(entry_offset + 0x08).unwrap_or(0);
        let flags = image.u32_at(entry_offset + 0x0C).unwrap_or(0);
        let parameter_count = image.u8_at(entry_offset + 0x10).unwrap_or(0) as u32;
        let bucket = image.u8_at(entry_offset + 0x11).unwrap_or(0) as u16;
        let unknown_u16 = image.u16_at(entry_offset + 0x12).unwrap_or(0);
        let file_name_hash = image.u32_at(entry_offset + 0x18).unwrap_or(0);
        let texture_parameter_count = image.u8_at(entry_offset + 0x27).unwrap_or(0) as u32;
        shaders.push(RageShader {
            // ShaderFX stores only the name hash; string resolution would
            // need the shader name pool.
            name: None,
            name_hash,
            file_name_hash,
            flags,
            parameter_count,
            texture_parameter_count,
            bucket,
            unknown_u16,
        });
    }
    shaders
}

/// Parses the LOD array of a drawable.
///
/// Each LOD owns a list of geometry records; each geometry owns a vertex
/// buffer and an index buffer.
fn parse_lods(image: &RageImage, lod_array_offset: usize) -> Vec<Vec<RageGeometry>> {
    let mut lods = Vec::new();
    // The LOD array record is `{ u64 file_info, u32 count, u32 pad, u64 lod_list }`.
    let Some(list_ptr) = image.u64_at(lod_array_offset + 0x10) else {
        return lods;
    };
    let Some(list_offset) = image.resolve_any(list_ptr) else {
        return lods;
    };
    for lod in 0..8usize {
        let Some(lod_ptr) = image.u64_at(list_offset + lod * 8) else {
            break;
        };
        if lod_ptr == 0 {
            break;
        }
        match image.resolve_any(lod_ptr) {
            Some(lod_offset) => lods.push(parse_lod_geometry(image, lod_offset, lod)),
            // The LOD index is this slot, so a bad pointer keeps an empty
            // slot instead of shifting every later LOD down.
            None => lods.push(Vec::new()),
        }
    }
    lods
}

/// Parses the geometry list of one LOD.
fn parse_lod_geometry(image: &RageImage, lod_offset: usize, lod_index: usize) -> Vec<RageGeometry> {
    let mut out = Vec::new();
    // LOD record: `{ u64 file_info, u32 count, u32 pad, u64 geometry_list }`.
    let Some(list_ptr) = image.u64_at(lod_offset + 0x10) else {
        return out;
    };
    let Some(list_offset) = image.resolve_any(list_ptr) else {
        return out;
    };
    for geo in 0..64usize {
        let Some(geo_ptr) = image.u64_at(list_offset + geo * 8) else {
            break;
        };
        if geo_ptr == 0 {
            break;
        }
        let Some(geo_offset) = image.resolve_any(geo_ptr) else {
            // Each slot is independent: skipping a bad pointer keeps the
            // later geometries, whose slot index is passed through.
            continue;
        };
        if let Some(geometry) = parse_geometry(image, geo_offset, lod_index, geo) {
            out.push(geometry);
        }
    }
    out
}

/// Parses one geometry record: vertex buffer, index buffer and declaration.
fn parse_geometry(
    image: &RageImage,
    geo_offset: usize,
    lod_index: usize,
    geometry_index: usize,
) -> Option<RageGeometry> {
    // Geometry record layout (offsets relative to the record):
    //   +0x18 vertex buffer pointer, +0x38 index buffer pointer,
    //   +0x58 index count, +0x5C vertex count.
    // Reject offsets whose field arithmetic would overflow before reading.
    geo_offset.checked_add(0x60)?;
    let vertex_buffer_ptr = image.u64_at(geo_offset + 0x18)?;
    let index_buffer_ptr = image.u64_at(geo_offset + 0x38)?;
    let declared_index_count = image.u32_at(geo_offset + 0x58).unwrap_or(0) as usize;
    let declared_vertex_count = image.u32_at(geo_offset + 0x5C).unwrap_or(0) as usize;

    // The authoritative counts live in the buffers themselves:
    // IndexBuffer.IndicesCount at +0x08 and VertexBuffer.VertexCount at +0x18.
    // The geometry record's copies are kept as a fallback.
    let vertex_buffer = image.resolve_any(vertex_buffer_ptr);
    let index_buffer = image.resolve_any(index_buffer_ptr);
    let vertex_count = vertex_buffer
        .and_then(|offset| image.u32_at(offset + 0x18))
        .map(|count| count as usize)
        .filter(|count| *count > 0)
        .unwrap_or(declared_vertex_count);
    let index_count = index_buffer
        .and_then(|offset| image.u32_at(offset + 0x08))
        .map(|count| count as usize)
        .filter(|count| *count > 0)
        .unwrap_or(declared_index_count);
    if vertex_count == 0 || vertex_count > 4_000_000 {
        return None;
    }

    // The stride recorded by the vertex buffer itself (+0x08) is authoritative
    // for stepping between vertices. A stride larger than the declared channel
    // sum is NOT padding: the declaration can describe fewer channels than the
    // buffer holds, and the surplus bytes belong to channels this build does
    // not decode. Channel offsets stay declaration-derived; only the step
    // between vertices follows the buffer.
    let buffer_stride = vertex_buffer
        .and_then(|offset| image.u16_at(offset + 0x08))
        .map(u32::from)
        .filter(|stride| *stride > 0 && *stride <= 512);
    let declaration_pointer = vertex_buffer
        .and_then(|offset| image.u64_at(offset + 0x30))
        .filter(|pointer| *pointer != 0);
    let mut declaration = match declaration_pointer {
        Some(pointer) => match read_vertex_declaration(image, pointer) {
            Some(declaration) => declaration,
            // An unreadable declaration is only trusted to be GTAV1 when the
            // buffer stride agrees with the GTAV1 layout; otherwise the
            // geometry is rejected rather than decoded with shifted channels.
            None if buffer_stride == Some(60) => VertexDeclaration::gta_v1(),
            None => return None,
        },
        // No declaration at all: keep the historical GTAV1 assumption.
        None => VertexDeclaration::gta_v1(),
    };
    if let Some(buffer_stride) = buffer_stride {
        declaration.stride = buffer_stride;
    }
    let vertices = read_vertices(image, vertex_buffer_ptr, &declaration, vertex_count);
    let indices = read_indices(
        image,
        index_buffer_ptr,
        index_count,
        vertex_count,
        vertices.len(),
    );

    Some(RageGeometry {
        lod_index,
        geometry_index,
        declaration,
        vertices,
        indices,
    })
}

/// Reads the vertex declaration referenced by a vertex-buffer record.
///
/// The declaration pointer lives at vertex-buffer `+0x30`, not in the
/// geometry record: geometry `+0x30` is zero in every real record examined.
/// The declaration itself is `{ u32 flags, u16 stride, u16 channel count,
/// u64 packed channel formats }`.
///
/// Returns `None` when the pointer is unresolvable, the 16-byte record is
/// truncated, or the packed word names a channel format this build does not
/// know (see [`decode_channels`]).
fn read_vertex_declaration(
    image: &RageImage,
    decl_ptr: u64,
) -> Option<VertexDeclaration> {
    let decl_offset = image.resolve_any(decl_ptr)?;
    // The full record must be present: a truncated packed word would collapse
    // every channel to nibble 0 (Float1) instead of signalling the truncation.
    if decl_offset.checked_add(16)? > image.len() {
        return None;
    }
    let flags = image.u32_at(decl_offset)?;
    let stride = image.u16_at(decl_offset + 4)? as u32;
    let packed = image.u64_at(decl_offset + 8)?;

    let channels = decode_channels(flags, packed)?;
    if channels.is_empty() {
        return None;
    }
    let packed_size = channels
        .last()
        .map(|channel| channel.offset + channel.format.byte_size())
        .unwrap_or(0) as u32;
    Some(VertexDeclaration {
        flags,
        stride: if stride == 0 { packed_size } else { stride },
        channels,
    })
}

impl VertexFormat {
    /// Decodes one 4-bit packed channel format code.
    ///
    /// The assignment below reproduces the RAGE `gr::VertexFormat` ordering
    /// observed in GTA 5 vertex declarations.
    pub fn from_packed(code: u32) -> Self {
        match code {
            0 => VertexFormat::Float1,
            1 => VertexFormat::Half2,
            2 => VertexFormat::Float2,
            3 => VertexFormat::Half4,
            4 => VertexFormat::Float3,
            5 => VertexFormat::Float2,
            6 => VertexFormat::Float3,
            7 => VertexFormat::Float4,
            8 => VertexFormat::UByte4,
            9 => VertexFormat::UByte4Norm,
            10 => VertexFormat::Short2,
            11 => VertexFormat::Short4,
            other => VertexFormat::Unknown(other as u8),
        }
    }
}

/// Reads one vertex channel as up to four float components.
///
/// Exactly the channel's declared format is decoded (`format.byte_size()`
/// bytes at most), so an inconsistent declaration can never make a channel
/// read into the next vertex. Returns the components and how many are valid.
fn read_vertex_channel(
    image: &RageImage,
    offset: usize,
    format: VertexFormat,
) -> ([f32; 4], usize) {
    let mut out = [0.0f32; 4];
    match format {
        VertexFormat::Float1
        | VertexFormat::Float2
        | VertexFormat::Float3
        | VertexFormat::Float4 => {
            let count = format.component_count();
            for (index, slot) in out.iter_mut().take(count).enumerate() {
                let Some(value) = image.f32_at(offset + index * 4) else {
                    return (out, index);
                };
                *slot = value;
            }
            (out, count)
        }
        VertexFormat::Half2 | VertexFormat::Half4 => {
            let count = format.component_count();
            for (index, slot) in out.iter_mut().take(count).enumerate() {
                let Some(bits) = image.u16_at(offset + index * 2) else {
                    return (out, index);
                };
                *slot = crate::rsc7::half_to_f32(bits);
            }
            (out, count)
        }
        VertexFormat::UByte4Norm => {
            for (index, slot) in out.iter_mut().enumerate() {
                let Some(raw) = image.u8_at(offset + index) else {
                    return (out, index);
                };
                *slot = f32::from(raw) / 255.0;
            }
            (out, 4)
        }
        VertexFormat::UByte4 => {
            for (index, slot) in out.iter_mut().enumerate() {
                let Some(raw) = image.u8_at(offset + index) else {
                    return (out, index);
                };
                *slot = f32::from(raw);
            }
            (out, 4)
        }
        VertexFormat::Short2 | VertexFormat::Short4 => {
            let count = format.component_count();
            for (index, slot) in out.iter_mut().take(count).enumerate() {
                let Some(raw) = image.u16_at(offset + index * 2) else {
                    return (out, index);
                };
                *slot = f32::from(raw as i16);
            }
            (out, count)
        }
        VertexFormat::Unknown(_) => (out, 0),
    }
}

/// Reads and decodes vertices from a vertex buffer.
///
/// Values are decoded bit-for-bit: non-finite floats are preserved (see
/// [`RageVertex`]), not sanitised.
fn read_vertices(
    image: &RageImage,
    vertex_buffer_ptr: u64,
    declaration: &VertexDeclaration,
    vertex_count: usize,
) -> Vec<RageVertex> {
    let Some(buffer_offset) = image.resolve_any(vertex_buffer_ptr) else {
        return Vec::new();
    };
    let Some(data_ptr) = image.u64_at(buffer_offset + 0x10) else {
        return Vec::new();
    };
    let Some(data_offset) = image.resolve_any(data_ptr) else {
        return Vec::new();
    };
    let stride = declaration.stride.max(1) as usize;
    // `vertex_count` is a raw record field: never reserve more than the
    // buffer can actually hold.
    let available = image.len().saturating_sub(data_offset);
    let count = vertex_count.min(available / stride);
    let mut out = Vec::with_capacity(count);
    for i in 0..count {
        let base = data_offset + i * stride;
        let mut vertex = RageVertex::default();
        for channel in &declaration.channels {
            // Never read a channel across the next vertex when the buffer
            // stride is smaller than the declaration claims.
            let size = channel.format.byte_size();
            if size == 0 || channel.offset + size > stride {
                continue;
            }
            let at = base + channel.offset;
            let (components, count) = read_vertex_channel(image, at, channel.format);
            match channel.semantic {
                VertexSemantic::Position if count >= 3 => {
                    vertex.position = Vec3::new(components[0], components[1], components[2]);
                }
                VertexSemantic::Normal if count >= 3 => {
                    vertex.normal = Vec3::new(components[0], components[1], components[2]);
                }
                VertexSemantic::TexCoord0 if count >= 2 => {
                    vertex.uv0 = Vec2::new(components[0], components[1]);
                }
                VertexSemantic::Tangent if count >= 4 => {
                    vertex.tangent =
                        Vec4::new(components[0], components[1], components[2], components[3]);
                }
                VertexSemantic::BlendWeights if count >= 4 => {
                    let scale = match channel.format {
                        VertexFormat::UByte4 => 1.0 / 255.0,
                        _ => 1.0,
                    };
                    for (slot, value) in vertex.blend_weights.iter_mut().zip(components.iter()) {
                        *slot = *value * scale;
                    }
                }
                VertexSemantic::BlendIndices if count >= 4 => {
                    let scale = match channel.format {
                        VertexFormat::UByte4Norm => 255.0,
                        _ => 1.0,
                    };
                    for (slot, value) in vertex.blend_indices.iter_mut().zip(components.iter()) {
                        *slot = (*value * scale).round().max(0.0) as u32;
                    }
                }
                VertexSemantic::Color0 if count >= 4 => {
                    let scale = match channel.format {
                        VertexFormat::UByte4 => 1.0 / 255.0,
                        _ => 1.0,
                    };
                    for (slot, value) in vertex.color.iter_mut().zip(components.iter()) {
                        *slot = *value * scale;
                    }
                }
                _ => {}
            }
        }
        out.push(vertex);
    }
    out
}

/// Reads triangle indices from an index buffer.
///
/// `vertex_count` is the count declared by the geometry and decides the
/// element width; `valid_vertices` is the number of vertices actually decoded.
/// Every returned index is strictly below `valid_vertices`: decoding stops at
/// the first index that would point outside the decoded vertex array.
fn read_indices(
    image: &RageImage,
    index_buffer_ptr: u64,
    index_count: usize,
    vertex_count: usize,
    valid_vertices: usize,
) -> Vec<u32> {
    let Some(buffer_offset) = image.resolve_any(index_buffer_ptr) else {
        return Vec::new();
    };
    let Some(data_ptr) = image.u64_at(buffer_offset + 0x10) else {
        return Vec::new();
    };
    let Some(data_offset) = image.resolve_any(data_ptr) else {
        return Vec::new();
    };
    // GTA 5 index buffers are 16-bit for meshes below 65 536 vertices and
    // 32-bit above; the vertex count decides the element width.
    let wide = vertex_count > 0xFFFF;
    let element = if wide { 4 } else { 2 };
    // `index_count` is a raw record field: cap it (and the reservation) by
    // the bytes the buffer actually holds.
    let available = image.len().saturating_sub(data_offset);
    let count = index_count.min(available / element);
    let mut out = Vec::with_capacity(count);
    for i in 0..count {
        let at = data_offset + i * element;
        let value = if wide {
            image.u32_at(at)
        } else {
            image.u16_at(at).map(u32::from)
        };
        let Some(value) = value else {
            break;
        };
        if value as usize >= valid_vertices {
            break;
        }
        out.push(value);
    }
    out
}

/// Animation channel mask stored per bone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BoneChannelMask(pub u8);

impl BoneChannelMask {
    /// Rotation around X is animated.
    pub const ROT_X: u8 = 1 << 0;
    /// Rotation around Y is animated.
    pub const ROT_Y: u8 = 1 << 1;
    /// Rotation around Z is animated.
    pub const ROT_Z: u8 = 1 << 2;
    /// Translation on X is animated.
    pub const TRANS_X: u8 = 1 << 3;
    /// Translation on Y is animated.
    pub const TRANS_Y: u8 = 1 << 4;
    /// Translation on Z is animated.
    pub const TRANS_Z: u8 = 1 << 5;
    /// An additional RAGE flag whose meaning is not established.
    pub const UNKNOWN: u8 = 1 << 6;

    /// True when any rotation channel is animated.
    pub fn has_rotation(self) -> bool {
        self.0 & (Self::ROT_X | Self::ROT_Y | Self::ROT_Z) != 0
    }

    /// True when any translation channel is animated.
    pub fn has_translation(self) -> bool {
        self.0 & (Self::TRANS_X | Self::TRANS_Y | Self::TRANS_Z) != 0
    }

    /// Renders the mask as a comma-separated list of channel names.
    pub fn describe(self) -> String {
        let mut parts = Vec::new();
        for (bit, name) in [
            (Self::ROT_X, "RotX"),
            (Self::ROT_Y, "RotY"),
            (Self::ROT_Z, "RotZ"),
            (Self::TRANS_X, "TransX"),
            (Self::TRANS_Y, "TransY"),
            (Self::TRANS_Z, "TransZ"),
            (Self::UNKNOWN, "Unk0"),
        ] {
            if self.0 & bit != 0 {
                parts.push(name);
            }
        }
        parts.join(", ")
    }
}

/// One bone of a `gr::Skeleton`.
#[derive(Debug, Clone)]
pub struct RageBone {
    /// Bone name, when the name pool could be read.
    pub name: Option<String>,
    /// RAGE bone tag (usually zero for the root).
    pub tag: u32,
    /// Index of this bone inside the skeleton.
    pub index: u32,
    /// Index of the parent bone, or `-1` for the root.
    pub parent_index: i32,
    /// Index of the next sibling bone, or `-1`.
    pub sibling_index: i32,
    /// Animated channel mask.
    pub channel_mask: BoneChannelMask,
    /// Bind-space translation.
    pub translation: Vec3,
    /// Bind-space rotation.
    pub rotation: Vec4,
    /// Bind-space scale.
    pub scale: Vec3,
}

/// A decoded `gr::Skeleton`.
#[derive(Debug, Clone)]
pub struct RageSkeleton {
    /// Bones in skeleton order.
    pub bones: Vec<RageBone>,
}

impl RageSkeleton {
    /// Parses the skeleton of a `.yft` fragment.
    ///
    /// The bone array is located by scanning the image for a record whose name
    /// pointer references a bone-family string, then walking records while
    /// their parent index, name and unit quaternion stay valid. This is robust
    /// against the fragment header layout changing between resource versions;
    /// the documented pointer chain is kept as a fallback.
    pub fn parse_fragment(image: &RageImage) -> Result<Self, RageError> {
        let scanned = recover_bone_array(image);
        if !scanned.is_empty() {
            return Ok(RageSkeleton { bones: scanned });
        }

        // Fallback: fragment record layout
        // `{ u64 file_info, u32 count, u32 pad, u64 drawable, u64 skeleton, ... }`.
        let Some(skeleton_ptr) = image.u64_at(0x10) else {
            return Err(RageError::Malformed("fragment header truncated"));
        };
        let Some(skeleton_offset) = image.system_ptr(skeleton_ptr) else {
            return Err(RageError::Malformed("fragment skeleton pointer unresolved"));
        };
        let Some(array_ptr) = image.u64_at(skeleton_offset + 0x10) else {
            return Err(RageError::Malformed("skeleton array pointer missing"));
        };
        let Some(array_offset) = image.system_ptr(array_ptr) else {
            return Err(RageError::Malformed("skeleton array pointer unresolved"));
        };
        Ok(RageSkeleton {
            bones: walk_bone_array(image, array_offset),
        })
    }
}

/// Upper bound for a character bone array (GTA peds are a few hundred bones
/// including facial helpers).
const MAX_BONES: usize = 1024;

/// Longest bone name accepted from the name pool.
const MAX_BONE_NAME: usize = 128;

/// Accepted magnitude band for a bone's bind scale components.
const MIN_BONE_SCALE: f32 = 1.0e-6;
const MAX_BONE_SCALE: f32 = 1.0e6;

// Counts bone-array walks during tests, so the recovery scan's work bound is
// observable without timing. Thread local: tests run in parallel and every
// other test that touches a skeleton would otherwise pollute the count.
#[cfg(test)]
thread_local! {
    static BONE_ARRAY_WALKS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Locates and parses the longest valid bone array in the image.
fn recover_bone_array(image: &RageImage) -> Vec<RageBone> {
    let mut best: Vec<RageBone> = Vec::new();
    let mut offset = 0usize;
    // A candidate only ever starts a *suffix* of the array it sits in, so once
    // an array of `best.len()` bones has been found, no candidate inside it can
    // be longer. Skipping those makes the scan linear in the image rather than
    // linear in candidates times the array length: an image built from repeated
    // bone records would otherwise be walked once per name pointer.
    let mut skip_before = 0usize;
    while offset + 8 <= image.len() {
        if offset < skip_before {
            offset += 8;
            continue;
        }
        if let Some(pointer) = image.u64_at(offset) {
            if let Some(name_offset) = image.resolve_any(pointer) {
                // Bounded read: an image full of NUL-free tails would
                // otherwise rescan the rest of the image for every qword,
                // which is quadratic.
                if let Some(name) = image.cstr_bounded(name_offset, MAX_BONE_NAME) {
                    if name.starts_with("SKEL_") {
                        if let Some(base) = offset.checked_sub(0x28) {
                            // Only the true root starts a full array.
                            if image
                                .u32_at(base + 0x20)
                                .is_some_and(|packed| (packed >> 16) as i16 == -1)
                            {
                                #[cfg(test)]
                                BONE_ARRAY_WALKS.with(|walks| walks.set(walks.get() + 1));
                                let bones = walk_bone_array(image, base);
                                let found = bones.len();
                                if found > best.len() {
                                    best = bones;
                                }
                                // Even an equal-length array bounds the scan:
                                // a candidate inside it only sees a suffix,
                                // which is strictly shorter.
                                skip_before =
                                    skip_before.max(base + found * BONE_RECORD_SIZE);
                                // Nothing can beat an array already at the cap.
                                if best.len() >= MAX_BONES {
                                    break;
                                }
                            }
                        }
                    }
                }
            }
        }
        offset += 8;
    }
    best
}

/// Reads consecutive bone records while they remain structurally valid.
///
/// Record layout (0x50 bytes): translation `Vec3` at `+0x00`, bind scale
/// `Vec3` at `+0x10`, packed `parent<<16 | flags` at `+0x20`, name pointer at
/// `+0x28`, tag at `+0x30`, local rotation quaternion at `+0x40`.
fn walk_bone_array(image: &RageImage, start: usize) -> Vec<RageBone> {
    let mut bones = Vec::new();
    for index in 0..MAX_BONES {
        let base = start + index * BONE_RECORD_SIZE;
        let Some(packed) = image.u32_at(base + 0x20) else {
            break;
        };
        let parent = (packed >> 16) as i16;
        let Some(name_ptr) = image.u64_at(base + 0x28) else {
            break;
        };
        let Some(name) = image.cstr_at_bounded(name_ptr, MAX_BONE_NAME) else {
            break;
        };
        if name.is_empty() {
            break;
        }
        let Some(rotation) = image.vec4_at(base + 0x40) else {
            break;
        };
        // A NaN quaternion has a NaN length, and `NaN > 0.01` is false, so the
        // finiteness check must come before the length comparison.
        if ![rotation.x, rotation.y, rotation.z, rotation.w]
            .iter()
            .all(|component| component.is_finite())
        {
            break;
        }
        let length = (rotation.x * rotation.x
            + rotation.y * rotation.y
            + rotation.z * rotation.z
            + rotation.w * rotation.w)
            .sqrt();
        if !length.is_finite() || (length - 1.0).abs() > 0.01 {
            break;
        }
        let Some(translation) = image.vec3_at(base) else {
            break;
        };
        if !translation.x.is_finite()
            || !translation.y.is_finite()
            || !translation.z.is_finite()
        {
            break;
        }
        let Some(scale) = image.vec3_at(base + 0x10) else {
            break;
        };
        if ![scale.x, scale.y, scale.z].iter().all(|component| {
            component.is_finite()
                && component.abs() >= MIN_BONE_SCALE
                && component.abs() <= MAX_BONE_SCALE
        }) {
            break;
        }
        if parent < -1 || (parent >= 0 && parent as usize >= index) {
            break;
        }
        bones.push(RageBone {
            name: Some(name.to_string()),
            tag: image.u32_at(base + 0x30).unwrap_or(0),
            index: index as u32,
            parent_index: parent as i32,
            sibling_index: -1,
            channel_mask: BoneChannelMask(0),
            translation,
            rotation,
            scale,
        });
    }
    bones
}

/// The naming families used by GTA 5 character skeletons.
///
/// GTA 5 prefixes every bone with a family tag. The tag determines which
/// Blender bone collections the bone belongs to and how the RAGE animation
/// importer must treat it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BoneFamily {
    /// `SKEL_*` — the core humanoid skeleton.
    Skeleton,
    /// `FACIAL_*` — face morph targets (not bones).
    Facial,
    /// `IK_*` — inverse-kinematics targets.
    Ik,
    /// `PH_*` — physics bones.
    Physics,
    /// `MH_*` — clothing (shirt / trousers) bones.
    Clothing,
    /// `SM_*` — shirt accessory bones.
    Shirt,
    /// `SPR_*` — sprayer / prop bones.
    Sprayer,
    /// `RB_*` — ribbon bones.
    Ribbon,
    /// `Trap_*` — trapezius helper bones.
    Trapezius,
    /// `FX_*` — effect bones.
    Effect,
    /// `Bag*` — bag bones.
    Bag,
    /// `Harness_*` — harness bones.
    Harness,
    /// Anything else.
    Other,
}

impl BoneFamily {
    /// Classifies a bone or morph-target name by its prefix.
    pub fn classify(name: &str) -> BoneFamily {
        let upper = name.to_ascii_uppercase();
        if upper.starts_with("SKEL_") {
            BoneFamily::Skeleton
        } else if upper.starts_with("FACIAL_") {
            BoneFamily::Facial
        } else if upper.starts_with("IK_") {
            BoneFamily::Ik
        } else if upper.starts_with("PH_") {
            BoneFamily::Physics
        } else if upper.starts_with("MH_") {
            BoneFamily::Clothing
        } else if upper.starts_with("SM_") {
            BoneFamily::Shirt
        } else if upper.starts_with("SPR_") {
            BoneFamily::Sprayer
        } else if upper.starts_with("RB_") {
            BoneFamily::Ribbon
        } else if upper.starts_with("TRAP_") {
            BoneFamily::Trapezius
        } else if upper.starts_with("FX_") {
            BoneFamily::Effect
        } else if upper.starts_with("BAG") {
            BoneFamily::Bag
        } else if upper.starts_with("HARNESS_") {
            BoneFamily::Harness
        } else {
            BoneFamily::Other
        }
    }
}

/// A named morph target discovered in a character fragment.
#[derive(Debug, Clone)]
pub struct RageMorphTarget {
    /// Morph target name, e.g. `FACIAL_L_eyelidUpper`.
    pub name: String,
    /// Family the target belongs to.
    pub family: BoneFamily,
}

/// Scans a character fragment image for `FACIAL_*` morph-target names.
///
/// The morph-target names live in a contiguous NUL-terminated name pool in the
/// system segment. Scanning the pool is reliable because the prefix is
/// unambiguous.
pub fn scan_facial_targets(image: &RageImage) -> Vec<RageMorphTarget> {
    let mut out = Vec::new();
    let mut cursor = 0usize;
    let bytes = &image.image;
    while cursor < bytes.len() {
        let rest = &bytes[cursor..];
        let Some(end) = rest.iter().position(|&b| b == 0) else {
            break;
        };
        let candidate = &rest[..end];
        if candidate.len() >= 7 && candidate[..7].eq_ignore_ascii_case(b"FACIAL_") {
            if let Ok(name) = std::str::from_utf8(candidate) {
                out.push(RageMorphTarget {
                    name: name.to_string(),
                    family: BoneFamily::Facial,
                });
            }
        }
        cursor += end + 1;
    }
    out
}

/// Scans a character fragment image for bone names.
///
/// Returns the names in the order they appear in the name pool.
pub fn scan_bone_names(image: &RageImage) -> Vec<String> {
    let mut out = Vec::new();
    let mut cursor = 0usize;
    let bytes = &image.image;
    while cursor < bytes.len() {
        let rest = &bytes[cursor..];
        let Some(end) = rest.iter().position(|&b| b == 0) else {
            break;
        };
        let candidate = &rest[..end];
        if candidate.len() >= 5 && candidate[..5].eq_ignore_ascii_case(b"SKEL_") {
            if let Ok(name) = std::str::from_utf8(candidate) {
                out.push(name.to_string());
            }
        }
        cursor += end + 1;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Builds a synthetic RSC7 resource around a deflate-compressed payload.
    fn synthetic_resource(payload: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(&RSC7_MAGIC.to_le_bytes());
        out.extend_from_slice(&RSC7_VERSION_DRAWABLE.to_le_bytes());
        out.extend_from_slice(&0xA000_0180u32.to_le_bytes());
        out.extend_from_slice(&0x2000_0000u32.to_le_bytes());
        let compressed = miniz_oxide::deflate::compress_to_vec_zlib(payload, 6);
        out.extend_from_slice(&compressed);
        out
    }

    #[test]
    fn header_parsing_rejects_non_rsc7() {
        let bytes = [0u8; 32];
        assert!(matches!(
            RageHeader::parse(&bytes),
            Err(RageError::BadMagic(_))
        ));
    }

    #[test]
    fn round_trips_a_synthetic_resource() {
        let payload = vec![0xABu8; RAGE_PAGE_SIZE * 3];
        let bytes = synthetic_resource(&payload);
        let image = RageImage::decode(&bytes).expect("decode");
        assert_eq!(image.header.version, RSC7_VERSION_DRAWABLE);
        assert_eq!(image.len(), RAGE_PAGE_SIZE * 3);
    }

    #[test]
    fn system_and_graphics_pointers_resolve_into_the_image() {
        let image = RageImage {
            header: RageHeader {
                magic: RSC7_MAGIC,
                version: RSC7_VERSION_DRAWABLE,
                system_flags: 0,
                graphics_flags: 0,
            },
            image: vec![0u8; RAGE_PAGE_SIZE * 4],
        };
        assert_eq!(image.system_ptr(RAGE_SYSTEM_BASE + 0x10), Some(0x10));
        assert_eq!(image.graphics_ptr(RAGE_GRAPHICS_BASE + 0x20), Some(0x20));
        assert_eq!(image.system_ptr(RAGE_SYSTEM_BASE + 0x10_0000), None);
        assert_eq!(image.system_ptr(0), None);
    }

    #[test]
    fn pointers_with_non_zero_upper_bits_are_rejected() {
        let image = synthetic_image(RAGE_PAGE_SIZE);
        assert_eq!(image.system_ptr(RAGE_SYSTEM_BASE + 0x10), Some(0x10));
        assert_eq!(image.graphics_ptr(RAGE_GRAPHICS_BASE + 0x20), Some(0x20));
        // Masking the upper half would resolve these to the same offsets as
        // the low halves; they are malformed pointers and must be rejected.
        assert_eq!(
            image.system_ptr(0x1_0000_0000 | (RAGE_SYSTEM_BASE + 0x10)),
            None
        );
        assert_eq!(
            image.graphics_ptr(0x1_0000_0000 | (RAGE_GRAPHICS_BASE + 0x20)),
            None
        );
        assert_eq!(image.resolve_any(0xFFFF_FFFF_5000_0010), None);
    }

    #[test]
    fn gta_v1_declaration_has_the_expected_layout() {
        let decl = VertexDeclaration::gta_v1();
        assert_eq!(decl.stride, 60);
        assert_eq!(decl.channels.len(), 7);
        assert_eq!(decl.channel(VertexSemantic::Position).map(|c| c.offset), Some(0));
        assert_eq!(decl.channel(VertexSemantic::BlendWeights).map(|c| c.offset), Some(12));
        assert_eq!(decl.channel(VertexSemantic::BlendIndices).map(|c| c.offset), Some(16));
        assert_eq!(decl.channel(VertexSemantic::Normal).map(|c| c.offset), Some(20));
        assert_eq!(decl.channel(VertexSemantic::Color0).map(|c| c.offset), Some(32));
        assert_eq!(decl.channel(VertexSemantic::TexCoord0).map(|c| c.offset), Some(36));
        assert_eq!(decl.channel(VertexSemantic::Tangent).map(|c| c.offset), Some(44));
    }

    #[test]
    fn bone_families_are_classified_by_prefix() {
        assert_eq!(BoneFamily::classify("SKEL_Head"), BoneFamily::Skeleton);
        assert_eq!(BoneFamily::classify("FACIAL_L_eyelidUpper"), BoneFamily::Facial);
        assert_eq!(BoneFamily::classify("IK_Hand"), BoneFamily::Ik);
        assert_eq!(BoneFamily::classify("MH_L_ShirtFront"), BoneFamily::Clothing);
        assert_eq!(BoneFamily::classify("Whatever"), BoneFamily::Other);
    }

    #[test]
    fn bone_channel_mask_describes_itself() {
        let mask = BoneChannelMask(
            BoneChannelMask::ROT_X
                | BoneChannelMask::ROT_Y
                | BoneChannelMask::ROT_Z
                | BoneChannelMask::TRANS_X
                | BoneChannelMask::TRANS_Y
                | BoneChannelMask::TRANS_Z
                | BoneChannelMask::UNKNOWN,
        );
        assert_eq!(
            mask.describe(),
            "RotX, RotY, RotZ, TransX, TransY, TransZ, Unk0"
        );
        assert!(mask.has_rotation());
        assert!(mask.has_translation());
    }

    /// LSB-first bit writer for synthesising BC7 blocks.
    struct Bc7Writer {
        bits: u128,
        position: u32,
    }

    impl Bc7Writer {
        fn new() -> Self {
            Bc7Writer {
                bits: 0,
                position: 0,
            }
        }

        fn write(&mut self, value: u32, count: u32) {
            if count == 0 {
                return;
            }
            let mask = if count >= 128 {
                u128::MAX
            } else {
                (1u128 << count) - 1
            };
            self.bits |= ((value as u128) & mask) << self.position;
            self.position += count;
        }

        fn finish(self) -> [u8; 16] {
            self.bits.to_le_bytes()
        }
    }

    fn bc7_texture(width: u16, height: u16, data: Vec<u8>) -> RageTexture {
        RageTexture {
            name: None,
            width,
            height,
            levels: 1,
            stride: 0,
            format: texture_format::BC7,
            data,
        }
    }

    /// Writes a mode-6 block: one subset, 7-bit RGBA endpoints with one
    /// P-bit per endpoint, 4-bit indices (the anchor texel stores three bits).
    fn write_bc7_mode6(endpoint0: [u8; 4], endpoint1: [u8; 4], indices: [u8; 16]) -> [u8; 16] {
        let mut writer = Bc7Writer::new();
        writer.write(1 << 6, 7); // mode 6: six zero bits then a one
        for channel in 0..4 {
            for endpoint in [endpoint0, endpoint1] {
                writer.write((endpoint[channel] >> 1) as u32, 7);
            }
        }
        for endpoint in [endpoint0, endpoint1] {
            writer.write((endpoint[3] & 1) as u32, 1);
        }
        for (pixel, index) in indices.iter().enumerate() {
            let count = if pixel == 0 { 3 } else { 4 };
            writer.write((*index & ((1 << count) - 1)) as u32, count);
        }
        writer.finish()
    }

    #[test]
    fn bc7_mode6_round_trips_solid_colors() {
        // Mode 6 stores 7-bit endpoints plus one shared P-bit per endpoint, so
        // colours whose channels share a parity round-trip exactly.
        let colors = [
            [0u8, 0, 0, 0],
            [255, 255, 255, 255],
            [0x12, 0x34, 0x56, 0x78],
            [0x11, 0x33, 0x55, 0x77],
            [0x80, 0x80, 0x80, 0x80],
            [0xFE, 0xFE, 0xFE, 0xFE],
        ];
        for color in colors {
            let block = write_bc7_mode6(color, color, [0; 16]);
            let texture = bc7_texture(4, 4, block.to_vec());
            let rgba = texture.decode_rgba().expect("bc7 decodes");
            for texel in rgba.as_chunks::<4>().0 {
                assert_eq!(texel, &color[..], "solid colour {color:?}");
            }
        }
    }

    #[test]
    fn bc7_mode6_interpolates_four_bit_indices() {
        let mut indices = [0u8; 16];
        for (pixel, index) in indices.iter_mut().enumerate() {
            *index = pixel as u8;
        }
        let block = write_bc7_mode6([0, 0, 0, 0], [255, 255, 255, 255], indices);
        let mut out = [0u8; 64];
        decode_bc7(&block, 4, 4, &mut out);
        // Interpolation of 0..255 with the BC7 4-bit weights.
        let expected = [
            0u8, 16, 36, 52, 68, 84, 104, 120, 135, 151, 171, 187, 203, 219, 239, 255,
        ];
        for (pixel, value) in expected.iter().enumerate() {
            assert_eq!(&out[pixel * 4..pixel * 4 + 4], &[*value; 4][..]);
        }
    }

    #[test]
    fn bc7_truncated_block_is_skipped() {
        // One 4x4 block needs 16 bytes; 15 must leave the output untouched.
        let texture = bc7_texture(4, 4, vec![0x40; 15]);
        let rgba = texture.decode_rgba().expect("bc7 decodes");
        assert_eq!(rgba, vec![0u8; 64]);
    }

    #[test]
    fn bc7_decodes_complete_blocks_before_truncation() {
        // An 8x4 texture needs two blocks; only the first one is present.
        let color = [0xFE, 0, 0, 0xFE];
        let block = write_bc7_mode6(color, color, [0; 16]);
        let texture = bc7_texture(8, 4, block.to_vec());
        let rgba = texture.decode_rgba().expect("bc7 decodes");
        for y in 0..4 {
            for x in 0..8 {
                let at = (y * 8 + x) * 4;
                let expected = if x < 4 { color } else { [0, 0, 0, 0] };
                assert_eq!(&rgba[at..at + 4], &expected[..]);
            }
        }
    }

    #[test]
    fn bc7_reserved_mode_decodes_to_transparent_black() {
        let texture = bc7_texture(4, 4, vec![0u8; 16]);
        let rgba = texture.decode_rgba().expect("bc7 decodes");
        assert_eq!(rgba, vec![0u8; 64]);
    }

    /// Writes a mode-5 block: one subset, 7-bit RGB endpoints, 8-bit alpha
    /// endpoints, a rotation field and two 2-bit index sets.
    fn write_bc7_mode5(
        color0: [u8; 3],
        color1: [u8; 3],
        alpha0: u8,
        alpha1: u8,
        rotation: u32,
        color_indices: [u8; 16],
        alpha_indices: [u8; 16],
    ) -> [u8; 16] {
        let mut writer = Bc7Writer::new();
        writer.write(1 << 5, 6); // mode 5
        writer.write(rotation, 2);
        for channel in 0..3 {
            writer.write(color0[channel] as u32 >> 1, 7);
            writer.write(color1[channel] as u32 >> 1, 7);
        }
        writer.write(alpha0 as u32, 8);
        writer.write(alpha1 as u32, 8);
        for (pixel, index) in color_indices.iter().enumerate() {
            let count = if pixel == 0 { 1 } else { 2 };
            writer.write((*index & ((1 << count) - 1)) as u32, count);
        }
        for (pixel, index) in alpha_indices.iter().enumerate() {
            let count = if pixel == 0 { 1 } else { 2 };
            writer.write((*index & ((1 << count) - 1)) as u32, count);
        }
        writer.finish()
    }

    #[test]
    fn bc7_mode5_rotation_restores_channels() {
        // Rotation 1 declares R as the scalar channel: the vector endpoints
        // hold A, G and B, and the alpha endpoints hold R.
        let block = write_bc7_mode5(
            [40, 20, 30], // A, G, B
            [40, 20, 30],
            10, // R
            10,
            1,
            [0; 16],
            [0; 16],
        );
        let mut out = [0u8; 64];
        decode_bc7(&block, 4, 4, &mut out);
        for texel in out.as_chunks::<4>().0 {
            assert_eq!(texel, &[10, 20, 30, 40]);
        }
    }

    /// Writes a mode-0 block: three subsets, 5-bit RGB endpoints (stored as
    /// four bits plus one P-bit per endpoint), and all indices zero.
    fn write_bc7_mode0(partition: u32, endpoints: [[u8; 3]; 6]) -> [u8; 16] {
        let mut writer = Bc7Writer::new();
        writer.write(1, 1); // mode 0
        writer.write(partition, 4);
        for channel in 0..3 {
            for endpoint in endpoints {
                writer.write((endpoint[channel] >> 1) as u32, 4);
            }
        }
        for endpoint in endpoints {
            writer.write((endpoint[0] & 1) as u32, 1);
        }
        for pixel in 0..16 {
            let (_, anchor) = bc7_subset(3, partition as usize, pixel);
            writer.write(0, if anchor { 2 } else { 3 });
        }
        writer.finish()
    }

    #[test]
    fn bc7_mode0_partition_assigns_subsets() {
        let red = [31u8, 1, 1];
        let green = [2, 30, 2];
        let blue = [2, 2, 30];
        let block = write_bc7_mode0(0, [red, red, green, green, blue, blue]);
        let mut out = [0u8; 64];
        decode_bc7(&block, 4, 4, &mut out);
        // Partition 0 of the three-subset table:
        //   0 0 1 1
        //   0 0 1 1
        //   0 2 2 1
        //   2 2 2 2
        let subsets = [0usize, 0, 1, 1, 0, 0, 1, 1, 0, 2, 2, 1, 2, 2, 2, 2];
        // Five-bit endpoint values expanded to eight bits, alpha opaque.
        let palette = [[255u8, 8, 8, 255], [16, 247, 16, 255], [16, 16, 247, 255]];
        for (pixel, subset) in subsets.iter().enumerate() {
            assert_eq!(&out[pixel * 4..pixel * 4 + 4], &palette[*subset][..]);
        }
    }

    #[test]
    fn bc7_matches_reference_vectors_for_every_mode() {
        // Synthetic blocks covering all eight modes, with the expected
        // RGBA output computed by an independent reference BC7 decoder.
        let vectors: [(u8, [u8; 16], [u8; 64]); 24] = [
            (
                0,
                [0x69, 0xCC, 0x90, 0x87, 0x6D, 0x4B, 0x4D, 0x4E, 0x19, 0xAE, 0x9C, 0x4B, 0x38, 0x54, 0xF7, 0xC3],
                [75, 161, 72, 255, 81, 144, 84, 255, 75, 161, 72, 255, 63, 191, 51, 255,
                 63, 191, 51, 255, 81, 144, 84, 255, 75, 161, 72, 255, 57, 206, 41, 255,
                 111, 174, 177, 255, 125, 112, 191, 255, 77, 115, 106, 255, 97, 123, 88, 255,
                 132, 82, 198, 255, 118, 144, 184, 255, 198, 165, 0, 255, 139, 141, 52, 255],
            ),
            (
                0,
                [0xA5, 0x97, 0x3F, 0xA7, 0xED, 0x3B, 0x62, 0x96, 0x3C, 0xE6, 0x97, 0x7C, 0x63, 0x15, 0xDB, 0x32],
                [213, 190, 94, 255, 203, 156, 133, 255, 203, 156, 133, 255, 189, 107, 189, 255,
                 85, 24, 48, 255, 217, 206, 76, 255, 194, 123, 170, 255, 220, 246, 120, 255,
                 142, 24, 29, 255, 142, 24, 29, 255, 248, 227, 216, 255, 248, 227, 216, 255,
                 71, 24, 52, 255, 128, 24, 33, 255, 248, 227, 216, 255, 206, 255, 74, 255],
            ),
            (
                0,
                [0x3D, 0x3E, 0x50, 0x5F, 0x0A, 0x3B, 0xE6, 0x7D, 0xAF, 0xFA, 0x3B, 0xFE, 0x25, 0xB7, 0x29, 0x2B],
                [121, 62, 248, 255, 56, 48, 253, 255, 124, 210, 132, 255, 73, 175, 161, 255,
                 255, 90, 239, 255, 107, 199, 142, 255, 91, 187, 151, 255, 216, 38, 162, 255,
                 73, 175, 161, 255, 73, 175, 161, 255, 204, 35, 142, 255, 194, 31, 125, 255,
                 40, 152, 180, 255, 204, 35, 142, 255, 226, 42, 179, 255, 173, 24, 90, 255],
            ),
            (
                1,
                [0x5A, 0xD5, 0x69, 0x50, 0x98, 0x81, 0x58, 0x5A, 0xE1, 0x66, 0x22, 0x50, 0xE1, 0x19, 0x01, 0x74],
                [84, 96, 104, 255, 105, 76, 80, 255, 84, 96, 104, 255, 126, 54, 55, 255,
                 105, 76, 80, 255, 94, 86, 92, 255, 126, 54, 55, 255, 157, 24, 20, 255,
                 26, 34, 187, 255, 115, 66, 69, 255, 126, 54, 55, 255, 84, 96, 104, 255,
                 26, 34, 187, 255, 26, 34, 187, 255, 136, 44, 44, 255, 115, 66, 69, 255],
            ),
            (
                1,
                [0xEA, 0xD1, 0x6E, 0xF9, 0x03, 0x1E, 0xB5, 0x6C, 0x7F, 0x7E, 0xD1, 0x52, 0x77, 0x71, 0x9E, 0xC1],
                [70, 14, 179, 255, 204, 149, 133, 255, 204, 149, 133, 255, 181, 133, 138, 255,
                 133, 100, 148, 255, 249, 181, 124, 255, 226, 165, 129, 255, 191, 167, 228, 255,
                 88, 68, 157, 255, 239, 227, 247, 255, 168, 137, 218, 255, 239, 227, 247, 255,
                 168, 137, 218, 255, 94, 44, 189, 255, 70, 14, 179, 255, 156, 116, 143, 255],
            ),
            (
                1,
                [0xA2, 0x1B, 0x30, 0x02, 0x14, 0x56, 0xAF, 0xFC, 0x2D, 0x76, 0x2E, 0xB1, 0xD0, 0xD0, 0x3F, 0x92],
                [62, 87, 233, 255, 103, 204, 133, 255, 103, 204, 133, 255, 143, 215, 139, 255,
                 62, 87, 233, 255, 93, 82, 238, 255, 61, 192, 127, 255, 22, 181, 121, 255,
                 143, 215, 139, 255, 103, 204, 133, 255, 0, 96, 221, 255, 0, 96, 221, 255,
                 84, 198, 130, 255, 61, 192, 127, 255, 61, 192, 127, 255, 46, 89, 229, 255],
            ),
            (
                2,
                [0x64, 0x58, 0xDE, 0x16, 0xEB, 0x32, 0xCB, 0xA4, 0x91, 0xFF, 0x0B, 0xEB, 0xC0, 0xAA, 0x0D, 0x39],
                [99, 41, 231, 255, 222, 41, 189, 255, 181, 156, 132, 255, 209, 148, 73, 255,
                 171, 118, 247, 255, 194, 118, 151, 255, 222, 41, 189, 255, 214, 140, 24, 255,
                 171, 118, 247, 255, 209, 79, 170, 255, 222, 41, 189, 255, 209, 148, 73, 255,
                 99, 41, 231, 255, 181, 156, 132, 255, 209, 79, 170, 255, 198, 165, 173, 255],
            ),
            (
                2,
                [0xAC, 0x30, 0x83, 0xB7, 0x76, 0xD7, 0x4D, 0x8C, 0x1E, 0x07, 0x02, 0x6A, 0x08, 0x72, 0x2A, 0x4C],
                [166, 156, 136, 255, 198, 115, 198, 255, 198, 115, 198, 255, 132, 49, 33, 255,
                 166, 156, 136, 255, 131, 198, 70, 255, 99, 239, 8, 255, 132, 49, 33, 255,
                 195, 175, 119, 255, 217, 212, 62, 255, 217, 212, 62, 255, 132, 49, 33, 255,
                 173, 140, 173, 255, 239, 247, 8, 255, 173, 140, 173, 255, 151, 79, 22, 255],
            ),
            (
                2,
                [0x04, 0x09, 0x2A, 0x97, 0x78, 0xD9, 0xCA, 0x31, 0xFC, 0xAB, 0x67, 0x03, 0x2E, 0xE7, 0xCB, 0x0E],
                [44, 135, 198, 255, 55, 120, 139, 255, 33, 148, 255, 255, 66, 107, 82, 255,
                 44, 135, 198, 255, 55, 120, 139, 255, 66, 107, 82, 255, 247, 231, 198, 255,
                 41, 41, 123, 255, 90, 46, 142, 255, 177, 171, 136, 255, 103, 109, 70, 255,
                 189, 57, 181, 255, 103, 109, 70, 255, 33, 49, 8, 255, 33, 49, 8, 255],
            ),
            (
                3,
                [0xE8, 0xC0, 0xAA, 0x41, 0x7B, 0x4D, 0x60, 0x39, 0xB0, 0xD8, 0x3C, 0xB8, 0xC8, 0xFF, 0xFC, 0x78],
                [96, 106, 88, 255, 121, 73, 130, 255, 146, 38, 175, 255, 171, 5, 217, 255,
                 236, 14, 224, 255, 236, 14, 224, 255, 236, 14, 224, 255, 165, 34, 154, 255,
                 201, 24, 190, 255, 236, 14, 224, 255, 236, 14, 224, 255, 165, 34, 154, 255,
                 130, 44, 120, 255, 236, 14, 224, 255, 236, 14, 224, 255, 130, 44, 120, 255],
            ),
            (
                3,
                [0xB8, 0xA6, 0x97, 0xE1, 0x22, 0x19, 0xAF, 0xD5, 0xE3, 0xBE, 0x5A, 0xC4, 0xC9, 0xF5, 0x6E, 0x3D],
                [211, 201, 113, 255, 191, 214, 139, 255, 195, 181, 181, 255, 138, 244, 16, 255,
                 176, 202, 127, 255, 191, 214, 139, 255, 138, 244, 16, 255, 138, 244, 16, 255,
                 157, 223, 70, 255, 138, 244, 16, 255, 171, 228, 165, 255, 176, 202, 127, 255,
                 176, 202, 127, 255, 138, 244, 16, 255, 151, 241, 191, 255, 211, 201, 113, 255],
            ),
            (
                3,
                [0xF8, 0x9B, 0x20, 0x27, 0xFF, 0xCB, 0xD5, 0x36, 0x03, 0x69, 0x53, 0x15, 0xA9, 0x55, 0x7C, 0x9F],
                [76, 94, 128, 255, 136, 214, 140, 255, 62, 93, 120, 255, 32, 92, 104, 255,
                 46, 93, 112, 255, 195, 209, 111, 255, 46, 93, 112, 255, 76, 94, 128, 255,
                 46, 93, 112, 255, 252, 204, 84, 255, 252, 204, 84, 255, 195, 209, 111, 255,
                 32, 92, 104, 255, 252, 204, 84, 255, 79, 219, 167, 255, 136, 214, 140, 255],
            ),
            (
                4,
                [0x70, 0x33, 0x02, 0x36, 0x5E, 0x69, 0xD8, 0x1E, 0xC0, 0x7B, 0x47, 0xCA, 0x67, 0xE2, 0x09, 0x53],
                [156, 0, 97, 24, 140, 99, 150, 123, 145, 67, 132, 91, 151, 32, 59, 56,
                 140, 99, 77, 123, 140, 99, 24, 123, 156, 0, 132, 24, 156, 0, 97, 24,
                 156, 0, 115, 24, 156, 0, 77, 24, 145, 67, 24, 91, 140, 99, 77, 123,
                 151, 32, 150, 56, 140, 99, 42, 123, 140, 99, 77, 123, 145, 67, 115, 91],
            ),
            (
                4,
                [0x70, 0x32, 0xFA, 0x0D, 0x5F, 0xCE, 0xEF, 0x00, 0xD5, 0x5E, 0x32, 0xE6, 0x44, 0xA2, 0x4A, 0xB6],
                [145, 239, 233, 129, 145, 239, 241, 129, 140, 222, 231, 123, 145, 239, 236, 129,
                 148, 247, 241, 132, 148, 247, 233, 132, 148, 247, 233, 132, 143, 230, 234, 126,
                 143, 230, 234, 126, 143, 230, 238, 126, 143, 230, 234, 126, 145, 239, 240, 129,
                 140, 222, 238, 123, 140, 222, 238, 123, 143, 230, 240, 126, 148, 247, 240, 132],
            ),
            (
                4,
                [0x90, 0x9A, 0x77, 0xBF, 0x8E, 0x9B, 0xAB, 0x92, 0x40, 0x54, 0x80, 0x7B, 0x7E, 0x73, 0x57, 0x1D],
                [214, 239, 90, 186, 214, 239, 90, 201, 229, 246, 62, 201, 226, 245, 66, 201,
                 231, 247, 57, 201, 224, 244, 71, 216, 231, 247, 57, 186, 221, 242, 76, 201,
                 221, 242, 76, 186, 229, 246, 62, 186, 226, 245, 66, 216, 221, 242, 76, 186,
                 226, 245, 66, 216, 219, 241, 81, 216, 231, 247, 57, 216, 214, 239, 90, 186],
            ),
            (
                5,
                [0x60, 0x7E, 0xE1, 0xF3, 0x6C, 0x79, 0x22, 0xAD, 0x52, 0x02, 0xCB, 0xC5, 0xB4, 0xAD, 0x1C, 0x67],
                [72, 159, 44, 253, 104, 191, 121, 172, 171, 191, 121, 172, 139, 159, 44, 253,
                 104, 175, 82, 214, 171, 159, 44, 253, 139, 159, 44, 253, 139, 191, 121, 172,
                 72, 175, 82, 214, 171, 175, 82, 214, 104, 191, 121, 172, 72, 207, 159, 133,
                 171, 191, 121, 172, 104, 159, 44, 253, 139, 191, 121, 172, 104, 175, 82, 214],
            ),
            (
                5,
                [0xE0, 0xAB, 0x13, 0x22, 0xF3, 0x71, 0x02, 0x05, 0xD6, 0xA7, 0x22, 0x26, 0x85, 0x21, 0x66, 0x44],
                [83, 27, 64, 93, 81, 39, 85, 126, 81, 39, 64, 126, 78, 50, 108, 157,
                 78, 50, 85, 157, 86, 16, 64, 62, 83, 27, 108, 93, 83, 27, 64, 93,
                 83, 27, 108, 93, 86, 16, 85, 62, 83, 27, 108, 93, 86, 16, 85, 62,
                 78, 50, 64, 157, 86, 16, 85, 62, 83, 27, 64, 93, 81, 39, 85, 126],
            ),
            (
                5,
                [0xE0, 0x99, 0x49, 0x32, 0x6A, 0xBA, 0xCC, 0x1A, 0x5B, 0xD5, 0xE4, 0x6C, 0xD7, 0xF6, 0x84, 0x66],
                [50, 147, 185, 76, 38, 163, 185, 46, 42, 158, 185, 56, 42, 158, 198, 56,
                 42, 158, 192, 56, 42, 158, 185, 56, 42, 158, 198, 56, 46, 152, 198, 66,
                 42, 158, 179, 56, 50, 147, 185, 76, 38, 163, 179, 46, 46, 152, 192, 66,
                 42, 158, 192, 56, 46, 152, 185, 66, 38, 163, 192, 46, 42, 158, 185, 56],
            ),
            (
                6,
                [0xC0, 0xFA, 0xA1, 0x42, 0x43, 0xD3, 0xE8, 0x87, 0x1D, 0x34, 0x1F, 0x89, 0x0F, 0xA6, 0xF1, 0xF6],
                [146, 68, 167, 144, 221, 47, 203, 219, 177, 59, 181, 175, 190, 56, 188, 189,
                 15, 105, 105, 15, 221, 47, 203, 219, 104, 80, 147, 104, 118, 76, 154, 117,
                 15, 105, 105, 15, 235, 43, 209, 233, 146, 68, 167, 144, 87, 85, 139, 87,
                 221, 47, 203, 219, 15, 105, 105, 15, 146, 68, 167, 144, 15, 105, 105, 15],
            ),
            (
                6,
                [0x40, 0x78, 0xD8, 0xFC, 0x17, 0x62, 0xE5, 0x8F, 0x04, 0xA9, 0xE7, 0x92, 0x56, 0xD1, 0x9C, 0xA2],
                [221, 212, 139, 201, 225, 205, 133, 229, 207, 234, 159, 111, 204, 238, 162, 95,
                 210, 228, 153, 136, 196, 251, 173, 42, 221, 212, 139, 201, 207, 234, 159, 111,
                 212, 225, 150, 148, 215, 221, 147, 164, 223, 208, 136, 217, 198, 247, 170, 58,
                 200, 244, 167, 70, 207, 234, 159, 111, 221, 212, 139, 201, 204, 238, 162, 95],
            ),
            (
                6,
                [0xC0, 0x5D, 0x48, 0x65, 0x02, 0x53, 0xDF, 0x9A, 0x90, 0x34, 0x57, 0xB5, 0x86, 0xB4, 0x8B, 0x5B],
                [119, 85, 193, 223, 88, 80, 178, 121, 105, 83, 186, 178, 108, 83, 188, 188,
                 94, 81, 181, 143, 102, 82, 185, 167, 102, 82, 185, 167, 80, 78, 175, 97,
                 97, 81, 183, 154, 91, 80, 180, 132, 105, 83, 186, 178, 80, 78, 175, 97,
                 80, 78, 175, 97, 91, 80, 180, 132, 80, 78, 175, 97, 102, 82, 185, 167],
            ),
            (
                7,
                [0x80, 0x91, 0xB2, 0x72, 0xDD, 0x22, 0x89, 0xCE, 0xCE, 0x6A, 0x2A, 0xE4, 0xAF, 0x41, 0xB4, 0x8E],
                [117, 142, 212, 199, 131, 113, 138, 63, 131, 113, 138, 63, 112, 73, 161, 107,
                 117, 142, 212, 199, 85, 190, 215, 215, 85, 190, 215, 215, 131, 113, 138, 63,
                 85, 190, 215, 215, 117, 142, 212, 199, 182, 44, 207, 166, 150, 92, 210, 182,
                 150, 92, 210, 182, 182, 44, 207, 166, 85, 190, 215, 215, 150, 92, 210, 182],
            ),
            (
                7,
                [0x80, 0xB4, 0xC5, 0x4D, 0xEC, 0xF1, 0xC1, 0x92, 0x28, 0xCE, 0x7A, 0xF7, 0x59, 0x0C, 0xEF, 0xB5],
                [182, 223, 93, 158, 16, 0, 138, 219, 47, 84, 115, 209, 182, 223, 93, 158,
                 47, 84, 115, 209, 78, 171, 92, 200, 182, 223, 93, 158, 193, 92, 131, 169,
                 16, 0, 138, 219, 188, 159, 112, 163, 199, 28, 150, 174, 16, 0, 138, 219,
                 193, 92, 131, 169, 193, 92, 131, 169, 78, 171, 92, 200, 78, 171, 92, 200],
            ),
            (
                7,
                [0x80, 0xBE, 0xD9, 0xD9, 0x3A, 0x6A, 0xD8, 0x45, 0x59, 0xCF, 0xA9, 0x0A, 0xD1, 0xD4, 0x6E, 0x4A],
                [48, 113, 186, 154, 163, 146, 105, 154, 207, 52, 207, 85, 219, 162, 65, 154,
                 48, 113, 186, 154, 104, 129, 146, 154, 197, 67, 208, 70, 219, 162, 65, 154,
                 188, 82, 210, 55, 178, 97, 211, 40, 188, 82, 210, 55, 104, 129, 146, 154,
                 188, 82, 210, 55, 188, 82, 210, 55, 207, 52, 207, 85, 104, 129, 146, 154],
            ),
        ];
        for (mode, block, expected) in vectors {
            let mut out = [0u8; 64];
            decode_bc7(&block, 4, 4, &mut out);
            assert_eq!(out, expected, "bc7 mode {mode}");
        }
    }

    // ------------------------------------------------------------------
    // Reader corrections: vertex declaration, shader group, skeleton
    // ------------------------------------------------------------------

    fn synthetic_image(len: usize) -> RageImage {
        RageImage {
            header: RageHeader {
                magic: RSC7_MAGIC,
                version: RSC7_VERSION_DRAWABLE,
                system_flags: 0,
                graphics_flags: 0,
            },
            image: vec![0u8; len],
        }
    }

    fn put_u16(image: &mut RageImage, offset: usize, value: u16) {
        image.image[offset..offset + 2].copy_from_slice(&value.to_le_bytes());
    }

    fn put_u32(image: &mut RageImage, offset: usize, value: u32) {
        image.image[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
    }

    fn put_u64(image: &mut RageImage, offset: usize, value: u64) {
        image.image[offset..offset + 8].copy_from_slice(&value.to_le_bytes());
    }

    fn put_f32(image: &mut RageImage, offset: usize, value: f32) {
        image.image[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
    }

    fn system_pointer(offset: usize) -> u64 {
        RAGE_SYSTEM_BASE + offset as u64
    }

    fn graphics_pointer(offset: usize) -> u64 {
        RAGE_GRAPHICS_BASE + offset as u64
    }

    #[test]
    fn vertex_declaration_is_read_from_the_vertex_buffer() {
        let mut image = synthetic_image(RAGE_PAGE_SIZE);
        // Geometry at 0x80, with a decoy declaration pointer in its +0x30
        // slot (zero in every real record).
        put_u64(&mut image, 0x80 + 0x18, system_pointer(0x100)); // vertex buffer
        put_u64(&mut image, 0x80 + 0x38, system_pointer(0x200)); // index buffer
        put_u32(&mut image, 0x80 + 0x58, 3); // index count
        put_u32(&mut image, 0x80 + 0x5C, 1); // vertex count
        put_u64(&mut image, 0x80 + 0x30, system_pointer(0x700));
        put_u32(&mut image, 0x700, 0x0059);
        put_u16(&mut image, 0x704, 36);

        // Vertex buffer at 0x100: 72-byte stride, one vertex, declaration at
        // +0x30.
        put_u16(&mut image, 0x100 + 0x08, 72);
        put_u64(&mut image, 0x100 + 0x10, graphics_pointer(0x400));
        put_u32(&mut image, 0x100 + 0x18, 1);
        put_u64(&mut image, 0x100 + 0x30, system_pointer(0x300));

        // Declaration at 0x300: the real ped layout.
        put_u32(&mut image, 0x300, 0x40FF);
        put_u16(&mut image, 0x304, 72);
        image.image[0x307] = 9;
        put_u64(&mut image, 0x308, OBSERVED_PACKED_FORMATS);

        // Vertex data: weights, UV0 at +40 and tangent at +56.
        image.image[0x400 + 12..0x400 + 16].copy_from_slice(&[10, 20, 30, 195]);
        put_f32(&mut image, 0x400 + 40, 0.25);
        put_f32(&mut image, 0x400 + 44, 0.75);
        put_f32(&mut image, 0x400 + 64, 1.0);
        put_f32(&mut image, 0x400 + 68, -1.0);

        // Index buffer at 0x200: count at +0x08, data at 0x500.
        put_u32(&mut image, 0x200 + 0x08, 3);
        put_u64(&mut image, 0x200 + 0x10, graphics_pointer(0x500));

        let geometry = parse_geometry(&image, 0x80, 0, 0).expect("geometry parses");
        assert_eq!(
            geometry.declaration.flags, 0x40FF,
            "the decoy at geometry+0x30 must be ignored"
        );
        assert_eq!(geometry.declaration.stride, 72);
        assert_eq!(geometry.declaration.channels.len(), 9);
        assert_eq!(geometry.vertices.len(), 1);
        let vertex = geometry.vertices[0];
        assert_eq!(vertex.uv0, Vec2::new(0.25, 0.75));
        assert_eq!(vertex.tangent, Vec4::new(0.0, 0.0, 1.0, -1.0));
        assert!((vertex.blend_weights.iter().sum::<f32>() - 1.0).abs() < 1e-5);
    }

    #[test]
    fn declaration_nibbles_are_indexed_by_semantic_bit() {
        // Only Tangent (bit 14) is declared. Nibble 14 is 7 (Float4); a
        // sequential cursor would consume nibble 0 instead, which this word
        // sets to 6 (Float3).
        let packed = (7u64 << (14 * 4)) | 6;
        let channels = decode_channels(1 << 14, packed).expect("known formats");
        assert_eq!(channels.len(), 1);
        assert_eq!(channels[0].semantic, VertexSemantic::Tangent);
        assert_eq!(channels[0].format, VertexFormat::Float4);
        assert_eq!(channels[0].offset, 0);

        // The full ped word: a sequential cursor would give Tangent the
        // tenth set-bit nibble (9 = UByte4Norm, 4 bytes at offset 68); bit
        // indexing gives nibble 14 (7 = Float4, 16 bytes at offset 56).
        let channels = decode_channels(0x40FF, OBSERVED_PACKED_FORMATS).expect("known formats");
        let tangent = channels
            .iter()
            .find(|channel| channel.semantic == VertexSemantic::Tangent)
            .expect("tangent channel");
        assert_eq!(tangent.format, VertexFormat::Float4);
        assert_eq!(tangent.offset, 56);
    }

    #[test]
    fn gta_v1_flag_word_is_405f_and_the_static_layout_is_0059() {
        let gta_v1 = VertexDeclaration::gta_v1();
        assert_eq!(gta_v1.flags, 0x405F);
        assert_eq!(gta_v1.stride, 60);

        // 0x0059 is a different, real layout used by static props:
        // Position, Normal, Colour0, TexCoord0 with a 36-byte stride.
        let channels = decode_channels(0x0059, OBSERVED_PACKED_FORMATS).expect("known formats");
        let stride = channels
            .last()
            .map(|channel| channel.offset + channel.format.byte_size())
            .unwrap_or(0);
        assert_eq!(stride, 36);
        assert_eq!(channels.len(), 4);
        assert_eq!(channels[0].semantic, VertexSemantic::Position);
        assert_eq!(channels[1].semantic, VertexSemantic::Normal);
        assert_eq!(channels[2].semantic, VertexSemantic::Color0);
        assert_eq!(channels[3].semantic, VertexSemantic::TexCoord0);
        assert_eq!(channels[3].offset, 28);
    }

    #[test]
    fn buffer_stride_steps_vertices_without_inventing_padding_channels() {
        let mut image = synthetic_image(RAGE_PAGE_SIZE);
        put_u64(&mut image, 0x80 + 0x18, system_pointer(0x100));
        put_u64(&mut image, 0x80 + 0x38, system_pointer(0x200));
        put_u32(&mut image, 0x80 + 0x58, 3);
        put_u32(&mut image, 0x80 + 0x5C, 2);

        // The buffer steps 72 bytes per vertex...
        put_u16(&mut image, 0x100 + 0x08, 72);
        put_u64(&mut image, 0x100 + 0x10, graphics_pointer(0x400));
        put_u32(&mut image, 0x100 + 0x18, 2);
        put_u64(&mut image, 0x100 + 0x30, system_pointer(0x300));

        // ...while the declaration describes the 60-byte GTAV1 channels.
        put_u32(&mut image, 0x300, GTAV1_FLAGS);
        put_u16(&mut image, 0x304, 60);
        put_u64(&mut image, 0x308, OBSERVED_PACKED_FORMATS);

        put_u32(&mut image, 0x200 + 0x08, 3);
        put_u64(&mut image, 0x200 + 0x10, graphics_pointer(0x500));

        put_f32(&mut image, 0x400, 1.0);
        put_f32(&mut image, 0x400 + 4, 2.0);
        put_f32(&mut image, 0x400 + 8, 3.0);
        // The second vertex starts at the buffer stride, not at 60.
        put_f32(&mut image, 0x400 + 72, 42.0);

        let geometry = parse_geometry(&image, 0x80, 0, 0).expect("geometry parses");
        assert_eq!(
            geometry.declaration.stride, 72,
            "the buffer stride is authoritative"
        );
        assert_eq!(
            geometry.declaration.channels.len(),
            7,
            "surplus buffer bytes must not be re-labelled as channels"
        );
        assert_eq!(geometry.vertices.len(), 2);
        assert_eq!(geometry.vertices[0].position, Vec3::new(1.0, 2.0, 3.0));
        assert_eq!(geometry.vertices[1].position, Vec3::new(42.0, 0.0, 0.0));
    }

    #[test]
    fn channel_reads_never_cross_into_the_next_vertex() {
        let mut image = synthetic_image(RAGE_PAGE_SIZE);
        put_u64(&mut image, 0x80 + 0x18, system_pointer(0x100));
        put_u64(&mut image, 0x80 + 0x38, system_pointer(0x200));
        put_u32(&mut image, 0x80 + 0x5C, 2);

        // Eight-byte vertices: Position/Float1 at +0, Tangent/Float1 at +4.
        put_u16(&mut image, 0x100 + 0x08, 8);
        put_u64(&mut image, 0x100 + 0x10, graphics_pointer(0x400));
        put_u32(&mut image, 0x100 + 0x18, 2);
        put_u64(&mut image, 0x100 + 0x30, system_pointer(0x300));

        put_u32(&mut image, 0x300, 0x4001); // Position | Tangent
        put_u16(&mut image, 0x304, 8);
        put_u64(&mut image, 0x308, 0); // both nibbles are Float1

        put_f32(&mut image, 0x400, 1.0);
        put_f32(&mut image, 0x404, 10.0);
        put_f32(&mut image, 0x408, 2.0);
        put_f32(&mut image, 0x40C, 20.0);

        let geometry = parse_geometry(&image, 0x80, 0, 0).expect("geometry parses");
        assert_eq!(geometry.vertices.len(), 2);
        for (index, vertex) in geometry.vertices.iter().enumerate() {
            // A Float1 channel holds one component, so the three- and
            // four-component semantics keep their defaults instead of
            // reading the next vertex's bytes.
            assert_eq!(vertex.position, Vec3::ZERO, "vertex {index}");
            assert_eq!(
                vertex.tangent,
                Vec4::new(1.0, 0.0, 0.0, 1.0),
                "vertex {index}"
            );
        }
    }

    #[test]
    fn channel_decoding_follows_the_declared_format_width() {
        let mut image = synthetic_image(RAGE_PAGE_SIZE);
        put_u64(&mut image, 0x80 + 0x10, system_pointer(0x400));
        let declaration = VertexDeclaration {
            flags: 0,
            stride: 24,
            channels: vec![
                // Short4 is eight bytes wide but carries four components.
                VertexChannel {
                    semantic: VertexSemantic::Normal,
                    format: VertexFormat::Short4,
                    offset: 0,
                },
                // Float4 is sixteen bytes wide: the weights must decode as
                // floats, not as the first four raw bytes reinterpreted.
                VertexChannel {
                    semantic: VertexSemantic::BlendWeights,
                    format: VertexFormat::Float4,
                    offset: 8,
                },
            ],
        };
        // Vertex 0: shorts 1, 2, 3, 4 and weights 0.5, 0.25, 0.125, 0.125.
        for (index, value) in [1i16, 2, 3, 4].iter().enumerate() {
            let at = 0x400 + index * 2;
            image.image[at..at + 2].copy_from_slice(&value.to_le_bytes());
        }
        for (index, value) in [0.5f32, 0.25, 0.125, 0.125].iter().enumerate() {
            put_f32(&mut image, 0x400 + 8 + index * 4, *value);
        }
        // Vertex 1: sentinels a cross-boundary read would pick up.
        for (index, value) in [10i16, 20, 30, 40].iter().enumerate() {
            let at = 0x400 + 24 + index * 2;
            image.image[at..at + 2].copy_from_slice(&value.to_le_bytes());
        }
        for (index, value) in [9.0f32, 8.0, 7.0, 6.0].iter().enumerate() {
            put_f32(&mut image, 0x400 + 24 + 8 + index * 4, *value);
        }

        let vertices = read_vertices(&image, system_pointer(0x80), &declaration, 2);
        assert_eq!(vertices.len(), 2);
        assert_eq!(
            vertices[0].normal,
            Vec3::new(1.0, 2.0, 3.0),
            "Short4 reads its own eight bytes"
        );
        assert_eq!(vertices[0].blend_weights, [0.5, 0.25, 0.125, 0.125]);
        assert_eq!(vertices[1].normal, Vec3::new(10.0, 20.0, 30.0));
    }

    #[test]
    fn half_channel_widths_and_truncation_are_pinned() {
        let mut image = synthetic_image(RAGE_PAGE_SIZE);
        put_u16(&mut image, 0x100, 0x3C00); // 1.0
        put_u16(&mut image, 0x102, 0x0001); // smallest subnormal
        put_u16(&mut image, 0x104, 0x7C00); // +Inf
        put_u16(&mut image, 0x106, 0x7E00); // NaN

        // Half2 is two components wide, whatever the slots after it hold.
        let (components, count) = read_vertex_channel(&image, 0x100, VertexFormat::Half2);
        assert_eq!(count, 2);
        assert_eq!(components, [1.0, f32::from_bits(0x3380_0000), 0.0, 0.0]);

        // Half4 is four components wide: eight bytes, not the four a Half2
        // would read.
        let (components, count) = read_vertex_channel(&image, 0x100, VertexFormat::Half4);
        assert_eq!(count, 4);
        assert_eq!(components[0], 1.0);
        assert_eq!(components[1].to_bits(), 0x3380_0000);
        assert_eq!(components[2], f32::INFINITY);
        assert_eq!(components[3].to_bits(), 0x7FC0_0000);

        assert_eq!(VertexFormat::Half2.byte_size(), 4);
        assert_eq!(VertexFormat::Half4.byte_size(), 8);

        // Truncated tail: one half fits, the remaining three do not. The
        // reader reports what it decoded and leaves the rest at zero.
        put_u16(&mut image, RAGE_PAGE_SIZE - 2, 0x3C00);
        let (components, count) =
            read_vertex_channel(&image, RAGE_PAGE_SIZE - 2, VertexFormat::Half4);
        assert_eq!(count, 1);
        assert_eq!(components, [1.0, 0.0, 0.0, 0.0]);

        // Nothing at all fits past the end.
        let (components, count) = read_vertex_channel(&image, RAGE_PAGE_SIZE, VertexFormat::Half2);
        assert_eq!(count, 0);
        assert_eq!(components, [0.0; 4]);
    }

    #[test]
    fn half_skin_channels_decode_like_float_channels() {
        // Two vertices, weights at +0 and indices at +8: the Half4 width is
        // exactly the stride, so an overrun would consume the next vertex.
        let weights = [0x3800u16, 0x0001, 0x7E00, 0x7C00];
        let indices = [0x3C00u16, 0x4000, 0x4200, 0x4400];
        let next_weights = [0x7C00u16; 4];
        let next_indices = [0x4500u16, 0x4600, 0x4700, 0x4800];

        let mut half_image = synthetic_image(RAGE_PAGE_SIZE);
        put_u64(&mut half_image, 0x80 + 0x10, system_pointer(0x400));
        let half_declaration = VertexDeclaration {
            flags: 0,
            stride: 16,
            channels: vec![
                VertexChannel {
                    semantic: VertexSemantic::BlendWeights,
                    format: VertexFormat::Half4,
                    offset: 0,
                },
                VertexChannel {
                    semantic: VertexSemantic::BlendIndices,
                    format: VertexFormat::Half4,
                    offset: 8,
                },
            ],
        };
        for (index, half) in weights.iter().chain(indices.iter()).enumerate() {
            put_u16(&mut half_image, 0x400 + index * 2, *half);
        }
        for (index, half) in next_weights.iter().chain(next_indices.iter()).enumerate() {
            put_u16(&mut half_image, 0x400 + 16 + index * 2, *half);
        }

        // The same values as 32-bit floats.
        let float_weights = [
            0.5f32,
            f32::from_bits(0x3380_0000),
            f32::from_bits(0x7FC0_0000),
            f32::INFINITY,
        ];
        let float_indices = [1.0f32, 2.0, 3.0, 4.0];
        let mut float_image = synthetic_image(RAGE_PAGE_SIZE);
        put_u64(&mut float_image, 0x80 + 0x10, system_pointer(0x400));
        let float_declaration = VertexDeclaration {
            flags: 0,
            stride: 32,
            channels: vec![
                VertexChannel {
                    semantic: VertexSemantic::BlendWeights,
                    format: VertexFormat::Float4,
                    offset: 0,
                },
                VertexChannel {
                    semantic: VertexSemantic::BlendIndices,
                    format: VertexFormat::Float4,
                    offset: 16,
                },
            ],
        };
        for (index, value) in float_weights.iter().chain(float_indices.iter()).enumerate() {
            put_f32(&mut float_image, 0x400 + index * 4, *value);
        }
        for index in 0..4 {
            put_f32(&mut float_image, 0x400 + 32 + index * 4, f32::INFINITY);
            put_f32(&mut float_image, 0x400 + 32 + 16 + index * 4, 5.0 + index as f32);
        }

        let half_vertices = read_vertices(&half_image, system_pointer(0x80), &half_declaration, 2);
        let float_vertices = read_vertices(&float_image, system_pointer(0x80), &float_declaration, 2);
        assert_eq!(half_vertices.len(), 2);
        assert_eq!(float_vertices.len(), 2);

        // Exact decoded values: normal, subnormal, NaN and Inf halves.
        let skin = half_vertices[0];
        assert_eq!(skin.blend_weights[0], 0.5);
        assert_eq!(skin.blend_weights[1].to_bits(), 0x3380_0000);
        assert_eq!(skin.blend_weights[2].to_bits(), 0x7FC0_0000);
        assert_eq!(skin.blend_weights[3], f32::INFINITY);
        assert_eq!(skin.blend_indices, [1, 2, 3, 4]);
        // The second vertex decodes from its own bytes, not the first's tail.
        assert_eq!(half_vertices[1].blend_weights, [f32::INFINITY; 4]);
        assert_eq!(half_vertices[1].blend_indices, [5, 6, 7, 8]);

        // Half4 and Float4 produce the same caller-visible values.
        for (half, float) in half_vertices.iter().zip(float_vertices.iter()) {
            for index in 0..4 {
                let (decoded, reference) = (half.blend_weights[index], float.blend_weights[index]);
                if reference.is_nan() {
                    assert!(decoded.is_nan(), "weight {index} stays NaN");
                } else {
                    assert_eq!(decoded.to_bits(), reference.to_bits(), "weight {index}");
                }
            }
            assert_eq!(half.blend_indices, float.blend_indices);
        }
    }

    #[test]
    fn non_finite_vertex_channels_are_preserved_for_the_caller() {
        let mut image = synthetic_image(RAGE_PAGE_SIZE);
        put_u64(&mut image, 0x80 + 0x10, system_pointer(0x400));
        let declaration = VertexDeclaration {
            flags: 0,
            stride: 48,
            channels: vec![
                VertexChannel {
                    semantic: VertexSemantic::Position,
                    format: VertexFormat::Float3,
                    offset: 0,
                },
                VertexChannel {
                    semantic: VertexSemantic::Normal,
                    format: VertexFormat::Float3,
                    offset: 12,
                },
                VertexChannel {
                    semantic: VertexSemantic::TexCoord0,
                    format: VertexFormat::Float2,
                    offset: 24,
                },
                VertexChannel {
                    semantic: VertexSemantic::Tangent,
                    format: VertexFormat::Float4,
                    offset: 32,
                },
            ],
        };
        // NaN and infinite components must survive the reader unchanged: the
        // assembly layer uses them to reject bad parts, so sanitising them
        // here would hide the corruption.
        put_f32(&mut image, 0x400, f32::NAN);
        put_f32(&mut image, 0x404, 1.0);
        put_f32(&mut image, 0x408, 2.0);
        put_f32(&mut image, 0x40C, f32::INFINITY);
        put_f32(&mut image, 0x410, 0.0);
        put_f32(&mut image, 0x414, 1.0);
        put_f32(&mut image, 0x418, 0.25);
        put_f32(&mut image, 0x41C, 0.75);
        put_f32(&mut image, 0x420, 1.0);
        put_f32(&mut image, 0x424, 0.0);
        put_f32(&mut image, 0x428, 0.0);
        put_f32(&mut image, 0x42C, f32::NEG_INFINITY);

        let vertices = read_vertices(&image, system_pointer(0x80), &declaration, 1);
        assert_eq!(vertices.len(), 1);
        let vertex = vertices[0];
        assert!(vertex.position.x.is_nan());
        assert_eq!(vertex.position.y, 1.0);
        assert_eq!(vertex.normal.x, f32::INFINITY);
        assert_eq!(vertex.uv0, Vec2::new(0.25, 0.75));
        assert_eq!(vertex.tangent.w, f32::NEG_INFINITY);
    }

    #[test]
    fn huge_counts_reserve_only_what_the_buffer_holds() {
        let mut image = synthetic_image(RAGE_PAGE_SIZE);
        put_u64(&mut image, 0x80 + 0x18, system_pointer(0x100));
        put_u64(&mut image, 0x80 + 0x38, system_pointer(0x200));
        put_u32(&mut image, 0x80 + 0x58, u32::MAX);
        put_u32(&mut image, 0x80 + 0x5C, 1);

        // A four-byte stride makes the 4096-byte image hold 768 vertices,
        // even though the buffer record claims four million.
        put_u16(&mut image, 0x100 + 0x08, 4);
        put_u64(&mut image, 0x100 + 0x10, graphics_pointer(0x400));
        put_u32(&mut image, 0x100 + 0x18, 4_000_000);
        put_u64(&mut image, 0x100 + 0x30, system_pointer(0x300));
        put_u32(&mut image, 0x300, 0x4001);
        put_u16(&mut image, 0x304, 4);
        put_u64(&mut image, 0x308, 0);

        put_u32(&mut image, 0x200 + 0x08, u32::MAX);
        put_u64(&mut image, 0x200 + 0x10, graphics_pointer(0x500));

        let geometry = parse_geometry(&image, 0x80, 0, 0).expect("geometry parses");
        assert_eq!(geometry.vertices.len(), (RAGE_PAGE_SIZE - 0x400) / 4);
        // 32-bit indices (four million declared vertices), capped by the
        // bytes present.
        assert_eq!(geometry.indices.len(), (RAGE_PAGE_SIZE - 0x500) / 4);
        assert!(geometry
            .indices
            .iter()
            .all(|index| (*index as usize) < geometry.vertices.len()));
    }

    #[test]
    fn unknown_channel_formats_invalidate_the_declaration() {
        // Position (bit 0) with nibble 12 and Normal (bit 2) with nibble 6.
        assert!(decode_channels(0b101, 0x60C).is_none());
        // The real GTAV1 word still decodes.
        assert!(decode_channels(0x40FF, OBSERVED_PACKED_FORMATS).is_some());
    }

    #[test]
    fn hostile_declaration_is_rejected_unless_the_stride_is_gtav1() {
        let mut image = synthetic_image(RAGE_PAGE_SIZE);
        put_u64(&mut image, 0x80 + 0x18, system_pointer(0x100));
        put_u64(&mut image, 0x80 + 0x38, system_pointer(0x200));
        put_u32(&mut image, 0x80 + 0x5C, 1);
        put_u16(&mut image, 0x100 + 0x08, 8);
        put_u64(&mut image, 0x100 + 0x10, graphics_pointer(0x400));
        put_u32(&mut image, 0x100 + 0x18, 1);
        put_u64(&mut image, 0x100 + 0x30, system_pointer(0x300));
        put_u32(&mut image, 0x300, 1); // Position only
        put_u16(&mut image, 0x304, 8);
        put_u64(&mut image, 0x308, 12); // nibble 0 = unknown format
        put_u64(&mut image, 0x200 + 0x10, graphics_pointer(0x500));

        assert!(
            parse_geometry(&image, 0x80, 0, 0).is_none(),
            "an unknown channel format must not silently compact offsets"
        );

        // With a GTAV1 stride the declaration falls back to GTAV1 instead.
        put_u16(&mut image, 0x100 + 0x08, 60);
        let geometry = parse_geometry(&image, 0x80, 0, 0).expect("gtav1 fallback");
        assert_eq!(geometry.declaration.flags, GTAV1_FLAGS);
        assert_eq!(geometry.declaration.stride, 60);
    }

    #[test]
    fn indices_beyond_the_decoded_vertices_are_truncated() {
        let mut image = synthetic_image(RAGE_PAGE_SIZE);
        put_u64(&mut image, 0x80 + 0x18, system_pointer(0x100));
        put_u64(&mut image, 0x80 + 0x38, system_pointer(0x200));
        put_u32(&mut image, 0x80 + 0x58, 4);
        put_u32(&mut image, 0x80 + 0x5C, 1);
        put_u16(&mut image, 0x100 + 0x08, 60);
        put_u64(&mut image, 0x100 + 0x10, graphics_pointer(0x400));
        put_u32(&mut image, 0x100 + 0x18, 1);
        put_u64(&mut image, 0x100 + 0x30, system_pointer(0x300));
        put_u32(&mut image, 0x300, GTAV1_FLAGS);
        put_u16(&mut image, 0x304, 60);
        put_u64(&mut image, 0x308, OBSERVED_PACKED_FORMATS);
        put_u32(&mut image, 0x200 + 0x08, 4);
        put_u64(&mut image, 0x200 + 0x10, graphics_pointer(0x500));
        for (index, value) in [0u16, 999, 1, 65535].iter().enumerate() {
            put_u16(&mut image, 0x500 + index * 2, *value);
        }

        let geometry = parse_geometry(&image, 0x80, 0, 0).expect("geometry parses");
        assert_eq!(geometry.vertices.len(), 1);
        assert_eq!(
            geometry.indices,
            vec![0],
            "decoding stops at the first out-of-range index"
        );
    }

    #[test]
    fn truncated_declaration_is_rejected_or_falls_back_by_stride() {
        let mut image = synthetic_image(RAGE_PAGE_SIZE);
        put_u64(&mut image, 0x80 + 0x18, system_pointer(0x100));
        put_u64(&mut image, 0x80 + 0x38, system_pointer(0x200));
        put_u32(&mut image, 0x80 + 0x5C, 1);
        put_u16(&mut image, 0x100 + 0x08, 8);
        put_u64(&mut image, 0x100 + 0x10, graphics_pointer(0x400));
        put_u32(&mut image, 0x100 + 0x18, 1);
        // The declaration starts eight bytes before the image end, so its
        // packed format word is truncated.
        put_u64(&mut image, 0x100 + 0x30, system_pointer(RAGE_PAGE_SIZE - 8));
        put_u32(&mut image, RAGE_PAGE_SIZE - 8, GTAV1_FLAGS);
        put_u16(&mut image, RAGE_PAGE_SIZE - 4, 60);
        put_u64(&mut image, 0x200 + 0x10, graphics_pointer(0x500));

        assert!(parse_geometry(&image, 0x80, 0, 0).is_none());

        put_u16(&mut image, 0x100 + 0x08, 60);
        let geometry = parse_geometry(&image, 0x80, 0, 0).expect("gtav1 fallback");
        assert_eq!(geometry.declaration.flags, GTAV1_FLAGS);
    }

    #[test]
    fn declaration_pointer_may_live_in_the_graphics_arena() {
        let mut image = synthetic_image(RAGE_PAGE_SIZE);
        put_u64(&mut image, 0x80 + 0x18, system_pointer(0x100));
        put_u64(&mut image, 0x80 + 0x38, system_pointer(0x200));
        put_u32(&mut image, 0x80 + 0x5C, 1);
        put_u16(&mut image, 0x100 + 0x08, 36);
        put_u64(&mut image, 0x100 + 0x10, graphics_pointer(0x400));
        put_u32(&mut image, 0x100 + 0x18, 1);
        put_u64(&mut image, 0x100 + 0x30, graphics_pointer(0x300));
        put_u32(&mut image, 0x300, 0x0059);
        put_u16(&mut image, 0x304, 36);
        put_u64(&mut image, 0x308, OBSERVED_PACKED_FORMATS);

        let geometry = parse_geometry(&image, 0x80, 0, 0).expect("graphics declaration resolves");
        assert_eq!(geometry.declaration.flags, 0x0059);
    }

    #[test]
    fn public_parse_offsets_do_not_overflow() {
        let image = synthetic_image(RAGE_PAGE_SIZE);
        let huge = usize::MAX - 1;
        let drawable = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            RageDrawable::parse_at(&image, huge)
        }));
        assert!(matches!(drawable, Ok(Err(_))), "drawable parse_at must not panic");
        let dictionary = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            RageTextureDictionary::parse_at(&image, huge)
        }));
        assert!(
            matches!(dictionary, Ok(Ok(_))),
            "texture dictionary parse_at must not panic"
        );
        let geometry = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            RageGeometry::parse_at(&image, huge, 0, 0)
        }));
        assert!(matches!(geometry, Ok(None)), "geometry parse_at must not panic");
    }

    #[test]
    fn shader_group_reads_one_entry_per_lod_pointer() {
        let mut image = synthetic_image(RAGE_PAGE_SIZE);
        // Shader group at 0x100: three LOD pointers at 0x200, null-terminated.
        put_u64(&mut image, 0x100 + 0x10, system_pointer(0x200));
        put_u16(&mut image, 0x100 + 0x18, 3);
        // Deliberately non-contiguous entries: following the pointers must
        // find all three even though they are not a contiguous run.
        for (slot, entry) in [0x300usize, 0x500, 0x700].into_iter().enumerate() {
            put_u64(&mut image, 0x200 + slot * 8, system_pointer(entry));
            put_u64(&mut image, entry, system_pointer(0x900 + slot * 8));
            put_u32(&mut image, entry + 0x08, 0x1111 + slot as u32);
            put_u32(&mut image, entry + 0x18, 0xA000 + slot as u32);
            image.image[entry + 0x10] = 16;
            image.image[entry + 0x11] = slot as u8;
            image.image[entry + 0x27] = 6;
        }
        // A record right after the first entry that the old contiguous-run
        // reading would have swallowed as a second shader.
        put_u64(&mut image, 0x330, system_pointer(0x980));
        put_u32(&mut image, 0x338, 0xDEAD_BEEF);

        let shaders = parse_shader_group(&image, 0x100);
        assert_eq!(shaders.len(), 3, "one shader entry per LOD pointer");
        assert_eq!(
            shaders
                .iter()
                .map(|shader| shader.name_hash)
                .collect::<Vec<_>>(),
            vec![0x1111, 0x1112, 0x1113]
        );
        assert!(shaders
            .iter()
            .all(|shader| shader.name_hash != 0xDEAD_BEEF));
        assert_eq!(shaders[1].file_name_hash, 0xA001);
        assert_eq!(shaders[1].bucket, 1);
        assert_eq!(shaders[1].texture_parameter_count, 6);
    }

    #[test]
    fn shader_group_reads_past_eight_slots_using_the_count_field() {
        let mut image = synthetic_image(RAGE_PAGE_SIZE);
        put_u64(&mut image, 0x100 + 0x10, system_pointer(0x200));
        put_u16(&mut image, 0x100 + 0x18, 10);
        for slot in 0..10usize {
            let entry = 0x300 + slot * SHADER_ENTRY_SIZE;
            put_u64(&mut image, 0x200 + slot * 8, system_pointer(entry));
            put_u64(&mut image, entry, system_pointer(0x900));
            put_u32(&mut image, entry + 0x08, slot as u32);
        }
        let shaders = parse_shader_group(&image, 0x100);
        assert_eq!(shaders.len(), 10, "the count field exceeds the old cap");
        assert_eq!(
            shaders
                .iter()
                .map(|shader| shader.name_hash)
                .collect::<Vec<_>>(),
            (0..10).collect::<Vec<_>>()
        );
    }

    #[test]
    fn shader_group_skips_a_bad_pointer_instead_of_stopping() {
        let mut image = synthetic_image(RAGE_PAGE_SIZE);
        put_u64(&mut image, 0x100 + 0x10, system_pointer(0x200));
        put_u16(&mut image, 0x100 + 0x18, 3);
        // Slot 0 points outside the image; slots 1 and 2 are valid.
        put_u64(&mut image, 0x200, u64::MAX);
        for slot in 1..3usize {
            let entry = 0x300 + slot * SHADER_ENTRY_SIZE;
            put_u64(&mut image, 0x200 + slot * 8, system_pointer(entry));
            put_u64(&mut image, entry, system_pointer(0x900));
            put_u32(&mut image, entry + 0x08, slot as u32);
        }
        let shaders = parse_shader_group(&image, 0x100);
        assert_eq!(
            shaders
                .iter()
                .map(|shader| shader.name_hash)
                .collect::<Vec<_>>(),
            vec![1, 2],
            "one bad pointer must not discard later entries"
        );
    }

    #[test]
    fn shader_group_pointers_may_live_in_the_graphics_arena() {
        let mut image = synthetic_image(RAGE_PAGE_SIZE);
        // Group -> pointer array -> entry -> parameter pool, all encoded as
        // graphics-arena pointers.
        put_u64(&mut image, 0x100 + 0x10, graphics_pointer(0x200));
        put_u16(&mut image, 0x100 + 0x18, 1);
        put_u64(&mut image, 0x200, graphics_pointer(0x300));
        put_u64(&mut image, 0x300, graphics_pointer(0x900));
        put_u32(&mut image, 0x300 + 0x08, 0xABCD);

        let shaders = parse_shader_group(&image, 0x100);
        assert_eq!(shaders.len(), 1);
        assert_eq!(shaders[0].name_hash, 0xABCD);
    }

    /// Lays out a minimal one-vertex geometry record.
    fn put_geometry(
        image: &mut RageImage,
        geo: usize,
        vb: usize,
        ib: usize,
        data: usize,
        indices: usize,
    ) {
        put_u64(image, geo + 0x18, system_pointer(vb));
        put_u64(image, geo + 0x38, system_pointer(ib));
        put_u16(image, vb + 0x08, 60);
        put_u64(image, vb + 0x10, graphics_pointer(data));
        put_u32(image, vb + 0x18, 1);
        put_u32(image, ib + 0x08, 3);
        put_u64(image, ib + 0x10, graphics_pointer(indices));
        for index in 0..3u16 {
            put_u16(image, indices + index as usize * 2, index);
        }
    }

    #[test]
    fn lods_keep_their_slot_when_a_pointer_is_bad() {
        let mut image = synthetic_image(RAGE_PAGE_SIZE);
        // LOD array at 0x100 -> LOD pointer list at 0x200.
        put_u64(&mut image, 0x100 + 0x10, system_pointer(0x200));
        // Slot 0 is unresolvable, slot 1 is a valid LOD, slot 2 terminates.
        put_u64(&mut image, 0x200, 0xDEAD_BEEF);
        put_u64(&mut image, 0x208, system_pointer(0x300));
        put_u64(&mut image, 0x210, 0);

        // LOD 1: geometry list at 0x400; slot 0 is bad, slot 1 is a valid
        // geometry, slot 2 terminates.
        put_u64(&mut image, 0x300 + 0x10, system_pointer(0x400));
        put_u64(&mut image, 0x400, 0xDEAD_BEEF);
        put_u64(&mut image, 0x408, system_pointer(0x500));
        put_u64(&mut image, 0x410, 0);
        put_geometry(&mut image, 0x500, 0x600, 0x700, 0x800, 0x900);

        let lods = parse_lods(&image, 0x100);
        assert_eq!(lods.len(), 2, "a bad LOD pointer keeps its slot");
        assert!(lods[0].is_empty());
        assert_eq!(lods[1].len(), 1, "the geometry after a bad pointer is kept");
        assert_eq!(lods[1][0].lod_index, 1);
        assert_eq!(lods[1][0].geometry_index, 1);
        assert_eq!(lods[1][0].vertices.len(), 1);
    }

    #[test]
    fn lod_arrays_may_live_in_the_graphics_arena() {
        let mut image = synthetic_image(RAGE_PAGE_SIZE);
        // LOD array -> LOD list -> LOD -> geometry list -> geometry, all
        // encoded as graphics-arena pointers.
        put_u64(&mut image, 0x100 + 0x10, graphics_pointer(0x200));
        put_u64(&mut image, 0x200, graphics_pointer(0x300));
        put_u64(&mut image, 0x208, 0);
        put_u64(&mut image, 0x300 + 0x10, graphics_pointer(0x400));
        put_u64(&mut image, 0x400, graphics_pointer(0x500));
        put_u64(&mut image, 0x408, 0);
        put_geometry(&mut image, 0x500, 0x600, 0x700, 0x800, 0x900);

        let lods = parse_lods(&image, 0x100);
        assert_eq!(lods.len(), 1);
        assert_eq!(lods[0].len(), 1);
        assert_eq!(lods[0][0].vertices.len(), 1);
    }

    #[test]
    fn bone_walk_reads_bind_scale_from_the_record() {
        let mut image = synthetic_image(RAGE_PAGE_SIZE);
        let start = 0x100;
        image.image[0x800..0x80A].copy_from_slice(b"SKEL_ROOT\0");
        image.image[0x810..0x81C].copy_from_slice(b"SKEL_Pelvis\0");

        // Root: translation + non-unit bind scale + parent -1 + identity
        // rotation.
        put_f32(&mut image, start, 0.5);
        put_f32(&mut image, start + 0x10, 2.0);
        put_f32(&mut image, start + 0x14, 3.0);
        put_f32(&mut image, start + 0x18, 4.0);
        put_u32(&mut image, start + 0x20, 0xFFFF_0000);
        put_u64(&mut image, start + 0x28, system_pointer(0x800));
        put_u32(&mut image, start + 0x30, 7);
        put_f32(&mut image, start + 0x40 + 12, 1.0);

        // Child: unit scale, parent 0, 90-degree rotation about Z.
        let child = start + BONE_RECORD_SIZE;
        put_f32(&mut image, child + 0x10, 1.0);
        put_f32(&mut image, child + 0x14, 1.0);
        put_f32(&mut image, child + 0x18, 1.0);
        put_u32(&mut image, child + 0x20, 0);
        put_u64(&mut image, child + 0x28, system_pointer(0x810));
        put_f32(&mut image, child + 0x40 + 8, std::f32::consts::FRAC_1_SQRT_2);
        put_f32(&mut image, child + 0x40 + 12, std::f32::consts::FRAC_1_SQRT_2);

        let bones = walk_bone_array(&image, start);
        assert_eq!(bones.len(), 2);
        assert_eq!(bones[0].scale, Vec3::new(2.0, 3.0, 4.0));
        assert_eq!(bones[0].translation, Vec3::new(0.5, 0.0, 0.0));
        assert_eq!(bones[0].parent_index, -1);
        assert_eq!(bones[0].rotation, Vec4::new(0.0, 0.0, 0.0, 1.0));
        assert_eq!(bones[1].scale, Vec3::ONE);
        assert_eq!(bones[1].parent_index, 0);
        assert!((bones[1].rotation.z - std::f32::consts::FRAC_1_SQRT_2).abs() < 1e-6);
    }

    #[test]
    fn bounded_string_reads_stop_at_the_limit() {
        let mut image = synthetic_image(1024);
        image.image.fill(b'A');
        assert!(image.cstr_bounded(0, 128).is_none(), "no terminator in range");
        assert!(image.cstr(0).is_none(), "no terminator at all");
        image.image[200] = 0;
        assert!(
            image.cstr_bounded(0, 128).is_none(),
            "terminator lies outside the window"
        );
        assert_eq!(image.cstr_bounded(0, 256).map(str::len), Some(200));
    }

    #[test]
    fn bone_walk_rejects_nan_quaternions_and_bad_scales() {
        let mut image = synthetic_image(RAGE_PAGE_SIZE);
        let start = 0x100;
        image.image[0x800..0x80A].copy_from_slice(b"SKEL_ROOT\0");
        // A structurally valid root record.
        put_f32(&mut image, start + 0x10, 1.0);
        put_f32(&mut image, start + 0x14, 1.0);
        put_f32(&mut image, start + 0x18, 1.0);
        put_u32(&mut image, start + 0x20, 0xFFFF_0000);
        put_u64(&mut image, start + 0x28, system_pointer(0x800));
        put_f32(&mut image, start + 0x40 + 12, 1.0);

        // A NaN quaternion has a NaN length; it must not slip through the
        // `(length - 1.0).abs() > 0.01` comparison.
        put_f32(&mut image, start + 0x40, f32::NAN);
        assert!(walk_bone_array(&image, start).is_empty());
        put_f32(&mut image, start + 0x40, 0.0);

        // Zero and absurd bind scales are rejected.
        put_f32(&mut image, start + 0x10, 0.0);
        assert!(walk_bone_array(&image, start).is_empty());
        put_f32(&mut image, start + 0x10, 1.0e38);
        assert!(walk_bone_array(&image, start).is_empty());
        put_f32(&mut image, start + 0x10, 1.0);

        assert_eq!(walk_bone_array(&image, start).len(), 1);
    }

    #[test]
    fn bone_names_are_length_bounded() {
        let mut image = synthetic_image(RAGE_PAGE_SIZE);
        let start = 0x100;
        image.image[0x800..0x900].fill(b'A');
        image.image[0x800..0x809].copy_from_slice(b"SKEL_LONG");
        image.image[0x900] = 0; // a 256-byte name
        put_f32(&mut image, start + 0x10, 1.0);
        put_f32(&mut image, start + 0x14, 1.0);
        put_f32(&mut image, start + 0x18, 1.0);
        put_u32(&mut image, start + 0x20, 0xFFFF_0000);
        put_u64(&mut image, start + 0x28, system_pointer(0x800));
        put_f32(&mut image, start + 0x40 + 12, 1.0);

        assert!(
            walk_bone_array(&image, start).is_empty(),
            "names longer than MAX_BONE_NAME are rejected"
        );
        image.image[0x800 + 20] = 0;
        assert_eq!(walk_bone_array(&image, start).len(), 1);
    }

    #[test]
    fn bone_recovery_walks_one_candidate_per_array_not_one_per_record() {
        // Worst case for the recovery scan: an image built from repeated valid
        // bone records. Every name pointer is a candidate root and every
        // candidate starts an array that runs to the end of its block, so a
        // scan that walks each candidate once per record pointer is quadratic
        // in the image size.
        const BLOCK: usize = 200;
        let mut image = synthetic_image(64 * 1024);
        image.image[0x100..0x10A].copy_from_slice(b"SKEL_root\0");

        let mut blocks = 0usize;
        let mut in_block = 0usize;
        let mut at = 0x200;
        while at + BONE_RECORD_SIZE <= image.len() {
            if in_block == BLOCK {
                // A zeroed record ends the chain: its bind scale is 0, which
                // fails the accepted magnitude band, so each block is its own
                // array of `BLOCK` bones.
                in_block = 0;
                at += BONE_RECORD_SIZE;
                continue;
            }
            put_f32(&mut image, at, 1.0);
            put_f32(&mut image, at + 4, 2.0);
            put_f32(&mut image, at + 8, 3.0);
            put_f32(&mut image, at + 0x10, 1.0);
            put_f32(&mut image, at + 0x14, 1.0);
            put_f32(&mut image, at + 0x18, 1.0);
            put_u32(&mut image, at + 0x20, 0xFFFF_0000);
            put_u64(&mut image, at + 0x28, system_pointer(0x100));
            put_f32(&mut image, at + 0x40 + 12, 1.0);
            in_block += 1;
            if in_block == 1 {
                blocks += 1;
            }
            at += BONE_RECORD_SIZE;
        }
        assert!(blocks >= 4, "the fixture needs several blocks, built {blocks}");

        BONE_ARRAY_WALKS.with(|walks| walks.set(0));
        let bones = recover_bone_array(&image);
        assert_eq!(bones.len(), BLOCK, "the longest block is still recovered");
        let walks = BONE_ARRAY_WALKS.with(|walks| walks.get());
        assert!(
            walks <= blocks + 4,
            "recovery must walk about one candidate per block ({}), not one per \
             record pointer: {walks} walks",
            blocks + 4
        );
    }

    #[test]
    fn decompression_bomb_is_rejected_at_the_limit() {
        // 64 KiB of zeros compress to a few hundred bytes: a small input
        // that would expand well past a 1 KiB cap.
        let payload = vec![0u8; 64 * 1024];
        let raw_bomb = miniz_oxide::deflate::compress_to_vec(&payload, 6);
        assert!(raw_bomb.len() < 1024, "bomb input is {} bytes", raw_bomb.len());
        let result = inflate_with_limit(&raw_bomb, false, 1024);
        assert!(
            matches!(result, Err(RageError::TooLarge { limit: 1024 })),
            "raw bomb must be rejected, got {result:?}"
        );

        let zlib_bomb = miniz_oxide::deflate::compress_to_vec_zlib(&payload, 6);
        let result = inflate_with_limit(&zlib_bomb, true, 1024);
        assert!(
            matches!(result, Err(RageError::TooLarge { limit: 1024 })),
            "zlib bomb must be rejected, got {result:?}"
        );
    }

    #[test]
    fn inflate_errors_report_only_the_status() {
        // Half a DEFLATE stream inflates a large prefix and then fails. The
        // error must not Debug-format the partial output: the message stays a
        // short status summary instead of several times the size cap.
        let payload = vec![0u8; 64 * 1024];
        let compressed = miniz_oxide::deflate::compress_to_vec(&payload, 6);
        let truncated = &compressed[..compressed.len() / 2];
        match inflate_with_limit(truncated, false, payload.len()) {
            Err(RageError::Inflate(message)) => {
                assert!(
                    message.len() < 128,
                    "inflate error summary must be short, got {} bytes",
                    message.len()
                );
            }
            other => panic!("expected an inflate error, got {other:?}"),
        }
    }

    #[test]
    fn decode_with_limit_rejects_a_resource_bomb() {
        let payload = vec![0u8; RAGE_PAGE_SIZE * 64];
        let mut bomb = Vec::new();
        bomb.extend_from_slice(&RSC7_MAGIC.to_le_bytes());
        bomb.extend_from_slice(&RSC7_VERSION_DRAWABLE.to_le_bytes());
        bomb.extend_from_slice(&0u32.to_le_bytes());
        bomb.extend_from_slice(&0u32.to_le_bytes());
        bomb.extend_from_slice(&miniz_oxide::deflate::compress_to_vec(&payload, 6));

        let result = RageImage::decode_with_limit(&bomb, RAGE_PAGE_SIZE * 4);
        assert!(
            matches!(result, Err(RageError::TooLarge { .. })),
            "a 64-page image under a 4-page cap must be rejected, got {result:?}"
        );
        // The same resource decodes when the cap allows it.
        let image = RageImage::decode_with_limit(&bomb, RAGE_PAGE_SIZE * 64).expect("decodes");
        assert_eq!(image.len(), RAGE_PAGE_SIZE * 64);
    }

    #[test]
    fn the_default_resource_limit_is_256_mib() {
        assert_eq!(MAX_RESOURCE_IMAGE_SIZE, 256 * 1024 * 1024);
    }

    // ------------------------------------------------------------------
    // Real assets: skipped when the local GTA V asset tree is absent
    // ------------------------------------------------------------------

    /// Resolves a repository-relative asset path, returning `None` when the
    /// local GTA V asset tree is absent.
    fn repo_asset(relative: &str) -> Option<std::path::PathBuf> {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../..")
            .join(relative);
        path.exists().then_some(path)
    }

    #[test]
    fn real_ped_mesh_decodes_with_the_full_72_byte_declaration() {
        let Some(path) = repo_asset(
            "game/assets/extracted/cutspeds_loose/levels/gta5/generic/cutspeds.rpf/cs_brad/head_000_r.ydd",
        ) else {
            eprintln!("SKIP: ped drawable asset not present");
            return;
        };
        let bytes = std::fs::read(&path).expect("read ped drawable");
        let image = RageImage::decode(&bytes).expect("decode ped drawable");
        let dictionary = RageDrawableDictionary::parse(&image).expect("parse dictionary");
        let geometries: Vec<&RageGeometry> = dictionary
            .drawables
            .iter()
            .flat_map(|drawable| drawable.geometries.iter())
            .collect();
        assert!(!geometries.is_empty(), "the ped drawable decodes geometry");

        let mut full_declarations = 0usize;
        for geometry in &geometries {
            if geometry.declaration.flags == 0x40FF {
                full_declarations += 1;
                assert_eq!(geometry.declaration.stride, 72);
                assert_eq!(
                    geometry
                        .declaration
                        .channel(VertexSemantic::TexCoord0)
                        .map(|channel| channel.offset),
                    Some(40)
                );
                assert_eq!(
                    geometry
                        .declaration
                        .channel(VertexSemantic::Tangent)
                        .map(|channel| channel.offset),
                    Some(56)
                );
            }
            for vertex in &geometry.vertices {
                let weight_sum: f32 = vertex.blend_weights.iter().sum();
                assert!(
                    (weight_sum * 255.0 - 255.0).abs() < 0.5,
                    "blend weights must sum to 255, got {weight_sum}"
                );
                assert!(
                    (vertex.normal.length() - 1.0).abs() < 0.01,
                    "normal is not unit length: {}",
                    vertex.normal.length()
                );
                let tangent_xyz =
                    Vec3::new(vertex.tangent.x, vertex.tangent.y, vertex.tangent.z);
                assert!(
                    (tangent_xyz.length() - 1.0).abs() < 0.01,
                    "tangent xyz is not unit length: {}",
                    tangent_xyz.length()
                );
                assert!(
                    (vertex.tangent.w.abs() - 1.0).abs() < 0.01,
                    "tangent handedness must be +/-1, got {}",
                    vertex.tangent.w
                );
            }
        }
        assert!(
            full_declarations > 0,
            "at least one ped geometry declares 0x40FF"
        );
    }

    #[test]
    fn real_weapon_shader_group_has_three_lod_entries() {
        let Some(path) = repo_asset("game/assets/extracted/weapons_loose/w_ar_carbinerifle.ydr")
        else {
            eprintln!("SKIP: weapon drawable asset not present");
            return;
        };
        let bytes = std::fs::read(&path).expect("read weapon drawable");
        let image = RageImage::decode(&bytes).expect("decode weapon drawable");
        let drawable = RageDrawable::parse(&image).expect("parse drawable");
        assert_eq!(drawable.shaders.len(), 3, "one shader entry per LOD pointer");
        assert_eq!(
            drawable
                .shaders
                .iter()
                .map(|shader| shader.name_hash)
                .collect::<Vec<_>>(),
            vec![0x5FF0_2C23, 0x1C1C_2570, 0x5FF0_2C23]
        );
        assert_eq!(drawable.shaders[0].file_name_hash, 0xC460_3DDD);
        assert_eq!(drawable.shaders[0].texture_parameter_count, 6);
    }

    #[test]
    fn real_player_skeleton_reads_scale_and_keeps_the_hierarchy() {
        let Some(path) = repo_asset("game/assets/raw_gta/models/player_zero.yft") else {
            eprintln!("SKIP: character fragment asset not present");
            return;
        };
        let bytes = std::fs::read(&path).expect("read fragment");
        let image = RageImage::decode(&bytes).expect("decode fragment");
        let skeleton = RageSkeleton::parse_fragment(&image).expect("parse skeleton");
        assert!(
            skeleton.bones.len() >= 300,
            "recovered only {} bones",
            skeleton.bones.len()
        );

        let index = |name: &str| {
            skeleton
                .bones
                .iter()
                .position(|bone| bone.name.as_deref() == Some(name))
                .unwrap_or_else(|| panic!("missing {name}"))
        };
        let root = index("SKEL_ROOT");
        let pelvis = index("SKEL_Pelvis");
        let arm = index("SKEL_L_UpperArm");
        let forearm = index("SKEL_L_Forearm");
        assert_eq!(skeleton.bones[root].parent_index, -1);
        assert_eq!(skeleton.bones[pelvis].parent_index as usize, root);
        assert_eq!(skeleton.bones[forearm].parent_index as usize, arm);

        for bone in &skeleton.bones {
            let q = bone.rotation;
            let length =
                (q.x * q.x + q.y * q.y + q.z * q.z + q.w * q.w).sqrt();
            assert!(
                (length - 1.0).abs() < 0.02,
                "{} has a non-unit bind rotation (|q| = {length})",
                bone.name.clone().unwrap_or_default()
            );
            assert!(bone.parent_index < bone.index as i32);
            // The player skeleton's +0x10 bind scales are all unit; reading
            // the wrong slot would surface padding zeros or rotation parts.
            assert!(
                (bone.scale - Vec3::ONE).length() < 1e-5,
                "{} has bind scale {:?}",
                bone.name.clone().unwrap_or_default(),
                bone.scale
            );
        }
    }

    // ------------------------------------------------------------------
    // Texture decoding: known vectors, mip sizing and fuzz robustness
    // ------------------------------------------------------------------

    fn texture(format: u32, width: u16, height: u16, data: Vec<u8>) -> RageTexture {
        RageTexture {
            name: None,
            width,
            height,
            levels: 1,
            stride: 0,
            format,
            data,
        }
    }

    fn texel(rgba: &[u8], width: usize, x: usize, y: usize) -> [u8; 4] {
        let at = (y * width + x) * 4;
        [rgba[at], rgba[at + 1], rgba[at + 2], rgba[at + 3]]
    }

    /// Builds one BC1 colour block with per-texel 2-bit selectors.
    fn bc1_block(c0: u16, c1: u16, selectors: [u8; 16]) -> [u8; 8] {
        let mut block = [0u8; 8];
        block[..2].copy_from_slice(&c0.to_le_bytes());
        block[2..4].copy_from_slice(&c1.to_le_bytes());
        let mut bits = 0u32;
        for (pixel, selector) in selectors.iter().enumerate() {
            bits |= ((*selector as u32) & 0x3) << (2 * pixel);
        }
        block[4..].copy_from_slice(&bits.to_le_bytes());
        block
    }

    /// Selectors that cycle through all four palette entries in raster order.
    fn cycling_selectors() -> [u8; 16] {
        let mut selectors = [0u8; 16];
        for (pixel, selector) in selectors.iter_mut().enumerate() {
            *selector = (pixel % 4) as u8;
        }
        selectors
    }

    /// Builds one BC4/BC5 channel block with per-texel 3-bit selectors.
    fn bc4_block(a0: u8, a1: u8, selectors: [u8; 16]) -> [u8; 8] {
        let mut block = [0u8; 8];
        block[0] = a0;
        block[1] = a1;
        let mut bits = 0u64;
        for (pixel, selector) in selectors.iter().enumerate() {
            bits |= u64::from(*selector & 0x7) << (3 * pixel);
        }
        block[2..].copy_from_slice(&bits.to_le_bytes()[..6]);
        block
    }

    /// Selectors that cycle through all eight BC4/BC3-alpha palette entries.
    fn cycling_alpha_selectors() -> [u8; 16] {
        let mut selectors = [0u8; 16];
        for (pixel, selector) in selectors.iter_mut().enumerate() {
            *selector = (pixel % 8) as u8;
        }
        selectors
    }

    #[test]
    fn bc1_solid_colours_expand_565_by_bit_replication() {
        // c0 == c1 with selector 0 is a solid colour. 0x29DC pins the bit
        // replication formula: rounding v*255/max instead would give
        // [41, 57, 230] rather than [41, 56, 231].
        let cases: [(u16, [u8; 4]); 6] = [
            (0xFFFF, [255, 255, 255, 255]),
            (0x0000, [0, 0, 0, 255]),
            (0xF800, [255, 0, 0, 255]),
            (0x07E0, [0, 255, 0, 255]),
            (0x001F, [0, 0, 255, 255]),
            (0x29DC, [41, 56, 231, 255]),
        ];
        for (color, expected) in cases {
            let rgba = texture(
                texture_format::DXT1,
                4,
                4,
                bc1_block(color, color, [0; 16]).to_vec(),
            )
            .decode_rgba()
            .expect("dxt1 decodes");
            for pixel in 0..16 {
                assert_eq!(
                    texel(&rgba, 4, pixel % 4, pixel / 4),
                    expected,
                    "colour 0x{color:04X}"
                );
            }
        }
    }

    #[test]
    fn bc1_gradient_selects_all_four_palette_entries() {
        let rgba = texture(
            texture_format::DXT1,
            4,
            4,
            bc1_block(0xFFFF, 0x0000, cycling_selectors()).to_vec(),
        )
        .decode_rgba()
        .expect("dxt1 decodes");
        let palette = [
            [255u8, 255, 255, 255],
            [0, 0, 0, 255],
            [170, 170, 170, 255],
            [85, 85, 85, 255],
        ];
        for pixel in 0..16 {
            assert_eq!(texel(&rgba, 4, pixel % 4, pixel / 4), palette[pixel % 4]);
        }
    }

    #[test]
    fn bc1_three_colour_mode_ends_in_transparent_black() {
        // c0 <= c1 selects the three-colour mode; the fourth entry is
        // transparent black, not opaque.
        let rgba = texture(
            texture_format::DXT1,
            4,
            4,
            bc1_block(0x0000, 0xFFFF, cycling_selectors()).to_vec(),
        )
        .decode_rgba()
        .expect("dxt1 decodes");
        let palette = [
            [0u8, 0, 0, 255],
            [255, 255, 255, 255],
            [127, 127, 127, 255],
            [0, 0, 0, 0],
        ];
        for pixel in 0..16 {
            assert_eq!(texel(&rgba, 4, pixel % 4, pixel / 4), palette[pixel % 4]);
        }
    }

    #[test]
    fn bc1_mixed_endpoints_interpolate() {
        let rgba = texture(
            texture_format::DXT1,
            4,
            4,
            bc1_block(0xF800, 0x001F, cycling_selectors()).to_vec(),
        )
        .decode_rgba()
        .expect("dxt1 decodes");
        let palette = [
            [255u8, 0, 0, 255],
            [0, 0, 255, 255],
            [170, 0, 85, 255],
            [85, 0, 170, 255],
        ];
        for pixel in 0..16 {
            assert_eq!(texel(&rgba, 4, pixel % 4, pixel / 4), palette[pixel % 4]);
        }
    }

    #[test]
    fn bc2_explicit_alpha_and_forced_four_colour_mode() {
        // One alpha nibble per texel: 0x0 .. 0xF in raster order.
        let mut alpha = 0u64;
        for pixel in 0..16u32 {
            alpha |= u64::from(pixel) << (4 * pixel);
        }
        let mut block = [0u8; 16];
        block[..8].copy_from_slice(&alpha.to_le_bytes());
        block[8..].copy_from_slice(&bc1_block(0x0000, 0xFFFF, [3; 16]));
        let rgba = texture(texture_format::DXT3, 4, 4, block.to_vec())
            .decode_rgba()
            .expect("dxt3 decodes");
        for pixel in 0..16usize {
            let decoded = texel(&rgba, 4, pixel % 4, pixel / 4);
            // Even with c0 < c1, BC2 always uses the four-colour palette:
            // selector 3 is opaque (2*c1 + c0)/3 = 170, not the BC1
            // transparent entry.
            assert_eq!(&decoded[..3], &[170, 170, 170], "pixel {pixel}");
            assert_eq!(decoded[3], pixel as u8 * 17, "alpha of pixel {pixel}");
        }
    }

    #[test]
    fn bc3_alpha_interpolation_modes() {
        // Eight-value mode: a0 > a1.
        let mut block = [0u8; 16];
        block[0] = 200;
        block[1] = 100;
        let mut indices = 0u64;
        for pixel in 0..16u32 {
            indices |= u64::from(pixel % 8) << (3 * pixel);
        }
        block[2..8].copy_from_slice(&indices.to_le_bytes()[..6]);
        block[8..].copy_from_slice(&bc1_block(0xF800, 0xF800, [0; 16]));
        let rgba = texture(texture_format::DXT5, 4, 4, block.to_vec())
            .decode_rgba()
            .expect("dxt5 decodes");
        // 200, 100, then (6*a0+a1)/7 .. (a0+6*a1)/7 truncated.
        let eight = [200u8, 100, 185, 171, 157, 142, 128, 114];
        for pixel in 0..16usize {
            let decoded = texel(&rgba, 4, pixel % 4, pixel / 4);
            assert_eq!(&decoded[..3], &[255, 0, 0]);
            assert_eq!(decoded[3], eight[pixel % 8], "eight-value alpha {pixel}");
        }

        // Six-value mode plus the forced 0 and 255 entries: a0 <= a1.
        block[0] = 0;
        block[1] = 255;
        let rgba = texture(texture_format::DXT5, 4, 4, block.to_vec())
            .decode_rgba()
            .expect("dxt5 decodes");
        let six = [0u8, 255, 51, 102, 153, 204, 0, 255];
        for pixel in 0..16usize {
            assert_eq!(
                texel(&rgba, 4, pixel % 4, pixel / 4)[3],
                six[pixel % 8],
                "six-value alpha {pixel}"
            );
        }
    }

    #[test]
    fn bc3_interpolates_colour_and_alpha_together() {
        let mut block = [0u8; 16];
        block[0] = 200;
        block[1] = 100;
        let mut alpha = 0u64;
        for pixel in 0..16u32 {
            alpha |= u64::from(pixel % 8) << (3 * pixel);
        }
        block[2..8].copy_from_slice(&alpha.to_le_bytes()[..6]);
        block[8..16].copy_from_slice(&bc1_block(0xF800, 0x001F, cycling_selectors()));
        let rgba = texture(texture_format::DXT5, 4, 4, block.to_vec())
            .decode_rgba()
            .expect("dxt5 decodes");
        let colour_palette = [
            [255u8, 0, 0],
            [0, 0, 255],
            [170, 0, 85],
            [85, 0, 170],
        ];
        let alpha_palette = [200u8, 100, 185, 171, 157, 142, 128, 114];
        for pixel in 0..16usize {
            let decoded = texel(&rgba, 4, pixel % 4, pixel / 4);
            assert_eq!(&decoded[..3], &colour_palette[pixel % 4]);
            assert_eq!(decoded[3], alpha_palette[pixel % 8]);
        }
    }

    #[test]
    fn compressed_decoders_skip_a_partial_last_block() {
        let mut dxt3 = [0u8; 16];
        dxt3[..8].fill(0xFF);
        dxt3[8..].copy_from_slice(&bc1_block(0xF800, 0xF800, [0; 16]));
        let mut dxt5 = [0u8; 16];
        dxt5[0] = 255;
        dxt5[1] = 255;
        dxt5[8..].copy_from_slice(&bc1_block(0xF800, 0xF800, [0; 16]));
        let bc7 = write_bc7_mode6(
            [0xFE, 0xFE, 0xFE, 0xFE],
            [0xFE, 0xFE, 0xFE, 0xFE],
            [0; 16],
        );
        let mut ati2 = [0u8; 16];
        ati2[..8].copy_from_slice(&bc4_block(0x40, 0x40, [0; 16]));
        ati2[8..].copy_from_slice(&bc4_block(0x80, 0x80, [0; 16]));
        let cases: [(u32, Vec<u8>, [u8; 4]); 6] = [
            (
                texture_format::DXT1,
                bc1_block(0xF800, 0xF800, [0; 16]).to_vec(),
                [255, 0, 0, 255],
            ),
            (texture_format::DXT3, dxt3.to_vec(), [255, 0, 0, 255]),
            (texture_format::DXT5, dxt5.to_vec(), [255, 0, 0, 255]),
            (
                texture_format::ATI1,
                bc4_block(0x40, 0x40, [0; 16]).to_vec(),
                [0x40, 0, 0, 255],
            ),
            (texture_format::ATI2, ati2.to_vec(), [0x40, 0x80, 0, 255]),
            (texture_format::BC7, bc7.to_vec(), [254, 254, 254, 254]),
        ];
        for (format, data, first_block) in cases {
            // 8x4 needs two blocks; only the first one is present.
            let rgba = texture(format, 8, 4, data).decode_rgba().expect("decodes");
            for y in 0..4 {
                for x in 0..8 {
                    let expected = if x < 4 { first_block } else { [0, 0, 0, 0] };
                    assert_eq!(
                        texel(&rgba, 8, x, y),
                        expected,
                        "format 0x{format:08X} at ({x}, {y})"
                    );
                }
            }
        }
    }

    #[test]
    fn bc4_solid_value_fills_red_with_opaque_alpha() {
        // a0 == a1 with selector 0 is a solid value. The channel is data, so
        // green/blue stay zero and alpha is opaque rather than the value.
        let rgba = texture(
            texture_format::ATI1,
            4,
            4,
            bc4_block(0x9C, 0x9C, [0; 16]).to_vec(),
        )
        .decode_rgba()
        .expect("ati1 decodes");
        for pixel in 0..16 {
            assert_eq!(texel(&rgba, 4, pixel % 4, pixel / 4), [0x9C, 0, 0, 255]);
        }
    }

    #[test]
    fn bc4_eight_value_gradient_matches_the_bc3_alpha_palette() {
        let rgba = texture(
            texture_format::ATI1,
            4,
            4,
            bc4_block(200, 100, cycling_alpha_selectors()).to_vec(),
        )
        .decode_rgba()
        .expect("ati1 decodes");
        let palette = [200u8, 100, 185, 171, 157, 142, 128, 114];
        for pixel in 0..16 {
            assert_eq!(
                texel(&rgba, 4, pixel % 4, pixel / 4),
                [palette[pixel % 8], 0, 0, 255],
                "pixel {pixel}"
            );
        }
    }

    #[test]
    fn bc4_six_value_mode_hits_zero_and_full_edges() {
        // a0 <= a1 selects the six-value mode with the forced 0 and 255
        // entries; selectors 6 and 7 must reach both edges.
        let rgba = texture(
            texture_format::ATI1,
            4,
            4,
            bc4_block(0, 255, cycling_alpha_selectors()).to_vec(),
        )
        .decode_rgba()
        .expect("ati1 decodes");
        let palette = [0u8, 255, 51, 102, 153, 204, 0, 255];
        for pixel in 0..16 {
            assert_eq!(
                texel(&rgba, 4, pixel % 4, pixel / 4),
                [palette[pixel % 8], 0, 0, 255],
                "pixel {pixel}"
            );
        }
    }

    #[test]
    fn bc5_solid_values_fill_red_and_green() {
        let mut block = Vec::new();
        block.extend_from_slice(&bc4_block(0x40, 0x40, [0; 16]));
        block.extend_from_slice(&bc4_block(0x80, 0x80, [0; 16]));
        let rgba = texture(texture_format::ATI2, 4, 4, block)
            .decode_rgba()
            .expect("ati2 decodes");
        for pixel in 0..16 {
            assert_eq!(
                texel(&rgba, 4, pixel % 4, pixel / 4),
                [0x40, 0x80, 0, 255]
            );
        }
    }

    #[test]
    fn bc5_gradient_tracks_each_channel_independently() {
        let mut block = Vec::new();
        block.extend_from_slice(&bc4_block(200, 100, cycling_alpha_selectors()));
        block.extend_from_slice(&bc4_block(0, 255, cycling_alpha_selectors()));
        let rgba = texture(texture_format::ATI2, 4, 4, block)
            .decode_rgba()
            .expect("ati2 decodes");
        let red = [200u8, 100, 185, 171, 157, 142, 128, 114];
        let green = [0u8, 255, 51, 102, 153, 204, 0, 255];
        for pixel in 0..16 {
            assert_eq!(
                texel(&rgba, 4, pixel % 4, pixel / 4),
                [red[pixel % 8], green[pixel % 8], 0, 255],
                "pixel {pixel}"
            );
        }
    }

    #[test]
    fn bc5_alpha_edges_stay_opaque() {
        // Selector 6 is the forced zero entry of the six-value mode in both
        // channels; alpha must still be opaque because BC5 carries no alpha.
        let mut block = Vec::new();
        block.extend_from_slice(&bc4_block(0, 255, [6; 16]));
        block.extend_from_slice(&bc4_block(0, 255, [7; 16]));
        let rgba = texture(texture_format::ATI2, 4, 4, block)
            .decode_rgba()
            .expect("ati2 decodes");
        for pixel in 0..16 {
            assert_eq!(texel(&rgba, 4, pixel % 4, pixel / 4), [0, 255, 0, 255]);
        }
    }

    /// Packs an A1R5G5B5 texel.
    fn a1r5g5b5(alpha: bool, r: u16, g: u16, b: u16) -> u16 {
        (u16::from(alpha) << 15) | ((r & 0x1F) << 10) | ((g & 0x1F) << 5) | (b & 0x1F)
    }

    #[test]
    fn a1r5g5b5_decodes_solid_colours_with_their_alpha_bit() {
        let cases: [(u16, [u8; 4]); 5] = [
            (0xFFFF, [255, 255, 255, 255]),
            (0x0000, [0, 0, 0, 0]),
            (0xFC00, [255, 0, 0, 255]),
            (0x83E0, [0, 255, 0, 255]),
            (0x801F, [0, 0, 255, 255]),
        ];
        for (packed, expected) in cases {
            let rgba = texture(
                texture_format::A1R5G5B5,
                1,
                1,
                packed.to_le_bytes().to_vec(),
            )
            .decode_rgba()
            .expect("a1r5g5b5 decodes");
            assert_eq!(texel(&rgba, 1, 0, 0), expected, "packed 0x{packed:04X}");
        }
    }

    #[test]
    fn a1r5g5b5_five_bit_gradient_uses_bit_replication() {
        // 5-bit values 0, 8, 16, 31 widen to 0, 66, 132, 255. Rounding
        // v*255/31 would give 0, 66, 132, 255 here except at 8 (65.8), so
        // 8 pins the bit-replication formula.
        let values = [0u16, 8, 16, 31];
        let expected = [0u8, 66, 132, 255];
        let data: Vec<u8> = values
            .iter()
            .flat_map(|value| a1r5g5b5(true, *value, 0, 0).to_le_bytes())
            .collect();
        let rgba = texture(texture_format::A1R5G5B5, 4, 1, data)
            .decode_rgba()
            .expect("a1r5g5b5 decodes");
        for (pixel, value) in expected.iter().enumerate() {
            assert_eq!(texel(&rgba, 4, pixel, 0), [*value, 0, 0, 255]);
        }
    }

    #[test]
    fn a1r5g5b5_alpha_bit_maps_to_zero_or_full() {
        for (alpha, expected) in [(false, 0u8), (true, 255)] {
            let rgba = texture(
                texture_format::A1R5G5B5,
                1,
                1,
                a1r5g5b5(alpha, 31, 31, 31).to_le_bytes().to_vec(),
            )
            .decode_rgba()
            .expect("a1r5g5b5 decodes");
            assert_eq!(texel(&rgba, 1, 0, 0), [255, 255, 255, expected]);
        }
    }

    #[test]
    fn bc7_alpha_reaches_zero_and_full() {
        // Mode 5 stores an independent 8-bit alpha endpoint pair; 2-bit alpha
        // indices 0..3 must hit alpha 0 and 255 exactly at the ends.
        let mut alpha_indices = [0u8; 16];
        for (pixel, index) in alpha_indices.iter_mut().enumerate() {
            *index = (pixel % 4) as u8;
        }
        let block = write_bc7_mode5(
            [0, 0, 0],
            [0, 0, 0],
            0,
            255,
            0,
            [0; 16],
            alpha_indices,
        );
        let rgba = bc7_texture(4, 4, block.to_vec())
            .decode_rgba()
            .expect("bc7 decodes");
        let expected = [0u8, 84, 171, 255];
        for pixel in 0..16usize {
            assert_eq!(
                texel(&rgba, 4, pixel % 4, pixel / 4)[3],
                expected[pixel % 4],
                "alpha of pixel {pixel}"
            );
        }
    }

    #[test]
    fn bc7_solid_colours_decode_uniformly() {
        // Mode 0: every subset endpoint pair holds the same colour, so the
        // partition cannot change the result.
        let block = write_bc7_mode0(0, [[31, 1, 1]; 6]);
        let rgba = bc7_texture(4, 4, block.to_vec())
            .decode_rgba()
            .expect("bc7 decodes");
        for pixel in 0..16 {
            assert_eq!(texel(&rgba, 4, pixel % 4, pixel / 4), [255, 8, 8, 255]);
        }

        // Mode 5: equal 7-bit colour endpoints and 8-bit alpha endpoints.
        let block = write_bc7_mode5([30, 40, 50], [30, 40, 50], 128, 128, 0, [0; 16], [0; 16]);
        let rgba = bc7_texture(4, 4, block.to_vec())
            .decode_rgba()
            .expect("bc7 decodes");
        for pixel in 0..16 {
            assert_eq!(texel(&rgba, 4, pixel % 4, pixel / 4), [30, 40, 50, 128]);
        }
    }

    #[test]
    fn uncompressed_formats_decode_known_vectors() {
        // A8R8G8B8 / X8R8G8B8 are stored as BGRA bytes in memory.
        let bgra = vec![0x10, 0x20, 0x30, 0x40, 0xFF, 0x00, 0x80, 0x7F];
        let argb = texture(texture_format::A8R8G8B8, 2, 1, bgra.clone())
            .decode_rgba()
            .expect("a8r8g8b8 decodes");
        assert_eq!(argb, vec![0x30, 0x20, 0x10, 0x40, 0x80, 0x00, 0xFF, 0x7F]);
        let xrgb = texture(texture_format::X8R8G8B8, 2, 1, bgra)
            .decode_rgba()
            .expect("x8r8g8b8 decodes");
        assert_eq!(xrgb, vec![0x30, 0x20, 0x10, 0xFF, 0x80, 0x00, 0xFF, 0xFF]);

        // A8B8G8R8 is already in memory order (R, G, B, A).
        let abgr = vec![1, 2, 3, 4, 5, 6, 7, 8];
        let decoded = texture(texture_format::A8B8G8R8, 2, 1, abgr.clone())
            .decode_rgba()
            .expect("a8b8g8r8 decodes");
        assert_eq!(decoded, abgr);
    }

    #[test]
    fn luminance_and_alpha_formats_expand_to_rgba() {
        let l8 = texture(texture_format::L8, 3, 1, vec![0, 128, 255])
            .decode_rgba()
            .expect("l8 decodes");
        assert_eq!(
            l8,
            vec![0, 0, 0, 255, 128, 128, 128, 255, 255, 255, 255, 255]
        );
        let a8 = texture(texture_format::A8, 3, 1, vec![0, 128, 255])
            .decode_rgba()
            .expect("a8 decodes");
        assert_eq!(
            a8,
            vec![255, 255, 255, 0, 255, 255, 255, 128, 255, 255, 255, 255]
        );
    }

    #[test]
    fn truncated_uncompressed_data_leaves_the_tail_zeroed() {
        let rgba = texture(
            texture_format::A8R8G8B8,
            2,
            1,
            vec![0x10, 0x20, 0x30, 0x40],
        )
        .decode_rgba()
        .expect("decodes the available prefix");
        assert_eq!(rgba, vec![0x30, 0x20, 0x10, 0x40, 0, 0, 0, 0]);

        // One A1R5G5B5 texel is two bytes; the second texel is missing.
        let rgba = texture(
            texture_format::A1R5G5B5,
            2,
            1,
            a1r5g5b5(true, 31, 0, 0).to_le_bytes().to_vec(),
        )
        .decode_rgba()
        .expect("decodes the available prefix");
        assert_eq!(rgba, vec![255, 0, 0, 255, 0, 0, 0, 0]);
    }

    #[test]
    fn unsupported_or_empty_textures_do_not_decode() {
        // A format code no decoder claims (0x12345678 is not a D3D/BC fourcc).
        assert!(texture(0x1234_5678, 4, 4, vec![0; 64])
            .decode_rgba()
            .is_none());
        assert!(texture(texture_format::DXT1, 0, 4, vec![0; 8])
            .decode_rgba()
            .is_none());
        assert!(texture(texture_format::DXT1, 4, 0, vec![0; 8])
            .decode_rgba()
            .is_none());
    }

    #[test]
    fn absurd_dimensions_are_rejected_before_allocating() {
        // 65535x65535 RGBA would be ~16 GiB.
        assert!(texture(texture_format::BC7, 0xFFFF, 0xFFFF, Vec::new())
            .decode_rgba()
            .is_none());
        assert!(texture(texture_format::L8, 16384, 16384, Vec::new())
            .decode_rgba()
            .is_none());
        // One row past the 256 MiB cap: 8193 * 8192 * 4 bytes.
        assert!(texture(texture_format::A8, 8193, 8192, Vec::new())
            .decode_rgba()
            .is_none());
    }

    #[test]
    fn npot_and_one_pixel_textures_decode_every_texel() {
        let block = bc1_block(0xF800, 0xF800, [0; 16]);
        let one = texture(texture_format::DXT1, 1, 1, block.to_vec())
            .decode_rgba()
            .expect("1x1 dxt1 decodes");
        assert_eq!(one, vec![255, 0, 0, 255]);

        // 6x10 needs 2x3 blocks; every texel, including the clipped edges of
        // the last block row and column, must be written.
        let mut data = Vec::new();
        for _ in 0..6 {
            data.extend_from_slice(&block);
        }
        let rgba = texture(texture_format::DXT1, 6, 10, data)
            .decode_rgba()
            .expect("npot dxt1 decodes");
        assert_eq!(rgba.len(), 6 * 10 * 4);
        assert!(rgba
            .as_chunks::<4>()
            .0
            .iter()
            .all(|pixel| pixel == &[255, 0, 0, 255]));
    }

    /// Lays out a one-texture dictionary whose mip data pointer is at 0x400.
    fn dictionary_with_texture(
        width: u16,
        height: u16,
        stride: u16,
        format: u32,
        levels: u8,
    ) -> RageImage {
        let mut image = synthetic_image(RAGE_PAGE_SIZE);
        put_u64(&mut image, 0x30, system_pointer(0x100));
        put_u16(&mut image, 0x38, 1);
        put_u64(&mut image, 0x100, system_pointer(0x200));
        put_u16(&mut image, 0x250, width);
        put_u16(&mut image, 0x252, height);
        put_u16(&mut image, 0x256, stride);
        put_u32(&mut image, 0x258, format);
        image.image[0x25D] = levels;
        put_u64(&mut image, 0x270, system_pointer(0x400));
        image
    }

    #[test]
    fn texture_dictionary_sizes_the_mip_chain_by_stride_height_quartered() {
        let image = dictionary_with_texture(64, 16, 32, texture_format::DXT1, 3);
        let dictionary = RageTextureDictionary::parse(&image).expect("parses");
        assert_eq!(dictionary.textures.len(), 1);
        let texture = &dictionary.textures[0];
        assert_eq!(texture.width, 64);
        assert_eq!(texture.height, 16);
        assert_eq!(texture.stride, 32);
        assert_eq!(texture.levels, 3);
        // level0 = 32*16 = 512, level1 = 128, level2 = 32.
        assert_eq!(texture.data.len(), 512 + 128 + 32);
    }

    #[test]
    fn texture_dictionary_clamps_a_truncated_mip_chain() {
        // stride*height (512*64) alone exceeds the image bytes after 0x400,
        // so the chain is clamped to what the resource actually holds.
        let image = dictionary_with_texture(64, 64, 512, texture_format::DXT1, 9);
        let dictionary = RageTextureDictionary::parse(&image).expect("parses");
        assert_eq!(dictionary.textures[0].data.len(), RAGE_PAGE_SIZE - 0x400);
        // The clamped chain still decodes mip 0 without panicking.
        assert!(dictionary.textures[0].decode_rgba().is_some());
    }

    #[test]
    fn texture_dictionary_handles_zero_sized_1x1_and_excess_levels() {
        // Zero-sized texture: no mip bytes and no decoded image.
        let image = dictionary_with_texture(0, 0, 0, texture_format::DXT1, 1);
        let dictionary = RageTextureDictionary::parse(&image).expect("parses");
        assert!(dictionary.textures[0].data.is_empty());
        assert!(dictionary.textures[0].decode_rgba().is_none());

        // 1x1 DXT1: exactly one 8-byte block.
        let mut image = dictionary_with_texture(1, 1, 8, texture_format::DXT1, 1);
        image.image[0x400..0x408].copy_from_slice(&bc1_block(0xF800, 0xF800, [0; 16]));
        let dictionary = RageTextureDictionary::parse(&image).expect("parses");
        assert_eq!(dictionary.textures[0].data.len(), 8);
        assert_eq!(
            dictionary.textures[0].decode_rgba(),
            Some(vec![255, 0, 0, 255])
        );

        // Levels far beyond the chain: the per-level size reaches zero and
        // the total stops growing instead of looping or overflowing.
        let image = dictionary_with_texture(4, 4, 8, texture_format::DXT1, 40);
        let dictionary = RageTextureDictionary::parse(&image).expect("parses");
        assert_eq!(dictionary.textures[0].data.len(), 32 + 8 + 2);
    }

    #[test]
    fn repeated_texture_records_are_cloned_once() {
        let mut image = synthetic_image(RAGE_PAGE_SIZE);
        put_u64(&mut image, 0x30, system_pointer(0x100));
        put_u16(&mut image, 0x38, 64);
        for index in 0..64usize {
            put_u64(&mut image, 0x100 + index * 8, system_pointer(0x200));
        }
        put_u16(&mut image, 0x250, 64);
        put_u16(&mut image, 0x252, 16);
        put_u16(&mut image, 0x256, 32);
        put_u32(&mut image, 0x258, texture_format::DXT1);
        image.image[0x25D] = 1;
        put_u64(&mut image, 0x270, system_pointer(0x400));

        let dictionary = RageTextureDictionary::parse(&image).expect("parses");
        assert_eq!(dictionary.textures.len(), 1, "one record, parsed once");
        assert_eq!(dictionary.textures[0].data.len(), 32 * 16);
    }

    #[test]
    fn texture_mip_copies_stay_within_the_image_budget() {
        // Three distinct records all point at the same 3000-byte mip slice;
        // the copied total stays proportional to the 4 KiB image.
        let mut image = synthetic_image(RAGE_PAGE_SIZE);
        put_u64(&mut image, 0x30, system_pointer(0x100));
        put_u16(&mut image, 0x38, 3);
        for index in 0..3usize {
            let record = 0x200 + index * 0x40;
            put_u64(&mut image, 0x100 + index * 8, system_pointer(record));
            put_u16(&mut image, record + 0x50, 50);
            put_u16(&mut image, record + 0x52, 60);
            put_u16(&mut image, record + 0x56, 50);
            put_u32(&mut image, record + 0x58, texture_format::DXT1);
            image.image[record + 0x5D] = 1;
            put_u64(&mut image, record + 0x70, system_pointer(0x400));
        }

        let dictionary = RageTextureDictionary::parse(&image).expect("parses");
        let total: usize = dictionary
            .textures
            .iter()
            .map(|texture| texture.data.len())
            .sum();
        assert_eq!(dictionary.textures.len(), 2, "the third copy exceeds the budget");
        assert_eq!(total, 2 * 3000);
    }

    #[test]
    fn padded_block_rows_are_repacked_before_decoding() {
        // DXT1 4x8 with a 16-byte texel-row stride: one block row spans
        // 4*16 = 64 bytes. Row 0 holds red, row 1 (at byte 64) holds blue.
        let mut data = vec![0u8; 80];
        data[..8].copy_from_slice(&bc1_block(0xF800, 0xF800, [0; 16]));
        data[8..16].copy_from_slice(&bc1_block(0xFFFF, 0xFFFF, [0; 16]));
        data[64..72].copy_from_slice(&bc1_block(0x001F, 0x001F, [0; 16]));
        data[72..80].copy_from_slice(&bc1_block(0xFFFF, 0xFFFF, [0; 16]));
        let mut texture = texture(texture_format::DXT1, 4, 8, data);
        texture.stride = 16;

        let rgba = texture.decode_rgba().expect("strided dxt1 decodes");
        for y in 0..8 {
            let expected = if y < 4 {
                [255, 0, 0, 255]
            } else {
                [0, 0, 255, 255]
            };
            for x in 0..4 {
                assert_eq!(texel(&rgba, 4, x, y), expected, "({x}, {y})");
            }
        }
    }

    #[test]
    fn padded_uncompressed_rows_are_repacked_before_decoding() {
        // A8R8G8B8 2x2 with 12-byte rows: two BGRA texels plus four padding
        // bytes per row.
        let data = vec![
            0x10, 0x20, 0x30, 0x40, 0x50, 0x60, 0x70, 0x80, 0xEE, 0xEE, 0xEE, 0xEE, //
            0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08, 0xDD, 0xDD, 0xDD, 0xDD,
        ];
        let mut texture = texture(texture_format::A8R8G8B8, 2, 2, data);
        texture.stride = 12;

        let rgba = texture.decode_rgba().expect("strided argb decodes");
        assert_eq!(texel(&rgba, 2, 0, 0), [0x30, 0x20, 0x10, 0x40]);
        assert_eq!(texel(&rgba, 2, 1, 0), [0x70, 0x60, 0x50, 0x80]);
        assert_eq!(texel(&rgba, 2, 0, 1), [0x03, 0x02, 0x01, 0x04]);
        assert_eq!(texel(&rgba, 2, 1, 1), [0x07, 0x06, 0x05, 0x08]);
    }

    /// Deterministic xorshift64 RNG so fuzz failures reproduce exactly.
    struct FuzzRng(u64);

    impl FuzzRng {
        fn new(seed: u64) -> Self {
            FuzzRng(seed | 1)
        }

        fn next_u64(&mut self) -> u64 {
            let mut x = self.0;
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            self.0 = x;
            x
        }

        fn below(&mut self, bound: usize) -> usize {
            (self.next_u64() % bound as u64) as usize
        }

        fn byte(&mut self) -> u8 {
            self.next_u64() as u8
        }
    }

    #[test]
    fn random_bytes_never_panic_in_any_texture_decoder() {
        const FORMATS: [u32; 12] = [
            texture_format::DXT1,
            texture_format::DXT3,
            texture_format::DXT5,
            texture_format::ATI1,
            texture_format::ATI2,
            texture_format::BC7,
            texture_format::A1R5G5B5,
            texture_format::A8R8G8B8,
            texture_format::X8R8G8B8,
            texture_format::A8B8G8R8,
            texture_format::L8,
            texture_format::A8,
        ];
        let mut rng = FuzzRng::new(0x5EED_2026_1209);
        for _ in 0..512 {
            let format = FORMATS[rng.below(FORMATS.len())];
            let width = 1 + rng.below(32) as u16;
            let height = 1 + rng.below(32) as u16;
            let data: Vec<u8> = (0..rng.below(512)).map(|_| rng.byte()).collect();
            let decoded = texture(format, width, height, data)
                .decode_rgba()
                .expect("every supported format decodes");
            assert_eq!(decoded.len(), width as usize * height as usize * 4);
        }
        // Random BC7 blocks always produce exactly 16 texels.
        for _ in 0..512 {
            let mut block = [0u8; 16];
            for byte in &mut block {
                *byte = rng.byte();
            }
            assert_eq!(decode_bc7_block(&block).len(), 16);
        }
        // Absurd dimensions are rejected without allocating.
        for _ in 0..64 {
            let format = FORMATS[rng.below(FORMATS.len())];
            assert!(texture(format, 0xFFFF, 0xFFFF, Vec::new())
                .decode_rgba()
                .is_none());
        }
    }

    #[test]
    fn random_images_never_panic_the_texture_dictionary_parser() {
        let mut rng = FuzzRng::new(0x00DD_BA11);
        for _ in 0..256 {
            let len = rng.below(512);
            let image = RageImage {
                image: (0..len).map(|_| rng.byte()).collect(),
                ..synthetic_image(0)
            };
            let offset = rng.below(len + 1);
            let _ = RageTextureDictionary::parse_at(&image, offset);
        }
    }

    /// Collects `.ytd` files under `dir`, recursively.
    fn collect_ytd(dir: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                collect_ytd(&path, out);
            } else if path
                .extension()
                .is_some_and(|extension| extension.eq_ignore_ascii_case("ytd"))
            {
                out.push(path);
            }
        }
    }

    #[test]
    fn real_texture_dictionary_decodes_to_rgba() {
        let Some(path) = repo_asset(
            "game/assets/extracted/cutspeds_loose/levels/gta5/generic/cutspeds.rpf/cs_brad/head_diff_000_a_whi.ytd",
        ) else {
            eprintln!("SKIP: texture dictionary asset not present");
            return;
        };
        let bytes = std::fs::read(&path).expect("read texture dictionary");
        let image = RageImage::decode(&bytes).expect("decode texture dictionary");
        let dictionary = RageTextureDictionary::parse(&image).expect("parse texture dictionary");
        assert!(!dictionary.textures.is_empty(), "the dictionary holds textures");
        let mut decoded_any = false;
        for texture in &dictionary.textures {
            assert!(
                texture.width > 0 && texture.height > 0,
                "{} has zero dimensions",
                texture.name.as_deref().unwrap_or("<unnamed>")
            );
            assert!(
                !texture.data.is_empty(),
                "{} has no mip data",
                texture.name.as_deref().unwrap_or("<unnamed>")
            );
            if let Some(rgba) = texture.decode_rgba() {
                decoded_any = true;
                assert_eq!(
                    rgba.len(),
                    texture.width as usize * texture.height as usize * 4
                );
            }
        }
        assert!(decoded_any, "at least one texture decodes");
    }

    #[test]
    fn real_bc7_texture_decodes_if_present() {
        let Some(root) = repo_asset("game/assets") else {
            eprintln!("SKIP: local GTA V asset tree not present");
            return;
        };
        let mut paths = Vec::new();
        collect_ytd(&root, &mut paths);
        paths.sort();
        // Sample evenly so the search stays cheap on installs without BC7.
        let step = (paths.len() / 16).max(1);
        for path in paths.iter().step_by(step) {
            let Ok(bytes) = std::fs::read(path) else {
                continue;
            };
            let Ok(image) = RageImage::decode(&bytes) else {
                continue;
            };
            let Ok(dictionary) = RageTextureDictionary::parse(&image) else {
                continue;
            };
            let Some(texture) = dictionary
                .textures
                .iter()
                .find(|texture| texture.format == texture_format::BC7)
            else {
                continue;
            };
            let rgba = texture.decode_rgba().expect("a BC7 texture decodes");
            assert_eq!(
                rgba.len(),
                texture.width as usize * texture.height as usize * 4
            );
            let first = &rgba[..4];
            assert!(
                rgba.as_chunks::<4>().0.iter().any(|texel| texel != first),
                "the decoded BC7 texture is uniform, which suggests a broken decode"
            );
            return;
        }
        eprintln!(
            "SKIP: no readable BC7 texture in the sampled local .ytd resources ({} files sampled)",
            paths.iter().step_by(step).count()
        );
    }

    /// The two ATI2 (BC5) textures in the local asset tree: a 4x4 ped map and
    /// a 256x256 vehicle normal map.
    const ATI2_ASSETS: &[(&str, &str, u16, u16)] = &[
        (
            "game/assets/extracted/player_zero_tex/models/cdimages/streamedpeds_players.rpf/player_zero/lowr_diff_024_a_whi.ytd",
            "lowr_diff_024_a_whi",
            4,
            4,
        ),
        (
            "game/assets/extracted/vehicles_loose/policeold2.ytd",
            "generic_leather2_n",
            256,
            256,
        ),
    ];

    #[test]
    fn real_ati2_textures_decode_two_channels() {
        let mut checked = 0usize;
        for (relative, expected_name, width, height) in ATI2_ASSETS {
            let Some(path) = repo_asset(relative) else {
                eprintln!("SKIP: ATI2 asset {relative} not present");
                continue;
            };
            let bytes = std::fs::read(&path).expect("read texture dictionary");
            let image = RageImage::decode(&bytes).expect("decode texture dictionary");
            let dictionary =
                RageTextureDictionary::parse(&image).expect("parse texture dictionary");
            let texture = dictionary
                .textures
                .iter()
                .find(|texture| texture.format == texture_format::ATI2 && texture.decode_rgba().is_some())
                .unwrap_or_else(|| panic!("{relative} no longer holds a decodable ATI2 texture"));
            let rgba = texture.decode_rgba().expect("ATI2 decodes");
            assert_eq!(texture.name.as_deref(), Some(*expected_name));
            assert_eq!((texture.width, texture.height), (*width, *height));
            assert_eq!(rgba.len(), *width as usize * *height as usize * 4);
            // BC5 carries red and green; blue is zero and alpha stays opaque.
            for (pixel, texel) in rgba.as_chunks::<4>().0.iter().enumerate() {
                assert_eq!((texel[2], texel[3]), (0, 255), "pixel {pixel}");
            }
            // A real texture is not one flat value.
            let first = [rgba[0], rgba[1]];
            assert!(
                rgba.as_chunks::<4>().0.iter().any(|texel| texel[..2] != first),
                "{relative} decodes uniformly, which suggests a broken decode"
            );
            checked += 1;
        }
        if checked == 0 {
            eprintln!("SKIP: no ATI2 texture asset present");
        }
    }
}
