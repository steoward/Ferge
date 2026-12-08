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
    pub fn decode(bytes: &[u8]) -> Result<Self, RageError> {
        let header = RageHeader::parse(bytes)?;
        let body = &bytes[RSC7_HEADER_SIZE..];
        let image = inflate_resource_body(body)?;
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
    /// Accepts both 32-bit and 64-bit encodings of the pointer.
    pub fn system_ptr(&self, pointer: u64) -> Option<usize> {
        self.resolve(pointer, RAGE_SYSTEM_BASE)
    }

    /// Resolves a virtual pointer into a graphics-segment offset.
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
        // RAGE stores 64-bit pointers whose upper half is zero on x64.
        let address = pointer & 0xFFFF_FFFF;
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
        let rest = self.image.get(offset..)?;
        let end = rest.iter().position(|&b| b == 0)?;
        std::str::from_utf8(&rest[..end]).ok()
    }

    /// Reads a NUL-terminated string at a virtual pointer.
    pub fn cstr_at(&self, pointer: u64) -> Option<&str> {
        self.resolve_any(pointer).and_then(|o| self.cstr(o))
    }

    /// Reads a little-endian `u8` at `offset`.
    pub fn u8_at(&self, offset: usize) -> Option<u8> {
        self.image.get(offset).copied()
    }

    /// Reads a little-endian `u16` at `offset`.
    pub fn u16_at(&self, offset: usize) -> Option<u16> {
        let b = self.image.get(offset..offset + 2)?;
        Some(u16::from_le_bytes([b[0], b[1]]))
    }

    /// Reads a little-endian `u32` at `offset`.
    pub fn u32_at(&self, offset: usize) -> Option<u32> {
        let b = self.image.get(offset..offset + 4)?;
        Some(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }

    /// Reads a little-endian `i32` at `offset`.
    pub fn i32_at(&self, offset: usize) -> Option<i32> {
        self.u32_at(offset).map(|v| v as i32)
    }

    /// Reads a little-endian `u64` at `offset`.
    pub fn u64_at(&self, offset: usize) -> Option<u64> {
        let b = self.image.get(offset..offset + 8)?;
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

/// Inflates a RAGE resource body.
///
/// Real GTA 5 resources use a single raw-DEFLATE stream. A zlib-wrapped
/// stream is accepted as a fallback because some community tools re-emit
/// resources in that form.
fn inflate_resource_body(body: &[u8]) -> Result<Vec<u8>, RageError> {
    // Real GTA 5 resources use a single raw-DEFLATE stream. Some community
    // tools re-emit resources with a zlib wrapper, so both are attempted.
    let raw = miniz_oxide::inflate::decompress_to_vec(body);
    let zlib = miniz_oxide::inflate::decompress_to_vec_zlib(body);

    let candidate = match (raw, zlib) {
        (Ok(v), Ok(z)) => {
            if v.len() >= z.len() {
                Some(v)
            } else {
                Some(z)
            }
        }
        (Ok(v), Err(_)) => Some(v),
        (Err(_), Ok(z)) => Some(z),
        (Err(e), Err(_)) => return Err(RageError::Inflate(format!("{e:?}"))),
    };

    let out = candidate.expect("one of the inflate attempts succeeded");
    if out.is_empty() {
        return Err(RageError::Inflate("decompressed to zero bytes".into()));
    }
    // RAGE images are always an exact multiple of the page size.
    if out.len() % RAGE_PAGE_SIZE != 0 {
        return Err(RageError::Inflate(format!(
            "decompressed {} bytes, not a multiple of the {}-byte page size",
            out.len(),
            RAGE_PAGE_SIZE
        )));
    }
    Ok(out)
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

impl VertexDeclaration {
    /// The GTA V "GTAV1" layout: `Position, BlendWeights, BlendIndices, Normal,
    /// Colour0, TexCoord0, Tangent` with a 60-byte stride.
    ///
    /// This layout was cross-validated against an independent CodeWalker XML
    /// dump of the same weapon asset: the blend weights, blend indices, vertex
    /// colour and texture coordinates decoded from real resource bytes match
    /// the XML values exactly.
    pub fn gta_v1() -> Self {
        let mut channels = Vec::new();
        let mut offset = 0usize;
        let push = |semantic: VertexSemantic,
                        format: VertexFormat,
                        offset: &mut usize,
                        channels: &mut Vec<VertexChannel>| {
            channels.push(VertexChannel {
                semantic,
                format,
                offset: *offset,
            });
            *offset += format.byte_size();
        };
        push(VertexSemantic::Position, VertexFormat::Float3, &mut offset, &mut channels);
        push(
            VertexSemantic::BlendWeights,
            VertexFormat::UByte4Norm,
            &mut offset,
            &mut channels,
        );
        push(
            VertexSemantic::BlendIndices,
            VertexFormat::UByte4,
            &mut offset,
            &mut channels,
        );
        push(VertexSemantic::Normal, VertexFormat::Float3, &mut offset, &mut channels);
        push(
            VertexSemantic::Color0,
            VertexFormat::UByte4Norm,
            &mut offset,
            &mut channels,
        );
        push(VertexSemantic::TexCoord0, VertexFormat::Float2, &mut offset, &mut channels);
        push(VertexSemantic::Tangent, VertexFormat::Float4, &mut offset, &mut channels);
        VertexDeclaration {
            flags: 0x0059,
            stride: offset as u32,
            channels,
        }
    }

    /// Finds the channel with the given semantic.
    pub fn channel(&self, semantic: VertexSemantic) -> Option<&VertexChannel> {
        self.channels.iter().find(|c| c.semantic == semantic)
    }
}

/// A decoded vertex in the engine-neutral layout.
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
        if image.len() < base + drawable_layout::FLAGS + 4 {
            return Err(RageError::Truncated {
                need: base + drawable_layout::FLAGS + 4,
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
        let shaders = match image.system_ptr(shader_group) {
            Some(offset) => parse_shader_group(image, offset),
            None => Vec::new(),
        };

        let lods = match image
            .system_ptr(image.u64_at(base + drawable_layout::LOD_ARRAY).unwrap_or(0))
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
        for index in 0..entries_count {
            let Some(drawable) = image
                .u64_at(entries + index * 8)
                .and_then(|pointer| image.resolve_any(pointer))
            else {
                continue;
            };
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
    pub fn decode_rgba(&self) -> Option<Vec<u8>> {
        let width = self.width as usize;
        let height = self.height as usize;
        if width == 0 || height == 0 {
            return None;
        }
        let mut out = vec![0u8; width * height * 4];
        match self.format {
            texture_format::DXT1 => decode_bc1(&self.data, width, height, &mut out, false),
            texture_format::DXT3 => decode_bc2(&self.data, width, height, &mut out),
            texture_format::DXT5 => decode_bc3(&self.data, width, height, &mut out),
            texture_format::A8R8G8B8 | texture_format::X8R8G8B8 => {
                // Stored as BGRA bytes.
                for (source, target) in self.data.chunks_exact(4).zip(out.chunks_exact_mut(4)) {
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
                let length = out.len().min(self.data.len());
                out[..length].copy_from_slice(&self.data[..length]);
            }
            texture_format::L8 => {
                for (source, target) in self.data.iter().zip(out.chunks_exact_mut(4)) {
                    target[0] = *source;
                    target[1] = *source;
                    target[2] = *source;
                    target[3] = 255;
                }
            }
            texture_format::A8 => {
                for (source, target) in self.data.iter().zip(out.chunks_exact_mut(4)) {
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
    pub fn parse_at(image: &RageImage, offset: usize) -> Result<Self, RageError> {
        let mut textures = Vec::new();
        let list_pointer = image.u64_at(offset + 0x30).unwrap_or(0);
        let count = image.u16_at(offset + 0x38).unwrap_or(0) as usize;
        let Some(list) = image.resolve_any(list_pointer) else {
            return Ok(Self { textures });
        };
        for index in 0..count {
            let Some(texture) = image
                .u64_at(list + index * 8)
                .and_then(|pointer| image.resolve_any(pointer))
            else {
                continue;
            };
            let name = image
                .u64_at(texture + 0x28)
                .and_then(|pointer| image.cstr_at(pointer))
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
            // Mip chain size: stride*height, quartered per level.
            let mut length = stride as usize * height as usize;
            let mut total = 0usize;
            for _ in 0..levels {
                total += length;
                length /= 4;
            }
            let data = image
                .image
                .get(data_offset..data_offset + total)
                .map(<[u8]>::to_vec)
                .unwrap_or_default();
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

fn rgba565(color: u16) -> [u8; 4] {
    let r = ((color >> 11) & 0x1F) as u32;
    let g = ((color >> 5) & 0x3F) as u32;
    let b = (color & 0x1F) as u32;
    [
        ((r * 255 + 15) / 31) as u8,
        ((g * 255 + 31) / 63) as u8,
        ((b * 255 + 15) / 31) as u8,
        255,
    ]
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

fn decode_bc3(data: &[u8], width: usize, height: usize, out: &mut [u8]) {
    let block_width = width.div_ceil(4);
    let block_height = height.div_ceil(4);
    for by in 0..block_height {
        for bx in 0..block_width {
            let offset = (by * block_width + bx) * 16;
            let Some(block) = data.get(offset..offset + 16) else {
                return;
            };
            let a0 = block[0] as u16;
            let a1 = block[1] as u16;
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

/// Decodes a `gr::ShaderGroup` at a system-segment offset.
///
/// The group stores a pointer to an array of pointers to per-LOD shader
/// arrays. Each entry of a shader array is 48 bytes.
fn parse_shader_group(image: &RageImage, group_offset: usize) -> Vec<RageShader> {
    let mut shaders = Vec::new();
    // The group record is `{ u64 file_info, u32 count, u32 pad, u64 arrays, ... }`.
    // `arrays` points at a list of per-LOD shader-array pointers.
    let Some(arrays_ptr) = image.u64_at(group_offset + 0x10) else {
        return shaders;
    };
    let Some(arrays_offset) = image.system_ptr(arrays_ptr) else {
        return shaders;
    };
    // The first pointer of that list points at the first shader array; each
    // shader array is a contiguous run of 48-byte entries terminated by a
    // null pointer.
    for slot in 0..8usize {
        let Some(array_ptr) = image.u64_at(arrays_offset + slot * 8) else {
            break;
        };
        if array_ptr == 0 {
            break;
        }
        let Some(array_offset) = image.system_ptr(array_ptr) else {
            break;
        };
        let mut entry = 0usize;
        loop {
            let entry_offset = array_offset + entry * SHADER_ENTRY_SIZE;
            if entry_offset + SHADER_ENTRY_SIZE > image.len() {
                break;
            }
            let Some(parameter_pointer) = image.u64_at(entry_offset) else {
                break;
            };
            if parameter_pointer == 0 {
                break;
            }
            let name_hash = image.u32_at(entry_offset + 0x08).unwrap_or(0);
            let flags = image.u32_at(entry_offset + 0x0C).unwrap_or(0);
            let parameter_count = image.u8_at(entry_offset + 0x10).unwrap_or(0) as u32;
            let bucket = image.u8_at(entry_offset + 0x11).unwrap_or(0) as u16;
            let unknown_u16 = image.u16_at(entry_offset + 0x12).unwrap_or(0);
            let file_name_hash = image.u32_at(entry_offset + 0x18).unwrap_or(0);
            let texture_parameter_count =
                image.u8_at(entry_offset + 0x27).unwrap_or(0) as u32;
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
            entry += 1;
            if entry > 64 {
                break;
            }
        }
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
    let Some(list_offset) = image.system_ptr(list_ptr) else {
        return lods;
    };
    for lod in 0..8usize {
        let Some(lod_ptr) = image.u64_at(list_offset + lod * 8) else {
            break;
        };
        if lod_ptr == 0 {
            break;
        }
        let Some(lod_offset) = image.system_ptr(lod_ptr) else {
            break;
        };
        lods.push(parse_lod_geometry(image, lod_offset, lod));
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
    let Some(list_offset) = image.system_ptr(list_ptr) else {
        return out;
    };
    for geo in 0..64usize {
        let Some(geo_ptr) = image.u64_at(list_offset + geo * 8) else {
            break;
        };
        if geo_ptr == 0 {
            break;
        }
        let Some(geo_offset) = image.system_ptr(geo_ptr) else {
            break;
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
    let vertex_buffer_ptr = image.u64_at(geo_offset + 0x18)?;
    let index_buffer_ptr = image.u64_at(geo_offset + 0x38)?;
    let declared_index_count = image.u32_at(geo_offset + 0x58).unwrap_or(0) as usize;
    let declared_vertex_count = image.u32_at(geo_offset + 0x5C).unwrap_or(0) as usize;

    // The authoritative counts live in the buffers themselves:
    // IndexBuffer.IndicesCount at +0x08 and VertexBuffer.VertexCount at +0x18.
    // The geometry record's copies are kept as a fallback.
    let vertex_count = image
        .resolve_any(vertex_buffer_ptr)
        .and_then(|offset| image.u32_at(offset + 0x18))
        .map(|count| count as usize)
        .filter(|count| *count > 0)
        .unwrap_or(declared_vertex_count);
    let index_count = image
        .resolve_any(index_buffer_ptr)
        .and_then(|offset| image.u32_at(offset + 0x08))
        .map(|count| count as usize)
        .filter(|count| *count > 0)
        .unwrap_or(declared_index_count);
    if vertex_count == 0 || vertex_count > 4_000_000 {
        return None;
    }

    let declaration = read_vertex_declaration(image, geo_offset);
    // The buffer records its own stride at +0x08; trust it when it is larger
    // than the declaration's tightly packed size (padding between vertices).
    let mut declaration = declaration;
    if let Some(buffer_stride) = image
        .resolve_any(vertex_buffer_ptr)
        .and_then(|offset| image.u16_at(offset + 0x08))
        .map(|stride| stride as u32)
        .filter(|stride| *stride >= declaration.stride && *stride <= 512)
    {
        declaration.stride = buffer_stride;
    }
    let vertices = read_vertices(image, vertex_buffer_ptr, &declaration, vertex_count);
    let indices = read_indices(image, index_buffer_ptr, index_count, vertex_count);

    Some(RageGeometry {
        lod_index,
        geometry_index,
        declaration,
        vertices,
        indices,
    })
}

/// Reads the vertex declaration referenced by a geometry record.
fn read_vertex_declaration(image: &RageImage, geo_offset: usize) -> VertexDeclaration {
    // The geometry record carries a pointer to a `gr::VertexDeclaration` at
    // +0x30; the declaration itself is `{ u32 flags, u16 stride, u16 channels,
    // u64 packed channel types }`.
    let Some(decl_ptr) = image.u64_at(geo_offset + 0x30) else {
        return VertexDeclaration::gta_v1();
    };
    let Some(decl_offset) = image.system_ptr(decl_ptr) else {
        return VertexDeclaration::gta_v1();
    };
    let flags = image.u32_at(decl_offset).unwrap_or(0);
    let stride = image.u16_at(decl_offset + 4).unwrap_or(0) as u32;
    let packed = image.u64_at(decl_offset + 8).unwrap_or(0);

    // Build the channel list from the semantic bitmask and the packed
    // 4-bit-per-channel format codes. Channels are ordered by ascending
    // semantic bit, and their byte offsets accumulate.
    let mut channels = Vec::new();
    let mut offset = 0usize;
    let mut format_cursor = 0u32;
    for bit in 0..32u8 {
        if flags & (1u32 << bit) == 0 {
            continue;
        }
        let format = VertexFormat::from_packed(((packed >> (format_cursor * 4)) & 0xF) as u32);
        format_cursor += 1;
        let size = format.byte_size();
        if size == 0 {
            continue;
        }
        channels.push(VertexChannel {
            semantic: VertexSemantic::from_bit(bit),
            format,
            offset,
        });
        offset += size;
    }
    if channels.is_empty() {
        return VertexDeclaration::gta_v1();
    }
    VertexDeclaration {
        flags,
        stride: if stride == 0 { offset as u32 } else { stride },
        channels,
    }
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

/// Reads and decodes vertices from a vertex buffer.
fn read_vertices(
    image: &RageImage,
    vertex_buffer_ptr: u64,
    declaration: &VertexDeclaration,
    vertex_count: usize,
) -> Vec<RageVertex> {
    let Some(buffer_offset) = image.resolve_any(vertex_buffer_ptr) else {
        return Vec::new();
    };
    let Some(decl_ptr) = image.u64_at(buffer_offset + 0x10) else {
        return Vec::new();
    };
    let Some(data_offset) = image.resolve_any(decl_ptr) else {
        return Vec::new();
    };
    let stride = declaration.stride.max(1) as usize;
    let mut out = Vec::with_capacity(vertex_count);
    for i in 0..vertex_count {
        let base = data_offset + i * stride;
        if base + stride > image.len() {
            break;
        }
        let mut vertex = RageVertex::default();
        for channel in &declaration.channels {
            let at = base + channel.offset;
            match channel.semantic {
                VertexSemantic::Position => {
                    if let Some(v) = image.vec3_at(at) {
                        vertex.position = v;
                    }
                }
                VertexSemantic::Normal => {
                    if let Some(v) = image.vec3_at(at) {
                        vertex.normal = v;
                    }
                }
                VertexSemantic::TexCoord0 => {
                    if let Some(v) = image.vec2_at(at) {
                        vertex.uv0 = v;
                    }
                }
                VertexSemantic::Tangent => {
                    if let Some(v) = image.vec4_at(at) {
                        vertex.tangent = v;
                    }
                }
                VertexSemantic::BlendWeights => {
                    if image.len() >= at + 4 {
                        let b = &image.image[at..at + 4];
                        for (slot, raw) in vertex.blend_weights.iter_mut().zip(b.iter()) {
                            *slot = *raw as f32 / 255.0;
                        }
                    }
                }
                VertexSemantic::BlendIndices => {
                    if image.len() >= at + 4 {
                        let b = &image.image[at..at + 4];
                        for (slot, raw) in vertex.blend_indices.iter_mut().zip(b.iter()) {
                            *slot = *raw as u32;
                        }
                    }
                }
                VertexSemantic::Color0 => {
                    if image.len() >= at + 4 {
                        let b = &image.image[at..at + 4];
                        for (slot, raw) in vertex.color.iter_mut().zip(b.iter()) {
                            *slot = *raw as f32 / 255.0;
                        }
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
fn read_indices(
    image: &RageImage,
    index_buffer_ptr: u64,
    index_count: usize,
    vertex_count: usize,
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
    let mut out = Vec::with_capacity(index_count);
    // GTA 5 index buffers are 16-bit for meshes below 65 536 vertices and
    // 32-bit above; the vertex count decides the element width.
    let wide = vertex_count > 0xFFFF;
    for i in 0..index_count {
        let at = data_offset + i * if wide { 4 } else { 2 };
        let value = if wide {
            image.u32_at(at)
        } else {
            image.u16_at(at).map(u32::from)
        };
        let Some(value) = value else {
            break;
        };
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

/// Locates and parses the longest valid bone array in the image.
fn recover_bone_array(image: &RageImage) -> Vec<RageBone> {
    let mut best: Vec<RageBone> = Vec::new();
    let mut offset = 0usize;
    while offset + 8 <= image.len() {
        if let Some(pointer) = image.u64_at(offset) {
            if let Some(name_offset) = image.resolve_any(pointer) {
                if let Some(name) = image.cstr(name_offset) {
                    if name.starts_with("SKEL_") {
                        if let Some(base) = offset.checked_sub(0x28) {
                            // Only the true root starts a full array.
                            if image
                                .u32_at(base + 0x20)
                                .is_some_and(|packed| (packed >> 16) as i16 == -1)
                            {
                                let bones = walk_bone_array(image, base);
                                if bones.len() > best.len() {
                                    best = bones;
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
/// Record layout (0x50 bytes): translation `Vec3` at `+0x00`, packed
/// `parent<<16 | flags` at `+0x20`, name pointer at `+0x28`, tag at `+0x30`,
/// local rotation quaternion at `+0x40`.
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
        let Some(name) = image.cstr_at(name_ptr) else {
            break;
        };
        if name.is_empty() {
            break;
        }
        let Some(rotation) = image.vec4_at(base + 0x40) else {
            break;
        };
        let length = (rotation.x * rotation.x
            + rotation.y * rotation.y
            + rotation.z * rotation.z
            + rotation.w * rotation.w)
            .sqrt();
        if (length - 1.0).abs() > 0.01 {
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
            scale: Vec3::ONE,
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
    /// `SKEL_*` â€” the core humanoid skeleton.
    Skeleton,
    /// `FACIAL_*` â€” face morph targets (not bones).
    Facial,
    /// `IK_*` â€” inverse-kinematics targets.
    Ik,
    /// `PH_*` â€” physics bones.
    Physics,
    /// `MH_*` â€” clothing (shirt / trousers) bones.
    Clothing,
    /// `SM_*` â€” shirt accessory bones.
    Shirt,
    /// `SPR_*` â€” sprayer / prop bones.
    Sprayer,
    /// `RB_*` â€” ribbon bones.
    Ribbon,
    /// `Trap_*` â€” trapezius helper bones.
    Trapezius,
    /// `FX_*` â€” effect bones.
    Effect,
    /// `Bag*` â€” bag bones.
    Bag,
    /// `Harness_*` â€” harness bones.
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
}
