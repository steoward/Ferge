//! Legacy RSC7 container & GTA 5 3D model (`.ydr`) parser.
//!
//! # Legacy status
//!
//! This module is the **legacy** RSC7 reader. The corrected reader lives in
//! [`crate::rage`] ([`crate::rage::RageImage`], [`crate::rage::RageDrawable`],
//! [`crate::rage::RageGeometry`]): it treats the decompressed resource as one
//! flat, page-aligned image and is what the real-asset tests exercise
//! (`tests/rage_real_assets.rs`). Real `.ydr` / `.ydd` / `.yft` / `.ytd`
//! parsing must use `rage.rs`, not this module.
//!
//! What is legacy here:
//! - [`Rsc7Drawable::from_bytes`] / [`Rsc7Drawable::from_decompressed_segments`]
//!   and [`split_segments`] implement a two-segment (system / graphics) memory
//!   model that does not describe real GTA V resources.
//! - [`Rsc7VirtualAllocation::decode`]'s page-allocation interpretation is
//!   unverified against real-file sizes; `rage.rs` deliberately stores the two
//!   flag words without interpreting them.
//! - The drawable, LOD, geometry and shader record offsets are a legacy
//!   approximation of the layouts established in `rage.rs`.
//!
//! What it still serves:
//! - [`Rsc7ArchiveExtractor`] for `.ydr` entries inside RPF archives.
//! - [`create_synthetic_rsc7_drawable`] and the synthetic cube / car /
//!   pyramid mesh generators used by the engine demo and integration tests.
//! - [`decompress_rsc7`] and [`split_segments`], still called by `crate::gta`
//!   and `tests/gta_extract.rs`.
//! - The geometry helpers ([`Rsc7Geometry::to_vertex_buffer`],
//!   [`Rsc7Geometry::to_indices`]) used by the rendering pipeline tests.
//!
//! Do not add new real-asset parsing here: extend `rage.rs` instead. Synthetic
//! generation and the legacy pipeline stay supported so existing callers keep
//! working.
//!
//! Clean-room note: the module operates purely on open binary specifications
//! for software interoperability, contains no proprietary assets or
//! reverse-engineered Rockstar source code, and is testable with 100%
//! synthetic assets and no game files.

use std::collections::HashSet;
use std::io::{Read, Seek};
use ow_math::{Vec2, Vec3, Vec4};
use crate::rpf::{RpfArchive, RpfEntry};

/// Standard little-endian 32-bit RSC7 Magic identifier (`RSC7` in ASCII: 0x37435352).
pub const RSC7_MAGIC: u32 = 0x37435352;

/// Alternative little-endian 32-bit RSC7 Magic identifier (`RSC\x07`: 0x07435352).
pub const RSC7_ALT_MAGIC: u32 = 0x07435352;

/// Resource type version for standalone 3D Model Drawables (`.ydr`).
pub const RSC7_VERSION_DRAWABLE: u32 = 165;

/// Resource type version for Drawable Dictionaries (`.ydd`).
pub const RSC7_VERSION_DRAWABLE_DICT: u32 = 165;

/// Resource type version for Fragments / destructible models (`.yft`).
pub const RSC7_VERSION_FRAGMENT: u32 = 162;

/// Resource type version for Texture Dictionaries (`.ytd`).
pub const RSC7_VERSION_TEXTURE_DICT: u32 = 13;

/// Resource type version for Static Collision Bounds (`.ybn`).
pub const RSC7_VERSION_BOUNDS: u32 = 43;

/// Base virtual memory address for System (CPU metadata) segment.
pub const RSC7_SYSTEM_BASE: u32 = 0x5000_0000;

/// Base virtual memory address for Graphics (GPU vertex/index buffers) segment.
pub const RSC7_GRAPHICS_BASE: u32 = 0x6000_0000;

/// Size of the standard RSC7 container header in bytes.
pub const RSC7_HEADER_SIZE: usize = 16;

/// Minimum virtual memory page size baseline in RAGE engine (512 bytes).
pub const RSC7_BASE_PAGE_SIZE: usize = 512;

/// Errors occurring during RSC7 container decoding or 3D drawable parsing.
#[derive(Debug)]
pub enum Rsc7Error {
    Io(std::io::Error),
    InvalidMagic(u32),
    UnsupportedVersion(u32),
    DecompressionFailed(String),
    BufferTooSmall { required: usize, actual: usize },
    /// Retained geometry bytes for one drawable exceeded the output budget.
    ///
    /// Duplicate geometry pointers are deduplicated, but distinct pointers can
    /// still legally alias the same graphics bytes; the budget bounds the total
    /// copied output so a small input cannot amplify into multi-GiB of `Vec`s.
    GeometryOutputBudgetExceeded { requested: usize, remaining: usize },
    InvalidPointer { address: u32, segment: &'static str },
    CorruptedData(String),
    NotFound(String),
}

impl From<std::io::Error> for Rsc7Error {
    fn from(err: std::io::Error) -> Self {
        Rsc7Error::Io(err)
    }
}

impl From<crate::rpf::RpfError> for Rsc7Error {
    fn from(err: crate::rpf::RpfError) -> Self {
        Rsc7Error::CorruptedData(format!("RPF archive error: {}", err))
    }
}

impl std::fmt::Display for Rsc7Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Rsc7Error::Io(e) => write!(f, "RSC7 IO error: {}", e),
            Rsc7Error::InvalidMagic(m) => write!(f, "Invalid RSC7 magic: 0x{:08X} (expected RSC7)", m),
            Rsc7Error::UnsupportedVersion(v) => write!(f, "Unsupported RSC7 resource version: {}", v),
            Rsc7Error::DecompressionFailed(msg) => write!(f, "RSC7 decompression failed: {}", msg),
            Rsc7Error::BufferTooSmall { required, actual } => {
                write!(f, "Buffer too small: required {} bytes, got {}", required, actual)
            }
            Rsc7Error::GeometryOutputBudgetExceeded { requested, remaining } => {
                write!(
                    f,
                    "RSC7 geometry output budget exceeded: requested {} bytes, {} remaining",
                    requested, remaining
                )
            }
            Rsc7Error::InvalidPointer { address, segment } => {
                write!(f, "Invalid virtual pointer 0x{:08X} for segment '{}'", address, segment)
            }
            Rsc7Error::CorruptedData(msg) => write!(f, "Corrupted RSC7 structure: {}", msg),
            Rsc7Error::NotFound(item) => write!(f, "RSC7 item not found: {}", item),
        }
    }
}

impl std::error::Error for Rsc7Error {}

/// Standard 16-byte header prepending every RSC7 compiled resource file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rsc7Header {
    pub magic: u32,
    pub version: u32,
    pub system_flags: u32,
    pub graphics_flags: u32,
}

impl Rsc7Header {
    /// Parses an RSC7 header from a 16-byte buffer slice.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, Rsc7Error> {
        if bytes.len() < RSC7_HEADER_SIZE {
            return Err(Rsc7Error::BufferTooSmall {
                required: RSC7_HEADER_SIZE,
                actual: bytes.len(),
            });
        }

        let magic = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
        if !Self::is_valid_magic(magic) {
            return Err(Rsc7Error::InvalidMagic(magic));
        }

        let version = u32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]);
        let system_flags = u32::from_le_bytes([bytes[8], bytes[9], bytes[10], bytes[11]]);
        let graphics_flags = u32::from_le_bytes([bytes[12], bytes[13], bytes[14], bytes[15]]);

        Ok(Self {
            magic,
            version,
            system_flags,
            graphics_flags,
        })
    }

    /// Serializes the header into its 16-byte binary representation.
    #[inline]
    pub fn to_bytes(&self) -> [u8; 16] {
        let mut buf = [0u8; 16];
        buf[0..4].copy_from_slice(&self.magic.to_le_bytes());
        buf[4..8].copy_from_slice(&self.version.to_le_bytes());
        buf[8..12].copy_from_slice(&self.system_flags.to_le_bytes());
        buf[12..16].copy_from_slice(&self.graphics_flags.to_le_bytes());
        buf
    }

    /// Checks if a 32-bit magic matches known RSC7 identifiers.
    #[inline]
    pub fn is_valid_magic(magic: u32) -> bool {
        magic == RSC7_MAGIC || magic == RSC7_ALT_MAGIC
    }

    /// Decodes the virtual memory page allocation for the CPU / system segment.
    #[inline]
    pub fn system_allocation(&self) -> Rsc7VirtualAllocation {
        Rsc7VirtualAllocation::decode(self.system_flags)
    }

    /// Decodes the virtual memory page allocation for the GPU / graphics segment.
    #[inline]
    pub fn graphics_allocation(&self) -> Rsc7VirtualAllocation {
        Rsc7VirtualAllocation::decode(self.graphics_flags)
    }
}

/// Decoded virtual memory page allocation metrics from an RSC7 flag dword.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rsc7VirtualAllocation {
    pub raw_flags: u32,
    pub base_shift: u32,
    pub base_page_size: usize,
    pub page_count: usize,
    pub total_size: usize,
}

impl Rsc7VirtualAllocation {
    /// Decodes an RSC7 flag word into its virtual page dimensions and total size.
    ///
    /// **Legacy interpretation.** This page math is used only by the legacy
    /// split-segment parser and has not been verified against real resource
    /// sizes; [`crate::rage`] stores the flag words without interpreting them.
    pub fn decode(flags: u32) -> Self {
        let base_shift = flags & 0x0F;
        let base_page_size = RSC7_BASE_PAGE_SIZE << base_shift.min(15);

        // Bit-weighted page count accumulation across allocation tiers
        let mut total_size = 0usize;
        let mut page_count = 0usize;

        // Base pages encoded in bits 17..28
        let base_pages = ((flags >> 17) & 0x7FF) as usize;
        if base_pages > 0 {
            page_count += base_pages;
            total_size += base_pages * base_page_size;
        }

        // Multi-tier exponential chunk sizes (bits 4..16 and upper bits)
        for bit in 4..17 {
            if (flags & (1 << bit)) != 0 {
                let weight = 1 << (bit - 4);
                let chunk_size = base_page_size * weight;
                page_count += weight;
                total_size += chunk_size;
            }
        }

        // If no explicit page bits are set (e.g. minimal or synthetic allocations), default to 1 page
        if total_size == 0 {
            page_count = 1;
            total_size = base_page_size;
        }

        Self {
            raw_flags: flags,
            base_shift,
            base_page_size,
            page_count,
            total_size,
        }
    }

    /// Encodes a base shift and page count into an RSC7 compliant flag word.
    ///
    /// The page field is 11 bits wide, so `page_count` is clamped to
    /// `1..=0x7FF` instead of wrapping (a wrapped count of 2048 used to encode
    /// as zero pages and decode back as a single page).
    pub fn encode(base_shift: u32, page_count: usize) -> u32 {
        let shift = base_shift & 0x0F;
        let pages = page_count.clamp(1, 0x7FF) as u32;
        shift | (pages << 17)
    }
}

/// 3D rendering primitive topology.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rsc7PrimitiveType {
    Points = 0,
    Lines = 1,
    LineStrip = 2,
    Triangles = 3,
    TriangleStrip = 4,
    TriangleFan = 5,
}

impl Rsc7PrimitiveType {
    pub fn from_u32(val: u32) -> Self {
        match val {
            0 => Rsc7PrimitiveType::Points,
            1 => Rsc7PrimitiveType::Lines,
            2 => Rsc7PrimitiveType::LineStrip,
            4 => Rsc7PrimitiveType::TriangleStrip,
            5 => Rsc7PrimitiveType::TriangleFan,
            _ => Rsc7PrimitiveType::Triangles,
        }
    }
}

/// Semantic identity of a vertex attribute channel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rsc7VertexChannelSemantic {
    Position,
    BlendWeights,
    BlendIndices,
    Normal,
    Color0,
    Color1,
    TexCoord0,
    TexCoord1,
    Tangent,
    Other(u8),
}

impl Rsc7VertexChannelSemantic {
    pub fn from_bit(bit: u8) -> Self {
        match bit {
            0 => Rsc7VertexChannelSemantic::Position,
            1 => Rsc7VertexChannelSemantic::BlendWeights,
            2 => Rsc7VertexChannelSemantic::BlendIndices,
            3 => Rsc7VertexChannelSemantic::Normal,
            4 => Rsc7VertexChannelSemantic::Color0,
            5 => Rsc7VertexChannelSemantic::Color1,
            6 => Rsc7VertexChannelSemantic::TexCoord0,
            7 => Rsc7VertexChannelSemantic::TexCoord1,
            14 => Rsc7VertexChannelSemantic::Tangent,
            other => Rsc7VertexChannelSemantic::Other(other),
        }
    }
}

/// Binary data type and packing of a vertex channel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rsc7VertexChannelType {
    Float1,
    Float2,
    Float3,
    Float4,
    UByte4,
    UByte4Norm,
    Short2,
    Short4,
    Half2,
    Half4,
    /// Legacy-only variant: no packed code produces it any more.
    ///
    /// Packed code 10 is [`Rsc7VertexChannelType::Short2`], matching
    /// `rage.rs`. This variant is retained for source compatibility with
    /// older callers.
    Dec4,
    Unknown(u8),
}

impl Rsc7VertexChannelType {
    pub fn from_code(code: u8) -> Self {
        match code {
            0 => Rsc7VertexChannelType::Float1,
            1 => Rsc7VertexChannelType::Half2,
            2 => Rsc7VertexChannelType::Float2,
            3 => Rsc7VertexChannelType::Half4,
            4 => Rsc7VertexChannelType::Float3,
            5 => Rsc7VertexChannelType::Float2, // Alternate Float2
            6 => Rsc7VertexChannelType::Float3,
            7 => Rsc7VertexChannelType::Float4,
            8 => Rsc7VertexChannelType::UByte4,
            9 => Rsc7VertexChannelType::UByte4Norm,
            // Matches rage.rs: packed code 10 is Short2, not Dec4.
            10 => Rsc7VertexChannelType::Short2,
            other => Rsc7VertexChannelType::Unknown(other),
        }
    }

    /// Size in bytes occupied by this component type in memory.
    ///
    /// Unknown formats occupy no bytes, matching
    /// [`crate::rage::VertexFormat::byte_size`]; callers must skip them
    /// rather than advancing a layout cursor by a guessed size.
    pub fn byte_size(&self) -> usize {
        match self {
            Rsc7VertexChannelType::Float1 => 4,
            Rsc7VertexChannelType::Float2 => 8,
            Rsc7VertexChannelType::Float3 => 12,
            Rsc7VertexChannelType::Float4 => 16,
            Rsc7VertexChannelType::UByte4 => 4,
            Rsc7VertexChannelType::UByte4Norm => 4,
            Rsc7VertexChannelType::Short2 => 4,
            Rsc7VertexChannelType::Short4 => 8,
            Rsc7VertexChannelType::Half2 => 4,
            Rsc7VertexChannelType::Half4 => 8,
            Rsc7VertexChannelType::Dec4 => 4,
            Rsc7VertexChannelType::Unknown(_) => 0,
        }
    }
}

/// Channel metadata entry within a vertex declaration.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rsc7VertexChannel {
    pub semantic: Rsc7VertexChannelSemantic,
    pub channel_type: Rsc7VertexChannelType,
    pub offset: usize,
}

/// Vertex Declaration defining layout, stride, and component channels.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rsc7VertexDeclaration {
    pub channel_flags: u32,
    pub stride: u32,
    pub channels: Vec<Rsc7VertexChannel>,
}

impl Rsc7VertexDeclaration {
    /// Creates a standard P-N-UV0-C0 declaration with 36-byte stride (Float3 Pos, Float3 Normal, UByte4 Color, Float2 UV0).
    pub fn standard_p_n_c_uv() -> Self {
        let channels = vec![
            Rsc7VertexChannel {
                semantic: Rsc7VertexChannelSemantic::Position,
                channel_type: Rsc7VertexChannelType::Float3,
                offset: 0,
            },
            Rsc7VertexChannel {
                semantic: Rsc7VertexChannelSemantic::Normal,
                channel_type: Rsc7VertexChannelType::Float3,
                offset: 12,
            },
            Rsc7VertexChannel {
                semantic: Rsc7VertexChannelSemantic::Color0,
                channel_type: Rsc7VertexChannelType::UByte4Norm,
                offset: 24,
            },
            Rsc7VertexChannel {
                semantic: Rsc7VertexChannelSemantic::TexCoord0,
                channel_type: Rsc7VertexChannelType::Float2,
                offset: 28,
            },
        ];

        Self {
            channel_flags: (1 << 0) | (1 << 3) | (1 << 4) | (1 << 6), // 0x0059
            stride: 36,
            channels,
        }
    }

    /// Finds a channel by its semantic.
    pub fn find_channel(&self, semantic: Rsc7VertexChannelSemantic) -> Option<&Rsc7VertexChannel> {
        self.channels.iter().find(|c| c.semantic == semantic)
    }
}

/// Standardized 3D vertex attribute tuple.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rsc7Vertex {
    pub position: Vec3,
    pub normal: Vec3,
    pub uv0: Vec2,
    pub color: Vec4,
}

impl Default for Rsc7Vertex {
    fn default() -> Self {
        Self {
            position: Vec3::ZERO,
            normal: Vec3::new(0.0, 1.0, 0.0),
            uv0: Vec2::ZERO,
            color: Vec4::new(1.0, 1.0, 1.0, 1.0),
        }
    }
}

/// Low-level 3D Mesh Geometry containing raw vertex and index buffers.
#[derive(Debug, Clone)]
pub struct Rsc7Geometry {
    pub vertex_count: u32,
    pub index_count: u32,
    pub vertex_stride: u32,
    pub vertex_buffer_raw: Vec<u8>,
    pub index_buffer_raw: Vec<u8>,
    pub primitive_type: Rsc7PrimitiveType,
    pub vertex_declaration: Rsc7VertexDeclaration,
}

/// Synonym alias for `Rsc7Geometry` matching engine terminology.
pub type Rsc7Mesh = Rsc7Geometry;

impl Rsc7Geometry {
    /// Extracts standardized `Rsc7Vertex` array from raw vertex buffer bytes.
    pub fn to_vertex_buffer(&self) -> Vec<Rsc7Vertex> {
        let stride = self.vertex_stride as usize;
        if stride == 0 {
            return Vec::new();
        }

        // `vertex_count` and `vertex_stride` are public fields: reserve and
        // read only what the buffer can actually hold instead of trusting a
        // claimed count (u32::MAX vertices would reserve ~160 GiB).
        let addressable = self.vertex_buffer_raw.len() / stride;
        let requested = (self.vertex_count as usize).min(addressable);

        let mut vertices = Vec::with_capacity(requested);

        let pos_ch = self.vertex_declaration.find_channel(Rsc7VertexChannelSemantic::Position);
        let norm_ch = self.vertex_declaration.find_channel(Rsc7VertexChannelSemantic::Normal);
        let uv_ch = self.vertex_declaration.find_channel(Rsc7VertexChannelSemantic::TexCoord0);
        let col_ch = self.vertex_declaration.find_channel(Rsc7VertexChannelSemantic::Color0);

        for i in 0..requested {
            let offset = i * stride;
            let vdata = &self.vertex_buffer_raw[offset..offset + stride];

            // 1. Position
            let position = if let Some(ch) = pos_ch {
                read_vec3_channel(vdata, ch)
            } else {
                Vec3::ZERO
            };

            // 2. Normal
            let normal = if let Some(ch) = norm_ch {
                read_vec3_channel(vdata, ch)
            } else {
                Vec3::new(0.0, 1.0, 0.0)
            };

            // 3. UV0
            let uv0 = if let Some(ch) = uv_ch {
                read_vec2_channel(vdata, ch)
            } else {
                Vec2::ZERO
            };

            // 4. Color
            let color = if let Some(ch) = col_ch {
                read_vec4_channel(vdata, ch)
            } else {
                Vec4::new(1.0, 1.0, 1.0, 1.0)
            };

            vertices.push(Rsc7Vertex {
                position,
                normal,
                uv0,
                color,
            });
        }

        vertices
    }

    /// Extracts triangle indices from the index buffer, widened to `u32`.
    ///
    /// The buffer carries no element-width tag. An exact `index_count * 4`
    /// buffer is read as `u32` and an exact `index_count * 2` buffer as `u16`
    /// (the layout the legacy RSC7 parser produces). A padded buffer is only
    /// accepted in the width implied by the vertex count - the same accessor
    /// information [`crate::rage::RageGeometry`] uses - so meshes above
    /// 65 535 vertices read `u32` and smaller meshes read `u16`. Padding alone
    /// never promotes a `u16` buffer to `u32`; a buffer too short for the
    /// chosen width yields no indices.
    pub fn to_indices(&self) -> Vec<u32> {
        let count = self.index_count as usize;
        let len = self.index_buffer_raw.len();

        let width = match (count.checked_mul(4), count.checked_mul(2)) {
            (Some(wide), _) if len == wide => 4,
            (_, Some(narrow)) if len == narrow => 2,
            // Padded buffer: the vertex count decides the element width.
            (Some(wide), _) if self.vertex_count > 0xFFFF && len >= wide => 4,
            (_, Some(narrow)) if len >= narrow => 2,
            _ => return Vec::new(),
        };

        let mut indices = Vec::with_capacity(count);
        for i in 0..count {
            let off = i * width;
            let idx = if width == 4 {
                u32::from_le_bytes([
                    self.index_buffer_raw[off],
                    self.index_buffer_raw[off + 1],
                    self.index_buffer_raw[off + 2],
                    self.index_buffer_raw[off + 3],
                ])
            } else {
                u16::from_le_bytes([self.index_buffer_raw[off], self.index_buffer_raw[off + 1]]) as u32
            };
            indices.push(idx);
        }

        indices
    }
}

/// LOD model containing submesh geometries, bounding bounds, and rendering distance.
#[derive(Debug, Clone)]
pub struct Rsc7LodModel {
    pub submeshes: Vec<Rsc7Geometry>,
    pub bounding_box_min: Vec3,
    pub bounding_box_max: Vec3,
    pub rendering_distance: f32,
}

/// Material shader parameter metadata.
///
/// `name` is empty for entries read from the RAGE 48-byte `gr::Shader` record:
/// that record stores only a name hash (`hash`), matching `rage.rs`.
#[derive(Debug, Clone)]
pub struct Rsc7Shader {
    pub name: String,
    pub hash: u32,
    pub parameter_count: u16,
}

/// Shader group containing materials and texture dictionary link.
#[derive(Debug, Clone)]
pub struct Rsc7ShaderGroup {
    pub shaders: Vec<Rsc7Shader>,
    pub texture_dictionary_ptr: u64,
}

/// Complete 3D Model Drawable (`.ydr`) with bounding metrics and 4-tier LOD hierarchy.
#[derive(Debug, Clone)]
pub struct Rsc7Drawable {
    pub name: String,
    pub bounding_box_min: Vec3,
    pub bounding_box_max: Vec3,
    pub bounding_sphere_center: Vec3,
    pub bounding_sphere_radius: f32,
    pub shader_group: Option<Rsc7ShaderGroup>,
    pub lod_high: Option<Rsc7LodModel>,
    pub lod_medium: Option<Rsc7LodModel>,
    pub lod_low: Option<Rsc7LodModel>,
    pub lod_vlow: Option<Rsc7LodModel>,
}

impl Rsc7Drawable {
    /// Parses an RSC7 Drawable from a binary buffer (with or without 16-byte container header).
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, Rsc7Error> {
        if bytes.len() < RSC7_HEADER_SIZE {
            return Err(Rsc7Error::BufferTooSmall {
                required: RSC7_HEADER_SIZE,
                actual: bytes.len(),
            });
        }

        let magic = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
        if Rsc7Header::is_valid_magic(magic) {
            let (header, decompressed) = decompress_rsc7(bytes)?;
            let (sys, gfx) = split_segments(&decompressed, &header);
            Self::from_decompressed_segments(&header, sys, gfx)
        } else {
            // Raw decompressed payload or headerless stream fallback
            let default_header = Rsc7Header {
                magic: RSC7_MAGIC,
                version: RSC7_VERSION_DRAWABLE,
                system_flags: 0x00020000,
                graphics_flags: 0x20000000,
            };
            let mid = bytes.len() / 2;
            Self::from_decompressed_segments(&default_header, &bytes[..mid], &bytes[mid..])
        }
    }

    /// Parses a Drawable directly from resolved system and graphics segments.
    pub fn from_decompressed_segments(
        _header: &Rsc7Header,
        system_segment: &[u8],
        graphics_segment: &[u8],
    ) -> Result<Self, Rsc7Error> {
        if system_segment.len() < 0x70 {
            return Err(Rsc7Error::BufferTooSmall {
                required: 0x70,
                actual: system_segment.len(),
            });
        }

        let reader = Rsc7VirtualReader::new(system_segment, graphics_segment);

        // Read Bounding metrics from Drawable root (offset 0)
        let min_x = reader.read_f32_system(0x20)?;
        let min_y = reader.read_f32_system(0x24)?;
        let min_z = reader.read_f32_system(0x28)?;
        let bounding_box_min = Vec3::new(min_x, min_y, min_z);

        let max_x = reader.read_f32_system(0x30)?;
        let max_y = reader.read_f32_system(0x34)?;
        let max_z = reader.read_f32_system(0x38)?;
        let bounding_box_max = Vec3::new(max_x, max_y, max_z);

        let sc_x = reader.read_f32_system(0x40)?;
        let sc_y = reader.read_f32_system(0x44)?;
        let sc_z = reader.read_f32_system(0x48)?;
        let bounding_sphere_center = Vec3::new(sc_x, sc_y, sc_z);
        let bounding_sphere_radius = reader.read_f32_system(0x4C)?;

        // Read Name if string pointer is present
        let name_ptr = reader.read_u64_system(0x70).unwrap_or(0);
        let name = if name_ptr != 0 {
            reader.read_cstring(name_ptr).unwrap_or_else(|_| "unnamed".into())
        } else {
            "unnamed".into()
        };

        // Read ShaderGroup
        let shader_group_ptr = reader.read_u64_system(0x10).unwrap_or(0);
        let shader_group = if shader_group_ptr != 0 {
            parse_shader_group(&reader, shader_group_ptr).ok()
        } else {
            None
        };

        // Read 4-tier LOD Models: High (+0x50), Med (+0x58), Low (+0x60), VLow (+0x68).
        // One output budget spans every tier, so duplicate or aliasing geometry
        // pointers cannot multiply retained copies across the drawable. The
        // payload stays alive while geometry is copied out of it, so both share
        // the decode cap.
        let payload_bytes = system_segment.len().saturating_add(graphics_segment.len());
        let mut geometry_budget = geometry_output_budget(payload_bytes);
        let lod_high = parse_lod_tier(&reader, 0x50, bounding_box_min, bounding_box_max, &mut geometry_budget)?;
        let lod_med = parse_lod_tier(&reader, 0x58, bounding_box_min, bounding_box_max, &mut geometry_budget)?;
        let lod_low = parse_lod_tier(&reader, 0x60, bounding_box_min, bounding_box_max, &mut geometry_budget)?;
        let lod_vlow = parse_lod_tier(&reader, 0x68, bounding_box_min, bounding_box_max, &mut geometry_budget)?;

        Ok(Self {
            name,
            bounding_box_min,
            bounding_box_max,
            bounding_sphere_center,
            bounding_sphere_radius,
            shader_group,
            lod_high,
            lod_medium: lod_med,
            lod_low,
            lod_vlow,
        })
    }

    /// Returns the primary available LOD model (High -> Medium -> Low -> VLow).
    pub fn primary_lod(&self) -> Option<&Rsc7LodModel> {
        self.lod_high
            .as_ref()
            .or(self.lod_medium.as_ref())
            .or(self.lod_low.as_ref())
            .or(self.lod_vlow.as_ref())
    }

    /// Total submeshes across all LOD tiers.
    pub fn total_submeshes(&self) -> usize {
        let mut count = 0;
        if let Some(ref h) = self.lod_high { count += h.submeshes.len(); }
        if let Some(ref m) = self.lod_medium { count += m.submeshes.len(); }
        if let Some(ref l) = self.lod_low { count += l.submeshes.len(); }
        if let Some(ref v) = self.lod_vlow { count += v.submeshes.len(); }
        count
    }

    /// Total vertices in primary LOD.
    pub fn total_vertices(&self) -> usize {
        self.primary_lod()
            .map(|lod| lod.submeshes.iter().map(|m| m.vertex_count as usize).sum())
            .unwrap_or(0)
    }

    /// Total indices in primary LOD.
    pub fn total_indices(&self) -> usize {
        self.primary_lod()
            .map(|lod| lod.submeshes.iter().map(|m| m.index_count as usize).sum())
            .unwrap_or(0)
    }
}

/// Helper Virtual Address Space Reader for navigating RSC7 memory segments.
struct Rsc7VirtualReader<'a> {
    system: &'a [u8],
    graphics: &'a [u8],
}

impl<'a> Rsc7VirtualReader<'a> {
    fn new(system: &'a [u8], graphics: &'a [u8]) -> Self {
        Self { system, graphics }
    }

    fn read_f32_system(&self, offset: usize) -> Result<f32, Rsc7Error> {
        if offset + 4 > self.system.len() {
            return Err(Rsc7Error::BufferTooSmall { required: offset + 4, actual: self.system.len() });
        }
        Ok(f32::from_le_bytes([
            self.system[offset], self.system[offset + 1], self.system[offset + 2], self.system[offset + 3]
        ]))
    }

    fn read_u32_system(&self, offset: usize) -> Result<u32, Rsc7Error> {
        if offset + 4 > self.system.len() {
            return Err(Rsc7Error::BufferTooSmall { required: offset + 4, actual: self.system.len() });
        }
        Ok(u32::from_le_bytes([
            self.system[offset], self.system[offset + 1], self.system[offset + 2], self.system[offset + 3]
        ]))
    }

    fn read_u16_system(&self, offset: usize) -> Result<u16, Rsc7Error> {
        if offset + 2 > self.system.len() {
            return Err(Rsc7Error::BufferTooSmall { required: offset + 2, actual: self.system.len() });
        }
        Ok(u16::from_le_bytes([self.system[offset], self.system[offset + 1]]))
    }

    fn read_u8_system(&self, offset: usize) -> Result<u8, Rsc7Error> {
        if offset >= self.system.len() {
            return Err(Rsc7Error::BufferTooSmall { required: offset + 1, actual: self.system.len() });
        }
        Ok(self.system[offset])
    }

    fn read_u64_system(&self, offset: usize) -> Result<u64, Rsc7Error> {
        if offset + 8 > self.system.len() {
            return Err(Rsc7Error::BufferTooSmall { required: offset + 8, actual: self.system.len() });
        }
        Ok(u64::from_le_bytes([
            self.system[offset], self.system[offset + 1], self.system[offset + 2], self.system[offset + 3],
            self.system[offset + 4], self.system[offset + 5], self.system[offset + 6], self.system[offset + 7],
        ]))
    }

    fn resolve_system_offset(&self, virtual_ptr: u64) -> Result<usize, Rsc7Error> {
        let addr = (virtual_ptr & 0xFFFF_FFFF) as u32;
        if addr == 0 {
            return Err(Rsc7Error::InvalidPointer { address: 0, segment: "system" });
        }
        let offset = if (addr & 0xF000_0000) == RSC7_SYSTEM_BASE {
            (addr & 0x0FFF_FFFF) as usize
        } else {
            addr as usize
        };

        if offset >= self.system.len() {
            return Err(Rsc7Error::InvalidPointer { address: addr, segment: "system" });
        }
        Ok(offset)
    }

    fn resolve_graphics_slice(&self, virtual_ptr: u64, length: usize) -> Result<&'a [u8], Rsc7Error> {
        let addr = (virtual_ptr & 0xFFFF_FFFF) as u32;
        // A null pointer names no graphics allocation. Treating it as offset 0
        // silently handed out the start of the graphics segment as vertex or
        // index data.
        if addr == 0 {
            return Err(Rsc7Error::InvalidPointer { address: 0, segment: "graphics" });
        }
        let offset = if (addr & 0xF000_0000) == RSC7_GRAPHICS_BASE {
            (addr & 0x0FFF_FFFF) as usize
        } else {
            addr as usize
        };

        let end = offset
            .checked_add(length)
            .ok_or(Rsc7Error::InvalidPointer { address: addr, segment: "graphics" })?;
        if end > self.graphics.len() {
            return Err(Rsc7Error::InvalidPointer { address: addr, segment: "graphics" });
        }
        Ok(&self.graphics[offset..end])
    }

    fn read_cstring(&self, virtual_ptr: u64) -> Result<String, Rsc7Error> {
        let offset = self.resolve_system_offset(virtual_ptr)?;
        let sub = &self.system[offset..];
        let len = sub.iter().position(|&b| b == 0).unwrap_or(sub.len());
        Ok(String::from_utf8_lossy(&sub[..len]).to_string())
    }
}

/// Number of pointer-sized entries a declared count may actually address.
///
/// `geom_count` is read from the resource (untrusted u32). Walking it
/// unbounded meant a crafted count of `u32::MAX` spun ~4 billion times on a
/// segment that could hold only a handful of pointers.
fn bounded_entry_count(available: usize, offset: usize, declared: u32) -> usize {
    let addressable = available.saturating_sub(offset) / 8;
    (declared as usize).min(addressable)
}

/// Total bytes of geometry output one drawable decode may retain.
///
/// `bounded_entry_count` limits how many pointers are walked, not how much
/// memory the walk produces: every entry may legally point at the same (or an
/// aliasing) geometry, and `parse_geometry` copies each buffer with `to_vec`.
/// Deduplicating pointers is not enough because distinct pointers can still
/// address the same graphics bytes, so the copies are charged against this
/// budget (the same cap as decompression, which is ample for real assets).
///
/// The budget covers the whole output, not just the copied buffers: each
/// retained geometry's struct slot, its declaration channels and its dedup
/// entry are charged too, so a hostile count cannot allocate them without
/// limit when the graphics pointers resolve to nothing.
const RSC7_MAX_GEOMETRY_OUTPUT_BYTES: usize = RSC7_MAX_DECOMPRESSED_SIZE;

/// Geometry output budget left for a decode whose decompressed payload is
/// `payload_bytes` long.
///
/// The payload is still alive while geometry is copied out of it, so one
/// resource decode never owns more than [`RSC7_MAX_GEOMETRY_OUTPUT_BYTES`] in
/// total; an input that fills the cap leaves nothing for copies.
fn geometry_output_budget(payload_bytes: usize) -> usize {
    RSC7_MAX_GEOMETRY_OUTPUT_BYTES.saturating_sub(payload_bytes)
}

/// Bytes charged for one entry of a tier's geometry dedup set.
///
/// `HashSet<usize>` keeps one key plus a control byte per bucket at a 7/8 load
/// factor; 16 bytes covers that with headroom for table growth.
const RSC7_GEOMETRY_DEDUP_ENTRY_BYTES: usize = 16;

/// Retained metadata bytes of one parsed geometry, excluding its buffers.
///
/// A tier stores the geometry inline in a `Vec`, and its declaration owns a
/// heap channel list; both are charged so records that copy no graphics bytes
/// still consume the budget.
fn geometry_metadata_bytes(geom: &Rsc7Geometry) -> usize {
    std::mem::size_of::<Rsc7Geometry>()
        + geom.vertex_declaration.channels.capacity()
            * std::mem::size_of::<Rsc7VertexChannel>()
}

/// Charges `bytes` of decoded output against the remaining drawable budget.
fn charge_geometry_budget(budget: &mut usize, bytes: usize) -> Result<(), Rsc7Error> {
    if bytes > *budget {
        return Err(Rsc7Error::GeometryOutputBudgetExceeded {
            requested: bytes,
            remaining: *budget,
        });
    }
    *budget -= bytes;
    Ok(())
}

/// Stores one parsed geometry in a tier, charging its retained metadata first.
///
/// `reserve_exact(1)` keeps `capacity == len`, so the bytes charged for the
/// slot are the bytes actually retained; a doubling `Vec` would hold up to
/// twice the charge.
fn retain_submesh(
    submeshes: &mut Vec<Rsc7Geometry>,
    geom: Rsc7Geometry,
    output_budget: &mut usize,
) -> Result<(), Rsc7Error> {
    charge_geometry_budget(output_budget, geometry_metadata_bytes(&geom))?;
    if submeshes.len() == submeshes.capacity() {
        submeshes.reserve_exact(1);
    }
    submeshes.push(geom);
    Ok(())
}

/// Parses an LOD tier from a pointer offset on the Drawable struct.
///
/// Geometry pointers are deduplicated by their resolved system offset, and
/// every retained byte (copied buffers, geometry metadata and dedup entries)
/// is charged against `output_budget`, which is shared across all tiers of one
/// drawable. Exhausting it is a typed error rather than a silently truncated
/// mesh or an allocation blow-up.
fn parse_lod_tier(
    reader: &Rsc7VirtualReader,
    lod_ptr_offset: usize,
    default_min: Vec3,
    default_max: Vec3,
    output_budget: &mut usize,
) -> Result<Option<Rsc7LodModel>, Rsc7Error> {
    let ptr = reader.read_u64_system(lod_ptr_offset).unwrap_or(0);
    if ptr == 0 {
        return Ok(None);
    }

    let model_offset = match reader.resolve_system_offset(ptr) {
        Ok(off) => off,
        Err(_) => return Ok(None),
    };

    // If pointer points to an array of pointers:
    let geom_ptr = reader.read_u64_system(model_offset + 0x08).unwrap_or(0);
    let geom_count = reader.read_u32_system(model_offset + 0x10).unwrap_or(1);
    let render_dist = reader.read_f32_system(model_offset + 0x28).unwrap_or(100.0);

    let mut submeshes = Vec::new();
    // Deduplicate by resolved offset: two raw pointers that differ only in
    // their segment base still name the same geometry.
    let mut seen_geometry = HashSet::new();

    if geom_ptr != 0 {
        if let Ok(geom_list_off) = reader.resolve_system_offset(geom_ptr) {
            let entries = bounded_entry_count(reader.system.len(), geom_list_off, geom_count);
            for i in 0..entries {
                let entry_off = geom_list_off + (i * 8);
                let single_geom_ptr = reader.read_u64_system(entry_off).unwrap_or(0);
                let Ok(geom_offset) = reader.resolve_system_offset(single_geom_ptr) else {
                    continue;
                };
                if seen_geometry.contains(&geom_offset) {
                    continue;
                }
                // The dedup entry itself is retained for the tier, so it is
                // charged before it is inserted.
                charge_geometry_budget(output_budget, RSC7_GEOMETRY_DEDUP_ENTRY_BYTES)?;
                seen_geometry.insert(geom_offset);
                match parse_geometry_with_budget(reader, single_geom_ptr, output_budget) {
                    Ok(geom) => retain_submesh(&mut submeshes, geom, output_budget)?,
                    // A budget breach is a resource-level failure, not a
                    // malformed entry to skip.
                    Err(err @ Rsc7Error::GeometryOutputBudgetExceeded { .. }) => return Err(err),
                    Err(_) => {}
                }
            }
        }
    }

    // Direct fallback if geometries array was inlined directly
    if submeshes.is_empty() {
        match parse_geometry_with_budget(reader, ptr, output_budget) {
            Ok(geom) => retain_submesh(&mut submeshes, geom, output_budget)?,
            Err(err @ Rsc7Error::GeometryOutputBudgetExceeded { .. }) => return Err(err),
            Err(_) => {}
        }
    }

    if submeshes.is_empty() {
        return Ok(None);
    }

    Ok(Some(Rsc7LodModel {
        submeshes,
        bounding_box_min: default_min,
        bounding_box_max: default_max,
        rendering_distance: render_dist,
    }))
}

/// Parses an individual `Rsc7Geometry` structure with the default budget.
///
/// Test-only convenience wrapper; production paths thread a shared budget.
#[cfg(test)]
fn parse_geometry(reader: &Rsc7VirtualReader, geom_ptr: u64) -> Result<Rsc7Geometry, Rsc7Error> {
    let mut budget = RSC7_MAX_GEOMETRY_OUTPUT_BYTES;
    parse_geometry_with_budget(reader, geom_ptr, &mut budget)
}

/// Parses an individual `Rsc7Geometry` structure, charging copied buffer bytes
/// against `output_budget` before allocating them.
fn parse_geometry_with_budget(
    reader: &Rsc7VirtualReader,
    geom_ptr: u64,
    output_budget: &mut usize,
) -> Result<Rsc7Geometry, Rsc7Error> {
    let geom_offset = reader.resolve_system_offset(geom_ptr)?;

    let vb_ptr = reader.read_u64_system(geom_offset + 0x18).unwrap_or(0);
    let ib_ptr = reader.read_u64_system(geom_offset + 0x38).unwrap_or(0);
    let indices_count = reader.read_u32_system(geom_offset + 0x58).unwrap_or(0);
    let vertices_count = reader.read_u16_system(geom_offset + 0x60).unwrap_or(0) as u32;

    // Parse VertexBuffer
    let vb_off = reader.resolve_system_offset(vb_ptr)?;
    let stride = reader.read_u16_system(vb_off + 0x08).unwrap_or(36) as u32;
    let vb_data_ptr = reader.read_u64_system(vb_off + 0x10).unwrap_or(0);
    let vb_decl_ptr = reader.read_u64_system(vb_off + 0x30).unwrap_or(0);

    // Counts and strides come from the resource: compute the byte lengths in
    // usize with saturation so a hostile count cannot overflow.
    let vertex_bytes = (vertices_count as usize).saturating_mul(stride as usize);
    let vertex_raw_bytes = match reader.resolve_graphics_slice(vb_data_ptr, vertex_bytes) {
        Ok(slice) => {
            charge_geometry_budget(output_budget, slice.len())?;
            slice.to_vec()
        }
        Err(_) => Vec::new(),
    };

    // Parse IndexBuffer
    let ib_off = reader.resolve_system_offset(ib_ptr)?;
    let ib_data_ptr = reader.read_u64_system(ib_off + 0x10).unwrap_or(0);
    let index_bytes = (indices_count as usize).saturating_mul(2);
    let index_raw_bytes = match reader.resolve_graphics_slice(ib_data_ptr, index_bytes) {
        Ok(slice) => {
            charge_geometry_budget(output_budget, slice.len())?;
            slice.to_vec()
        }
        Err(_) => Vec::new(),
    };

    // Parse VertexDeclaration
    let decl = if vb_decl_ptr != 0 {
        parse_vertex_declaration(reader, vb_decl_ptr).unwrap_or_else(|_| Rsc7VertexDeclaration::standard_p_n_c_uv())
    } else {
        Rsc7VertexDeclaration::standard_p_n_c_uv()
    };

    Ok(Rsc7Geometry {
        vertex_count: vertices_count,
        index_count: indices_count,
        vertex_stride: stride,
        vertex_buffer_raw: vertex_raw_bytes,
        index_buffer_raw: index_raw_bytes,
        primitive_type: Rsc7PrimitiveType::Triangles,
        vertex_declaration: decl,
    })
}

/// Parses a `Rsc7VertexDeclaration` struct.
fn parse_vertex_declaration(reader: &Rsc7VirtualReader, decl_ptr: u64) -> Result<Rsc7VertexDeclaration, Rsc7Error> {
    let off = reader.resolve_system_offset(decl_ptr)?;
    let channel_flags = reader.read_u32_system(off)?;
    let stride = reader.read_u16_system(off + 4)? as u32;
    let type_codes = reader.read_u64_system(off + 8).unwrap_or(0);

    let mut channels = Vec::new();
    let mut current_offset = 0usize;

    for bit in 0..16 {
        if (channel_flags & (1 << bit)) != 0 {
            let code = ((type_codes >> (bit * 4)) & 0x0F) as u8;
            let ch_type = Rsc7VertexChannelType::from_code(code);
            let size = ch_type.byte_size();
            if size == 0 {
                // Match rage.rs: an unknown/zero-sized format is not a
                // channel and must not advance the layout cursor.
                continue;
            }
            channels.push(Rsc7VertexChannel {
                semantic: Rsc7VertexChannelSemantic::from_bit(bit as u8),
                channel_type: ch_type,
                offset: current_offset,
            });
            current_offset += size;
        }
    }

    Ok(Rsc7VertexDeclaration {
        channel_flags,
        stride,
        channels,
    })
}

/// Byte size of one `gr::Shader` entry, matching `rage.rs::SHADER_ENTRY_SIZE`.
const RSC7_SHADER_ENTRY_SIZE: usize = 48;

/// Parses a `Rsc7ShaderGroup` using the RAGE layout shared with `rage.rs`.
///
/// The group record is `{ u64 file_info, u32 count, u32 pad, u64 arrays, ... }`:
/// the texture-dictionary pointer sits at `+0x08`, and `+0x10` points at an
/// array of per-LOD shader-entry pointers terminated by a null pointer. Each
/// pointer addresses exactly **one** 48-byte `gr::Shader` entry; the entries are
/// not a contiguous run (they merely happen to sit back-to-back in some pools).
fn parse_shader_group(reader: &Rsc7VirtualReader, sg_ptr: u64) -> Result<Rsc7ShaderGroup, Rsc7Error> {
    let off = reader.resolve_system_offset(sg_ptr)?;
    let tex_dict_ptr = reader.read_u64_system(off + 0x08).unwrap_or(0);
    let arrays_ptr = reader.read_u64_system(off + 0x10).unwrap_or(0);

    let mut shaders = Vec::new();
    if let Ok(arrays_off) = reader.resolve_system_offset(arrays_ptr) {
        for slot in 0..8usize {
            let entry_ptr = reader.read_u64_system(arrays_off + slot * 8).unwrap_or(0);
            if entry_ptr == 0 {
                break;
            }
            let Ok(entry_off) = reader.resolve_system_offset(entry_ptr) else {
                break;
            };
            if entry_off + RSC7_SHADER_ENTRY_SIZE > reader.system.len() {
                break;
            }
            // Same field map as rage.rs: +0x00 parameter-object pointer,
            // +0x08 shader name hash, +0x10 parameter count.
            let parameter_ptr = reader.read_u64_system(entry_off).unwrap_or(0);
            if parameter_ptr == 0 {
                continue;
            }
            let hash = reader.read_u32_system(entry_off + 0x08).unwrap_or(0);
            let parameter_count = reader.read_u8_system(entry_off + 0x10).unwrap_or(0) as u16;
            shaders.push(Rsc7Shader {
                // The 48-byte entry has no shader-name pointer; the name
                // exists only as a hash (see rage.rs).
                name: String::new(),
                hash,
                parameter_count,
            });
        }
    }

    Ok(Rsc7ShaderGroup {
        shaders,
        texture_dictionary_ptr: tex_dict_ptr,
    })
}

/// Largest decompressed payload accepted by [`decompress_rsc7`].
///
/// The compressed body is untrusted input, and a few kilobytes of DEFLATE can
/// expand to gigabytes. Real GTA 5 resources are a few megabytes, so 256 MiB
/// leaves ample headroom while bounding the allocation (the same cap the
/// corrected reader uses in [`crate::rage`]).
pub const RSC7_MAX_DECOMPRESSED_SIZE: usize = 256 * 1024 * 1024;

/// Decompresses an RSC7 binary payload and returns parsed header and uncompressed payload bytes.
///
/// Output is capped at [`RSC7_MAX_DECOMPRESSED_SIZE`]; a larger (or
/// bomb-shaped) body is reported as [`Rsc7Error::DecompressionFailed`].
pub fn decompress_rsc7(bytes: &[u8]) -> Result<(Rsc7Header, Vec<u8>), Rsc7Error> {
    decompress_rsc7_with_limit(bytes, RSC7_MAX_DECOMPRESSED_SIZE)
}

fn decompress_rsc7_with_limit(
    bytes: &[u8],
    limit: usize,
) -> Result<(Rsc7Header, Vec<u8>), Rsc7Error> {
    let header = Rsc7Header::from_bytes(bytes)?;
    let compressed_payload = &bytes[RSC7_HEADER_SIZE..];

    if compressed_payload.is_empty() {
        return Ok((header, Vec::new()));
    }

    let inflate = |zlib: bool| -> Result<Vec<u8>, miniz_oxide::inflate::TINFLStatus> {
        let result = if zlib {
            miniz_oxide::inflate::decompress_to_vec_zlib_with_limit(compressed_payload, limit)
        } else {
            miniz_oxide::inflate::decompress_to_vec_with_limit(compressed_payload, limit)
        };
        result.map_err(|error| {
            // The error owns the partial output; keep only the status.
            let status = error.status;
            drop(error);
            status
        })
    };

    let too_large = || {
        Rsc7Error::DecompressionFailed(format!(
            "decompressed payload exceeds the {limit}-byte limit"
        ))
    };

    // Try raw deflate first (Rockstar GTA 5 standard), fallback to zlib. A
    // raw attempt that hits the cap is a bomb under the canonical encoding,
    // so the fallback is not attempted.
    let decompressed = match inflate(false) {
        Ok(data) => data,
        Err(miniz_oxide::inflate::TINFLStatus::HasMoreOutput) => return Err(too_large()),
        Err(_) => match inflate(true) {
            Ok(data) => data,
            Err(miniz_oxide::inflate::TINFLStatus::HasMoreOutput) => return Err(too_large()),
            Err(status) => {
                return Err(Rsc7Error::DecompressionFailed(format!("{status:?}")));
            }
        },
    };

    if decompressed.len() > limit {
        return Err(too_large());
    }

    Ok((header, decompressed))
}

/// Splits an uncompressed resource payload into contiguous (system, graphics) slices.
///
/// **Legacy fallback only.** The split-segment model is a legacy `rsc7.rs`
/// assumption: real RAGE resources are one flat image ([`crate::rage::RageImage`]),
/// and [`Rsc7VirtualAllocation::decode`]'s page math has not been verified
/// against real-file sizes. This function cuts the payload at the decoded
/// system allocation and falls back to a half/half split when that exceeds the
/// payload. It is retained because `crate::gta` and `tests/gta_extract.rs`
/// still consume it; new code should use the flat-image reader.
pub fn split_segments<'a>(payload: &'a [u8], header: &Rsc7Header) -> (&'a [u8], &'a [u8]) {
    let sys_size = header.system_allocation().total_size;
    if sys_size <= payload.len() {
        (&payload[..sys_size], &payload[sys_size..])
    } else {
        let half = payload.len() / 2;
        (&payload[..half], &payload[half..])
    }
}

/// Helper function to convert 16-bit IEEE 754 half-precision float to 32-bit float.
pub fn half_to_f32(h: u16) -> f32 {
    let sign = ((h >> 15) & 1) as u32;
    let exp = ((h >> 10) & 0x1F) as u32;
    let mant = (h & 0x3FF) as u32;

    if exp == 0 {
        if mant == 0 {
            f32::from_bits(sign << 31)
        } else {
            let mut m = mant;
            let mut e = 113u32;
            while (m & 0x400) == 0 {
                m <<= 1;
                e -= 1;
            }
            m &= 0x3FF;
            f32::from_bits((sign << 31) | (e << 23) | (m << 13))
        }
    } else if exp == 31 {
        f32::from_bits((sign << 31) | 0x7F80_0000 | (mant << 13))
    } else {
        let new_exp = exp + 127 - 15;
        f32::from_bits((sign << 31) | (new_exp << 23) | (mant << 13))
    }
}

/// True when `width` bytes at `offset` are inside `vdata`.
///
/// `offset` comes from a public channel record, so it can be any `usize`:
/// `offset + width` must not overflow before the bounds check.
fn channel_fits(vdata: &[u8], offset: usize, width: usize) -> bool {
    offset
        .checked_add(width)
        .is_some_and(|end| end <= vdata.len())
}

fn read_vec3_channel(vdata: &[u8], ch: &Rsc7VertexChannel) -> Vec3 {
    let off = ch.offset;
    match ch.channel_type {
        Rsc7VertexChannelType::Float3 | Rsc7VertexChannelType::Float4 => {
            if channel_fits(vdata, off, 12) {
                let x = f32::from_le_bytes([vdata[off], vdata[off + 1], vdata[off + 2], vdata[off + 3]]);
                let y = f32::from_le_bytes([vdata[off + 4], vdata[off + 5], vdata[off + 6], vdata[off + 7]]);
                let z = f32::from_le_bytes([vdata[off + 8], vdata[off + 9], vdata[off + 10], vdata[off + 11]]);
                Vec3::new(x, y, z)
            } else {
                Vec3::ZERO
            }
        }
        Rsc7VertexChannelType::Half4 => {
            if channel_fits(vdata, off, 6) {
                let h0 = u16::from_le_bytes([vdata[off], vdata[off + 1]]);
                let h1 = u16::from_le_bytes([vdata[off + 2], vdata[off + 3]]);
                let h2 = u16::from_le_bytes([vdata[off + 4], vdata[off + 5]]);
                Vec3::new(half_to_f32(h0), half_to_f32(h1), half_to_f32(h2))
            } else {
                Vec3::ZERO
            }
        }
        _ => Vec3::ZERO,
    }
}

fn read_vec2_channel(vdata: &[u8], ch: &Rsc7VertexChannel) -> Vec2 {
    let off = ch.offset;
    match ch.channel_type {
        Rsc7VertexChannelType::Float2 => {
            if channel_fits(vdata, off, 8) {
                let u = f32::from_le_bytes([vdata[off], vdata[off + 1], vdata[off + 2], vdata[off + 3]]);
                let v = f32::from_le_bytes([vdata[off + 4], vdata[off + 5], vdata[off + 6], vdata[off + 7]]);
                Vec2::new(u, v)
            } else {
                Vec2::ZERO
            }
        }
        Rsc7VertexChannelType::Half2 => {
            if channel_fits(vdata, off, 4) {
                let h0 = u16::from_le_bytes([vdata[off], vdata[off + 1]]);
                let h1 = u16::from_le_bytes([vdata[off + 2], vdata[off + 3]]);
                Vec2::new(half_to_f32(h0), half_to_f32(h1))
            } else {
                Vec2::ZERO
            }
        }
        _ => Vec2::ZERO,
    }
}

fn read_vec4_channel(vdata: &[u8], ch: &Rsc7VertexChannel) -> Vec4 {
    let off = ch.offset;
    match ch.channel_type {
        Rsc7VertexChannelType::UByte4Norm | Rsc7VertexChannelType::UByte4 => {
            if channel_fits(vdata, off, 4) {
                let r = vdata[off] as f32 / 255.0;
                let g = vdata[off + 1] as f32 / 255.0;
                let b = vdata[off + 2] as f32 / 255.0;
                let a = vdata[off + 3] as f32 / 255.0;
                Vec4::new(r, g, b, a)
            } else {
                Vec4::ONE
            }
        }
        Rsc7VertexChannelType::Float4 => {
            if channel_fits(vdata, off, 16) {
                let r = f32::from_le_bytes([vdata[off], vdata[off + 1], vdata[off + 2], vdata[off + 3]]);
                let g = f32::from_le_bytes([vdata[off + 4], vdata[off + 5], vdata[off + 6], vdata[off + 7]]);
                let b = f32::from_le_bytes([vdata[off + 8], vdata[off + 9], vdata[off + 10], vdata[off + 11]]);
                let a = f32::from_le_bytes([vdata[off + 12], vdata[off + 13], vdata[off + 14], vdata[off + 15]]);
                Vec4::new(r, g, b, a)
            } else {
                Vec4::ONE
            }
        }
        _ => Vec4::ONE,
    }
}

/// Generates valid, 100% reproducible synthetic RSC7 containers for unit testing and CI benchmarks.
pub fn create_synthetic_rsc7_drawable(name: &str, primitive: &str) -> Vec<u8> {
    let (vertices, indices, bbox_min, bbox_max, sphere_center, sphere_radius) = match primitive {
        "car" | "car_chassis" => generate_synthetic_car_mesh(),
        "pyramid" | "character_pyramid" => generate_synthetic_pyramid_mesh(),
        _ => generate_synthetic_cube_mesh(),
    };

    let vertex_stride = 36usize;
    let mut vertex_raw = Vec::with_capacity(vertices.len() * vertex_stride);
    for v in &vertices {
        vertex_raw.extend_from_slice(&v.position.x.to_le_bytes());
        vertex_raw.extend_from_slice(&v.position.y.to_le_bytes());
        vertex_raw.extend_from_slice(&v.position.z.to_le_bytes());

        vertex_raw.extend_from_slice(&v.normal.x.to_le_bytes());
        vertex_raw.extend_from_slice(&v.normal.y.to_le_bytes());
        vertex_raw.extend_from_slice(&v.normal.z.to_le_bytes());

        let cr = (v.color.x.clamp(0.0, 1.0) * 255.0) as u8;
        let cg = (v.color.y.clamp(0.0, 1.0) * 255.0) as u8;
        let cb = (v.color.z.clamp(0.0, 1.0) * 255.0) as u8;
        let ca = (v.color.w.clamp(0.0, 1.0) * 255.0) as u8;
        vertex_raw.push(cr);
        vertex_raw.push(cg);
        vertex_raw.push(cb);
        vertex_raw.push(ca);

        vertex_raw.extend_from_slice(&v.uv0.x.to_le_bytes());
        vertex_raw.extend_from_slice(&v.uv0.y.to_le_bytes());
    }

    let mut index_raw = Vec::with_capacity(indices.len() * 2);
    for &idx in &indices {
        index_raw.extend_from_slice(&(idx as u16).to_le_bytes());
    }

    // Build Graphics Segment
    let mut graphics_segment = Vec::new();
    let vb_gpu_offset = 0u64;
    graphics_segment.extend_from_slice(&vertex_raw);

    let ib_gpu_offset = graphics_segment.len() as u64;
    graphics_segment.extend_from_slice(&index_raw);

    // Align graphics segment to 512 bytes
    let gfx_unpadded_len = graphics_segment.len();
    let gfx_aligned_len = gfx_unpadded_len.div_ceil(512) * 512;
    graphics_segment.resize(gfx_aligned_len, 0u8);

    // Build System Segment
    let mut system_segment = vec![0u8; 1024]; // Preallocate base 1 KB for structures

    // Offsets within System Segment
    let sg_offset = 0x100u64;
    let lod_high_offset = 0x180u64;
    let geom_list_offset = 0x220u64;
    let geom_offset = 0x260u64;
    let vb_offset = 0x300u64;
    let ib_offset = 0x360u64;
    let decl_offset = 0x3C0u64;
    let name_offset = 0x080u64;

    // 1. Root Drawable Struct (at 0x00)
    system_segment[0x10..0x18].copy_from_slice(&(RSC7_SYSTEM_BASE as u64 | sg_offset).to_le_bytes());
    system_segment[0x20..0x24].copy_from_slice(&bbox_min.x.to_le_bytes());
    system_segment[0x24..0x28].copy_from_slice(&bbox_min.y.to_le_bytes());
    system_segment[0x28..0x2C].copy_from_slice(&bbox_min.z.to_le_bytes());

    system_segment[0x30..0x34].copy_from_slice(&bbox_max.x.to_le_bytes());
    system_segment[0x34..0x38].copy_from_slice(&bbox_max.y.to_le_bytes());
    system_segment[0x38..0x3C].copy_from_slice(&bbox_max.z.to_le_bytes());

    system_segment[0x40..0x44].copy_from_slice(&sphere_center.x.to_le_bytes());
    system_segment[0x44..0x48].copy_from_slice(&sphere_center.y.to_le_bytes());
    system_segment[0x48..0x4C].copy_from_slice(&sphere_center.z.to_le_bytes());
    system_segment[0x4C..0x50].copy_from_slice(&sphere_radius.to_le_bytes());

    system_segment[0x50..0x58].copy_from_slice(&(RSC7_SYSTEM_BASE as u64 | lod_high_offset).to_le_bytes());
    system_segment[0x70..0x78].copy_from_slice(&(RSC7_SYSTEM_BASE as u64 | name_offset).to_le_bytes());

    // Write Name string at 0x80
    let name_bytes = name.as_bytes();
    let name_len = name_bytes.len().min(63);
    system_segment[name_offset as usize..name_offset as usize + name_len].copy_from_slice(&name_bytes[..name_len]);
    system_segment[name_offset as usize + name_len] = 0; // null terminator

    // 2. ShaderGroup Struct (at 0x100). Same layout as rage.rs: +0x10 points
    // at an array of per-LOD 48-byte shader-entry pointers.
    system_segment[sg_offset as usize + 0x10..sg_offset as usize + 0x18]
        .copy_from_slice(&(RSC7_SYSTEM_BASE as u64 | 0x120u64).to_le_bytes());

    // Per-LOD shader pointer array (at 0x120): one entry, null-terminated.
    system_segment[0x120..0x128]
        .copy_from_slice(&(RSC7_SYSTEM_BASE as u64 | 0x140u64).to_le_bytes());

    // Single 48-byte Shader entry (at 0x140).
    let s_off = 0x140usize;
    system_segment[s_off..s_off + 8]
        .copy_from_slice(&(RSC7_SYSTEM_BASE as u64 | 0x3D0u64).to_le_bytes()); // Parameter object
    system_segment[s_off + 8..s_off + 12].copy_from_slice(&0x5C89F3A1u32.to_le_bytes()); // Shader name hash
    system_segment[s_off + 0x10] = 16; // Parameter count
    system_segment[s_off + 0x12..s_off + 0x14].copy_from_slice(&0x8000u16.to_le_bytes());
    system_segment[s_off + 0x18..s_off + 0x1C].copy_from_slice(&0xC4603DDDu32.to_le_bytes()); // File name hash

    // 3. LodModel Struct (at 0x180)
    let lm = lod_high_offset as usize;
    system_segment[lm + 0x08..lm + 0x10].copy_from_slice(&(RSC7_SYSTEM_BASE as u64 | geom_list_offset).to_le_bytes());
    system_segment[lm + 0x10..lm + 0x14].copy_from_slice(&1u32.to_le_bytes()); // Geom Count: 1
    system_segment[lm + 0x28..lm + 0x2C].copy_from_slice(&150.0f32.to_le_bytes()); // Render distance

    // Geometries list array (at 0x220)
    system_segment[geom_list_offset as usize..geom_list_offset as usize + 8]
        .copy_from_slice(&(RSC7_SYSTEM_BASE as u64 | geom_offset).to_le_bytes());

    // 4. Geometry Struct (at 0x260)
    let gm = geom_offset as usize;
    system_segment[gm + 0x18..gm + 0x20].copy_from_slice(&(RSC7_SYSTEM_BASE as u64 | vb_offset).to_le_bytes());
    system_segment[gm + 0x38..gm + 0x40].copy_from_slice(&(RSC7_SYSTEM_BASE as u64 | ib_offset).to_le_bytes());
    system_segment[gm + 0x58..gm + 0x5C].copy_from_slice(&(indices.len() as u32).to_le_bytes());
    system_segment[gm + 0x60..gm + 0x62].copy_from_slice(&(vertices.len() as u16).to_le_bytes());

    // 5. VertexBuffer Struct (at 0x300)
    let vb = vb_offset as usize;
    system_segment[vb + 0x08..vb + 0x0A].copy_from_slice(&(vertex_stride as u16).to_le_bytes());
    system_segment[vb + 0x10..vb + 0x18].copy_from_slice(&(RSC7_GRAPHICS_BASE as u64 | vb_gpu_offset).to_le_bytes());
    system_segment[vb + 0x18..vb + 0x1C].copy_from_slice(&(vertices.len() as u32).to_le_bytes());
    system_segment[vb + 0x30..vb + 0x38].copy_from_slice(&(RSC7_SYSTEM_BASE as u64 | decl_offset).to_le_bytes());

    // 6. IndexBuffer Struct (at 0x360)
    let ib = ib_offset as usize;
    system_segment[ib + 0x08..ib + 0x0C].copy_from_slice(&(indices.len() as u32).to_le_bytes());
    system_segment[ib + 0x10..ib + 0x18].copy_from_slice(&(RSC7_GRAPHICS_BASE as u64 | ib_gpu_offset).to_le_bytes());

    // 7. VertexDeclaration Struct (at 0x3C0)
    let vd = decl_offset as usize;
    let ch_flags: u32 = (1 << 0) | (1 << 3) | (1 << 4) | (1 << 6); // 0x0059
    system_segment[vd..vd + 4].copy_from_slice(&ch_flags.to_le_bytes());
    system_segment[vd + 4..vd + 6].copy_from_slice(&(vertex_stride as u16).to_le_bytes());
    system_segment[vd + 6] = 4u8; // 4 channels
    let type_codes: u64 = 6 | (6 << 12) | (9 << 16) | (5 << 24);
    system_segment[vd + 8..vd + 16].copy_from_slice(&type_codes.to_le_bytes());

    // Align system segment to 512 bytes
    let sys_aligned_len = system_segment.len().div_ceil(512) * 512;
    system_segment.resize(sys_aligned_len, 0u8);

    // Compute System & Graphics allocation flags
    let sys_pages = sys_aligned_len / 512;
    let gfx_pages = gfx_aligned_len / 512;
    let system_flags = Rsc7VirtualAllocation::encode(0, sys_pages);
    let graphics_flags = Rsc7VirtualAllocation::encode(0, gfx_pages);

    // Assemble uncompressed payload: [system_segment | graphics_segment]
    let mut payload = Vec::with_capacity(sys_aligned_len + gfx_aligned_len);
    payload.extend_from_slice(&system_segment);
    payload.extend_from_slice(&graphics_segment);

    // Deflate compress payload
    let compressed_payload = miniz_oxide::deflate::compress_to_vec(&payload, 6);

    // Build final 16-byte header + compressed payload
    let mut out = Vec::with_capacity(RSC7_HEADER_SIZE + compressed_payload.len());
    let header = Rsc7Header {
        magic: RSC7_MAGIC,
        version: RSC7_VERSION_DRAWABLE,
        system_flags,
        graphics_flags,
    };
    out.extend_from_slice(&header.to_bytes());
    out.extend_from_slice(&compressed_payload);

    out
}

/// Generates a synthetic 3D Cube mesh (24 vertices, 36 indices, 6 face normals).
fn generate_synthetic_cube_mesh() -> (Vec<Rsc7Vertex>, Vec<u32>, Vec3, Vec3, Vec3, f32) {
    let mut vertices = Vec::with_capacity(24);
    let mut indices = Vec::with_capacity(36);

    let faces = [
        // Front (+Z)
        (Vec3::new(0.0, 0.0, 1.0), [Vec3::new(-1.0, -1.0, 1.0), Vec3::new(1.0, -1.0, 1.0), Vec3::new(1.0, 1.0, 1.0), Vec3::new(-1.0, 1.0, 1.0)]),
        // Back (-Z)
        (Vec3::new(0.0, 0.0, -1.0), [Vec3::new(1.0, -1.0, -1.0), Vec3::new(-1.0, -1.0, -1.0), Vec3::new(-1.0, 1.0, -1.0), Vec3::new(1.0, 1.0, -1.0)]),
        // Right (+X)
        (Vec3::new(1.0, 0.0, 0.0), [Vec3::new(1.0, -1.0, 1.0), Vec3::new(1.0, -1.0, -1.0), Vec3::new(1.0, 1.0, -1.0), Vec3::new(1.0, 1.0, 1.0)]),
        // Left (-X)
        (Vec3::new(-1.0, 0.0, 0.0), [Vec3::new(-1.0, -1.0, -1.0), Vec3::new(-1.0, -1.0, 1.0), Vec3::new(-1.0, 1.0, 1.0), Vec3::new(-1.0, 1.0, -1.0)]),
        // Top (+Y)
        (Vec3::new(0.0, 1.0, 0.0), [Vec3::new(-1.0, 1.0, 1.0), Vec3::new(1.0, 1.0, 1.0), Vec3::new(1.0, 1.0, -1.0), Vec3::new(-1.0, 1.0, -1.0)]),
        // Bottom (-Y)
        (Vec3::new(0.0, -1.0, 0.0), [Vec3::new(-1.0, -1.0, -1.0), Vec3::new(1.0, -1.0, -1.0), Vec3::new(1.0, -1.0, 1.0), Vec3::new(-1.0, -1.0, 1.0)]),
    ];

    let uvs = [Vec2::new(0.0, 0.0), Vec2::new(1.0, 0.0), Vec2::new(1.0, 1.0), Vec2::new(0.0, 1.0)];

    for (norm, pts) in faces {
        let base_idx = vertices.len() as u32;
        for i in 0..4 {
            vertices.push(Rsc7Vertex {
                position: pts[i],
                normal: norm,
                uv0: uvs[i],
                color: Vec4::new(1.0, 1.0, 1.0, 1.0),
            });
        }
        indices.extend_from_slice(&[base_idx, base_idx + 1, base_idx + 2, base_idx, base_idx + 2, base_idx + 3]);
    }

    let min = Vec3::new(-1.0, -1.0, -1.0);
    let max = Vec3::new(1.0, 1.0, 1.0);
    let center = Vec3::ZERO;
    let radius = 1.732_050_8f32; // sqrt(3)

    (vertices, indices, min, max, center, radius)
}

/// Generates a synthetic car chassis mesh (low-poly vehicle silhouette).
fn generate_synthetic_car_mesh() -> (Vec<Rsc7Vertex>, Vec<u32>, Vec3, Vec3, Vec3, f32) {
    let mut vertices = Vec::new();
    let mut indices = Vec::new();

    // Lower chassis box: (-1.0, -2.2, 0.0) to (1.0, 2.2, 0.6)
    let p_min = Vec3::new(-1.0, -2.2, 0.0);
    let p_max = Vec3::new(1.0, 2.2, 0.6);

    let corners = [
        Vec3::new(p_min.x, p_min.y, p_min.z),
        Vec3::new(p_max.x, p_min.y, p_min.z),
        Vec3::new(p_max.x, p_max.y, p_min.z),
        Vec3::new(p_min.x, p_max.y, p_min.z),
        Vec3::new(p_min.x, p_min.y, p_max.z),
        Vec3::new(p_max.x, p_min.y, p_max.z),
        Vec3::new(p_max.x, p_max.y, p_max.z),
        Vec3::new(p_min.x, p_max.y, p_max.z),
        // Cabin peak: (0.0, 0.0, 1.4)
        Vec3::new(0.0, 0.0, 1.4),
    ];

    for (i, &pt) in corners.iter().enumerate() {
        vertices.push(Rsc7Vertex {
            position: pt,
            normal: Vec3::new(0.0, 0.0, 1.0),
            uv0: Vec2::new((i % 2) as f32, ((i / 2) % 2) as f32),
            color: Vec4::new(0.2, 0.4, 0.8, 1.0),
        });
    }

    // Indices for chassis box + cabin peak
    let tri_indices = [
        0, 1, 5, 0, 5, 4, // front
        2, 3, 7, 2, 7, 6, // back
        1, 2, 6, 1, 6, 5, // right
        3, 0, 4, 3, 4, 7, // left
        4, 5, 8, 5, 6, 8, 6, 7, 8, 7, 4, 8, // cabin hood slopes
    ];
    indices.extend_from_slice(&tri_indices);

    let min = Vec3::new(-1.0, -2.2, 0.0);
    let max = Vec3::new(1.0, 2.2, 1.4);
    let center = Vec3::new(0.0, 0.0, 0.7);
    let radius = 2.6f32;

    (vertices, indices, min, max, center, radius)
}

/// Generates a synthetic character pyramid mesh (pyramidal avatar landmark).
fn generate_synthetic_pyramid_mesh() -> (Vec<Rsc7Vertex>, Vec<u32>, Vec3, Vec3, Vec3, f32) {
    let mut vertices = Vec::new();
    let mut indices = Vec::new();

    let pts = [
        Vec3::new(-0.5, -0.5, 0.0),
        Vec3::new(0.5, -0.5, 0.0),
        Vec3::new(0.5, 0.5, 0.0),
        Vec3::new(-0.5, 0.5, 0.0),
        Vec3::new(0.0, 0.0, 1.8), // Apex at 1.8m
    ];

    for (i, &pt) in pts.iter().enumerate() {
        vertices.push(Rsc7Vertex {
            position: pt,
            normal: if i == 4 { Vec3::new(0.0, 0.0, 1.0) } else { Vec3::new(0.0, 1.0, 0.0) },
            uv0: Vec2::new((i % 2) as f32, (i / 2) as f32),
            color: Vec4::new(0.9, 0.6, 0.2, 1.0),
        });
    }

    let tri_indices = [
        0, 1, 4, // face 1
        1, 2, 4, // face 2
        2, 3, 4, // face 3
        3, 0, 4, // face 4
        0, 3, 2, 0, 2, 1, // base
    ];
    indices.extend_from_slice(&tri_indices);

    let min = Vec3::new(-0.5, -0.5, 0.0);
    let max = Vec3::new(0.5, 0.5, 1.8);
    let center = Vec3::new(0.0, 0.0, 0.9);
    let radius = 1.15f32;

    (vertices, indices, min, max, center, radius)
}

/// High-throughput extraction helper for reading RSC7 Drawables directly from RPF archives.
pub struct Rsc7ArchiveExtractor;

impl Rsc7ArchiveExtractor {
    /// Discovers all `.ydr` drawable files present within an RPF archive.
    pub fn list_drawables<R: Read + Seek>(archive: &RpfArchive<R>) -> Vec<String> {
        archive
            .entries()
            .iter()
            .filter(|e| e.name().to_ascii_lowercase().ends_with(".ydr"))
            .map(|e| e.virtual_path().to_string())
            .collect()
    }

    /// Extracts and parses a single `.ydr` drawable by path or filename.
    pub fn extract_drawable<R: Read + Seek>(
        archive: &mut RpfArchive<R>,
        path: &str,
    ) -> Result<Rsc7Drawable, Rsc7Error> {
        let entry = archive
            .get_entry(path)
            .cloned()
            .ok_or_else(|| Rsc7Error::NotFound(path.to_string()))?;

        match entry {
            RpfEntry::ResourceFile(res) => {
                let raw = archive.read_entry_raw(&RpfEntry::ResourceFile(res.clone()))?;
                if raw.len() >= 4 && Rsc7Header::is_valid_magic(u32::from_le_bytes([raw[0], raw[1], raw[2], raw[3]])) {
                    Rsc7Drawable::from_bytes(&raw)
                } else {
                    // Prepend synthetic 16-byte header with flags from RPF entry
                    let mut container = Vec::with_capacity(16 + raw.len());
                    container.extend_from_slice(&RSC7_MAGIC.to_le_bytes());
                    container.extend_from_slice(&RSC7_VERSION_DRAWABLE.to_le_bytes());
                    container.extend_from_slice(&res.system_flags.to_le_bytes());
                    container.extend_from_slice(&res.graphics_flags.to_le_bytes());
                    container.extend_from_slice(&raw);
                    Rsc7Drawable::from_bytes(&container)
                }
            }
            RpfEntry::BinaryFile(_) => {
                let bytes = archive.read_decompressed_by_path(path)?;
                Rsc7Drawable::from_bytes(&bytes)
            }
            RpfEntry::Directory(_) => Err(Rsc7Error::CorruptedData("Cannot parse directory as RSC7".into())),
        }
    }

    /// Extracts all `.ydr` drawables found in an RPF archive.
    pub fn extract_all_drawables<R: Read + Seek>(
        archive: &mut RpfArchive<R>,
    ) -> Vec<Result<Rsc7Drawable, Rsc7Error>> {
        let paths = Self::list_drawables(archive);
        let mut results = Vec::with_capacity(paths.len());
        for p in paths {
            results.push(Self::extract_drawable(archive, &p));
        }
        results
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rpf::create_synthetic_rpf;

    fn put_u16(bytes: &mut [u8], at: usize, value: u16) {
        bytes[at..at + 2].copy_from_slice(&value.to_le_bytes());
    }

    fn put_u32(bytes: &mut [u8], at: usize, value: u32) {
        bytes[at..at + 4].copy_from_slice(&value.to_le_bytes());
    }

    fn put_u64(bytes: &mut [u8], at: usize, value: u64) {
        bytes[at..at + 8].copy_from_slice(&value.to_le_bytes());
    }

    fn synthetic_header() -> crate::rage::RageHeader {
        crate::rage::RageHeader {
            magic: RSC7_MAGIC,
            version: RSC7_VERSION_DRAWABLE,
            system_flags: 0,
            graphics_flags: 0,
        }
    }

    #[test]
    fn test_rsc7_header_parsing_and_flags_decoding() {
        let header = Rsc7Header {
            magic: RSC7_MAGIC,
            version: RSC7_VERSION_DRAWABLE,
            system_flags: 0x00020000,
            graphics_flags: 0x20000000,
        };

        let bytes = header.to_bytes();
        let parsed = Rsc7Header::from_bytes(&bytes).expect("Failed to parse valid RSC7 header");
        assert_eq!(parsed, header);

        // Test flag decoding
        let sys_alloc = parsed.system_allocation();
        assert_eq!(sys_alloc.base_shift, 0);
        assert_eq!(sys_alloc.base_page_size, 512);
        assert_eq!(sys_alloc.page_count, 1);
        assert_eq!(sys_alloc.total_size, 512);

        // Test flag round-trip
        let encoded = Rsc7VirtualAllocation::encode(2, 8);
        let decoded = Rsc7VirtualAllocation::decode(encoded);
        assert_eq!(decoded.base_shift, 2);
        assert_eq!(decoded.base_page_size, 2048);
        assert_eq!(decoded.page_count, 8);
        assert_eq!(decoded.total_size, 2048 * 8);

        // Test alternative magic
        let mut alt_bytes = bytes;
        alt_bytes[0..4].copy_from_slice(&RSC7_ALT_MAGIC.to_le_bytes());
        assert!(Rsc7Header::from_bytes(&alt_bytes).is_ok());
    }

    #[test]
    fn test_synthetic_cube_drawable_creation_and_parsing() {
        let container = create_synthetic_rsc7_drawable("test_cube", "cube");
        assert!(!container.is_empty());

        let drawable = Rsc7Drawable::from_bytes(&container).expect("Failed to parse synthetic cube drawable");
        assert_eq!(drawable.name, "test_cube");
        assert_eq!(drawable.bounding_box_min, Vec3::new(-1.0, -1.0, -1.0));
        assert_eq!(drawable.bounding_box_max, Vec3::new(1.0, 1.0, 1.0));
        assert!(drawable.bounding_sphere_radius > 1.7);

        assert!(drawable.shader_group.is_some());
        let sg = drawable.shader_group.as_ref().unwrap();
        assert_eq!(sg.shaders.len(), 1);
        assert_eq!(sg.shaders[0].hash, 0x5C89F3A1);
        assert_eq!(sg.shaders[0].parameter_count, 16);
        assert!(sg.shaders[0].name.is_empty(), "the entry carries only a name hash");

        let lod = drawable.primary_lod().expect("Primary LOD missing");
        assert_eq!(lod.submeshes.len(), 1);

        let mesh = &lod.submeshes[0];
        assert_eq!(mesh.vertex_count, 24);
        assert_eq!(mesh.index_count, 36);

        let vertices = mesh.to_vertex_buffer();
        assert_eq!(vertices.len(), 24);
        assert_eq!(vertices[0].normal, Vec3::new(0.0, 0.0, 1.0));
        assert_eq!(vertices[0].color, Vec4::ONE);

        let indices = mesh.to_indices();
        assert_eq!(indices.len(), 36);
        assert_eq!(indices[0..6], [0, 1, 2, 0, 2, 3]);
    }

    #[test]
    fn test_synthetic_car_chassis_drawable() {
        let container = create_synthetic_rsc7_drawable("infernus_chassis", "car");
        let drawable = Rsc7Drawable::from_bytes(&container).expect("Failed to parse car chassis");

        assert_eq!(drawable.name, "infernus_chassis");
        assert_eq!(drawable.bounding_box_min.x, -1.0);
        assert_eq!(drawable.bounding_box_max.x, 1.0);
        assert!(drawable.bounding_sphere_radius > 2.0);

        let lod = drawable.lod_high.expect("High LOD missing");
        assert_eq!(lod.submeshes.len(), 1);
        let mesh = &lod.submeshes[0];
        assert_eq!(mesh.vertex_count, 9);
        assert_eq!(mesh.to_indices().len(), 36);
    }

    #[test]
    fn test_synthetic_character_pyramid_drawable() {
        let container = create_synthetic_rsc7_drawable("ped_landmark", "pyramid");
        let drawable = Rsc7Drawable::from_bytes(&container).expect("Failed to parse pyramid");

        assert_eq!(drawable.name, "ped_landmark");
        assert_eq!(drawable.bounding_box_max.z, 1.8);

        let lod = drawable.lod_high.expect("High LOD missing");
        assert_eq!(lod.submeshes[0].vertex_count, 5);
        assert_eq!(lod.submeshes[0].to_indices().len(), 18);
    }

    #[test]
    fn test_rsc7_archive_extractor_with_synthetic_rpf() {
        let cube_ydr = create_synthetic_rsc7_drawable("cube_prop", "cube");
        let car_ydr = create_synthetic_rsc7_drawable("vehicle_body", "car");

        let archive_bytes = create_synthetic_rpf(&[
            ("models/cube_prop.ydr", &cube_ydr, false),
            ("vehicles/vehicle_body.ydr", &car_ydr, true),
        ]);

        let mut archive = RpfArchive::from_bytes(archive_bytes).expect("Failed to parse RPF archive");

        let drawables_list = Rsc7ArchiveExtractor::list_drawables(&archive);
        assert_eq!(drawables_list.len(), 2);
        assert!(drawables_list.iter().any(|d| d.contains("cube_prop.ydr")));
        assert!(drawables_list.iter().any(|d| d.contains("vehicle_body.ydr")));

        let cube = Rsc7ArchiveExtractor::extract_drawable(&mut archive, "models/cube_prop.ydr")
            .expect("Extract cube failed");
        assert_eq!(cube.name, "cube_prop");
        assert_eq!(cube.total_vertices(), 24);

        let car = Rsc7ArchiveExtractor::extract_drawable(&mut archive, "vehicles/vehicle_body.ydr")
            .expect("Extract car failed");
        assert_eq!(car.name, "vehicle_body");
        assert_eq!(car.total_vertices(), 9);

        let all = Rsc7ArchiveExtractor::extract_all_drawables(&mut archive);
        assert_eq!(all.len(), 2);
        assert!(all.iter().all(|res| res.is_ok()));
    }

    #[test]
    fn test_error_handling_corrupted_header_and_data() {
        // Test invalid magic
        let corrupted_magic = [0xFF, 0xFF, 0xFF, 0xFF, 165, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
        let res = Rsc7Header::from_bytes(&corrupted_magic);
        assert!(matches!(res, Err(Rsc7Error::InvalidMagic(_))));

        // Test truncated buffer
        let truncated = [0x52, 0x53];
        let res = Rsc7Header::from_bytes(&truncated);
        assert!(matches!(res, Err(Rsc7Error::BufferTooSmall { .. })));

        // Test corrupted payload decompression
        let mut corrupted_container = RSC7_MAGIC.to_le_bytes().to_vec();
        corrupted_container.extend_from_slice(&165u32.to_le_bytes());
        corrupted_container.extend_from_slice(&0u32.to_le_bytes());
        corrupted_container.extend_from_slice(&0u32.to_le_bytes());
        corrupted_container.extend_from_slice(&[0x12, 0x34, 0x56, 0x78]); // Invalid deflate bytes
        let res = decompress_rsc7(&corrupted_container);
        assert!(matches!(res, Err(Rsc7Error::DecompressionFailed(_))));
    }

    #[test]
    fn test_half_float_conversion() {
        assert_eq!(half_to_f32(0x0000), 0.0);
        assert_eq!(half_to_f32(0x3C00), 1.0);
        assert_eq!(half_to_f32(0xBC00), -1.0);
        assert_eq!(half_to_f32(0x3800), 0.5);

        // Subnormals: smallest and largest, both signs. The value is
        // mantissa * 2^-24, so 0x0001 is exactly 2^-24.
        assert_eq!(half_to_f32(0x0001), f32::from_bits(0x3380_0000));
        assert_eq!(half_to_f32(0x8001), -f32::from_bits(0x3380_0000));
        assert_eq!(half_to_f32(0x03FF), f32::from_bits(0x387F_C000));
        // The smallest normal sits just above the largest subnormal.
        assert_eq!(half_to_f32(0x0400), f32::from_bits(0x3880_0000));

        // Signed zero keeps its sign.
        assert_eq!(half_to_f32(0x8000).to_bits(), 0x8000_0000);

        // Infinities and NaNs keep their class and sign; a NaN payload is
        // shifted into the f32 mantissa instead of being dropped.
        assert_eq!(half_to_f32(0x7C00), f32::INFINITY);
        assert_eq!(half_to_f32(0xFC00), f32::NEG_INFINITY);
        assert_eq!(half_to_f32(0x7E00).to_bits(), 0x7FC0_0000);
        assert!(half_to_f32(0xFE00).is_nan());
        assert!(half_to_f32(0xFE00).is_sign_negative());
        assert!(half_to_f32(0x7C01).is_nan());

        // Largest finite half.
        assert_eq!(half_to_f32(0x7BFF), 65504.0);
    }

    /// Decodes a half with plain arithmetic, independently of
    /// [`half_to_f32`]'s bit assembly: the reference for the exhaustive test.
    fn from_half(half: u16) -> f32 {
        let sign = if half & 0x8000 != 0 { -1.0f32 } else { 1.0 };
        let magnitude = if (half & 0x7C00) == 0 {
            (half & 0x03FF) as f32 * 2.0f32.powi(-24)
        } else if (half & 0x7C00) == 0x7C00 {
            if half & 0x03FF == 0 { f32::INFINITY } else { f32::NAN }
        } else {
            (1.0 + (half & 0x03FF) as f32 / 1024.0)
                * 2.0f32.powi(((half >> 10) & 0x1F) as i32 - 15)
        };
        sign * magnitude
    }

    /// Encodes an f32 as the nearest half, ties to even: the inverse that
    /// proves every decoded half maps back to its own encoding.
    fn to_half(value: f32) -> u16 {
        let bits = value.to_bits();
        let sign = ((bits >> 16) & 0x8000) as u16;
        let exponent = ((bits >> 23) & 0xFF) as i32 - 127 + 15;
        let mantissa = bits & 0x7F_FFFF;
        if exponent <= 0 {
            if exponent < -10 {
                return sign;
            }
            let mantissa = mantissa | 0x80_0000;
            let shift = 14 - exponent;
            let mut half = (mantissa >> shift) as u16;
            let remainder = mantissa & ((1 << shift) - 1);
            let halfway = 1 << (shift - 1);
            if remainder > halfway || (remainder == halfway && half & 1 == 1) {
                half += 1;
            }
            sign | half
        } else if exponent >= 31 {
            sign | 0x7C00 | if mantissa == 0 { 0 } else { 0x200 }
        } else {
            let mut half = ((exponent as u16) << 10) | (mantissa >> 13) as u16;
            let remainder = mantissa & 0x1FFF;
            if remainder > 0x1000 || (remainder == 0x1000 && half & 1 == 1) {
                half += 1;
            }
            sign | half
        }
    }

    #[test]
    fn half_decoding_is_exact_for_all_65536_encodings() {
        let mut nan_encodings = 0u32;
        for bits in 0..=u16::MAX {
            let decoded = half_to_f32(bits);
            let expected = from_half(bits);
            if expected.is_nan() {
                // Every NaN payload stays a NaN with the input's sign; the
                // exact payload is not part of the contract.
                assert!(decoded.is_nan(), "half {bits:#06x} must decode to NaN");
                assert_eq!(
                    decoded.is_sign_negative(),
                    bits & 0x8000 != 0,
                    "half {bits:#06x} keeps its sign"
                );
                nan_encodings += 1;
            } else {
                assert_eq!(decoded.to_bits(), expected.to_bits(), "half {bits:#06x}");
                assert_eq!(to_half(decoded), bits, "half {bits:#06x} round-trips");
            }
        }
        // Exponent 31 with a non-zero mantissa, for both signs.
        assert_eq!(nan_encodings, 2 * 1023);
    }

    #[test]
    fn half_channels_are_bounded_by_the_bytes_they_read() {
        // Nine bytes: an odd tail holding four halves plus one spare byte.
        let mut vdata = vec![0u8; 9];
        for (index, half) in [0x3C00u16, 0x0001, 0x7C00, 0x7E00].iter().enumerate() {
            vdata[index * 2..index * 2 + 2].copy_from_slice(&half.to_le_bytes());
        }
        vdata[8] = 0xFF;
        let channel = |channel_type, offset| Rsc7VertexChannel {
            semantic: Rsc7VertexChannelSemantic::TexCoord0,
            channel_type,
            offset,
        };

        // Half2 is four bytes wide: both halves decode, subnormal included.
        let uv = read_vec2_channel(&vdata, &channel(Rsc7VertexChannelType::Half2, 0));
        assert_eq!(uv.x, 1.0);
        assert_eq!(uv.y.to_bits(), 0x3380_0000);

        // Half2 at six would need bytes 6..10; the buffer ends at nine, so
        // the truncated channel keeps its default instead of reading on.
        assert_eq!(
            read_vec2_channel(&vdata, &channel(Rsc7VertexChannelType::Half2, 6)),
            Vec2::ZERO
        );

        // A Vec3 consumer of Half4 reads exactly three halves (six bytes).
        let position = read_vec3_channel(&vdata, &channel(Rsc7VertexChannelType::Half4, 2));
        assert_eq!(position.x.to_bits(), 0x3380_0000);
        assert_eq!(position.y, f32::INFINITY);
        assert!(position.z.is_nan());
        // Offset four plus six bytes runs past the nine-byte buffer.
        assert_eq!(
            read_vec3_channel(&vdata, &channel(Rsc7VertexChannelType::Half4, 4)),
            Vec3::ZERO
        );

        // The declared widths agree with the reader in `rage.rs`.
        assert_eq!(Rsc7VertexChannelType::Half2.byte_size(), 4);
        assert_eq!(Rsc7VertexChannelType::Half4.byte_size(), 8);
    }

    #[test]
    fn vertex_format_mappings_agree_with_the_rage_reader() {
        // Packed code 10 is Short2 in rage.rs; the legacy Dec4 reading is gone.
        assert_eq!(Rsc7VertexChannelType::from_code(10), Rsc7VertexChannelType::Short2);
        assert_eq!(
            crate::rage::VertexFormat::from_packed(10),
            crate::rage::VertexFormat::Short2
        );

        for code in 0..=10u8 {
            assert_eq!(
                Rsc7VertexChannelType::from_code(code).byte_size(),
                crate::rage::VertexFormat::from_packed(u32::from(code)).byte_size(),
                "packed format code {code}"
            );
        }

        // Unknown formats occupy no bytes in either parser.
        assert_eq!(Rsc7VertexChannelType::Unknown(15).byte_size(), 0);
        assert_eq!(crate::rage::VertexFormat::from_packed(15).byte_size(), 0);
    }

    #[test]
    fn shader_group_layout_agrees_with_the_rage_reader() {
        let mut image = vec![0u8; 0x1000];
        let base = u64::from(RSC7_SYSTEM_BASE);
        let group = 0x100usize;
        let arrays = 0x200usize;

        // Drawable root: both readers take the shader-group pointer at +0x10.
        put_u64(&mut image, 0x10, base | group as u64);
        // Group record: +0x10 -> the per-LOD entry-pointer array.
        put_u64(&mut image, group + 0x10, base | arrays as u64);

        // Two deliberately non-contiguous 48-byte entries, null-terminated.
        for (slot, entry) in [0x300usize, 0x500].into_iter().enumerate() {
            put_u64(&mut image, arrays + slot * 8, base | entry as u64);
            put_u64(&mut image, entry, base | 0x900u64); // parameter object
            put_u32(&mut image, entry + 0x08, 0x1111 + slot as u32);
            image[entry + 0x10] = 16 + slot as u8;
        }
        // A record between the entries that a contiguous-run reader would
        // have swallowed as a second shader.
        put_u64(&mut image, 0x330, base | 0x980);
        put_u32(&mut image, 0x338, 0xDEAD_BEEF);

        let reader = Rsc7VirtualReader::new(&image, &[]);
        let legacy = parse_shader_group(&reader, base | group as u64).expect("legacy group parses");
        assert_eq!(legacy.shaders.len(), 2, "one entry per LOD pointer");
        assert_eq!(
            legacy.shaders.iter().map(|shader| shader.hash).collect::<Vec<_>>(),
            vec![0x1111, 0x1112]
        );
        assert_eq!(legacy.shaders[1].parameter_count, 17);
        assert!(legacy.shaders.iter().all(|shader| shader.hash != 0xDEAD_BEEF));

        // The corrected reader decodes the same group from the same bytes.
        let corrected = crate::rage::RageDrawable::parse(&crate::rage::RageImage {
            header: synthetic_header(),
            image,
        })
        .expect("corrected drawable parses");
        assert_eq!(
            corrected.shaders.iter().map(|shader| shader.name_hash).collect::<Vec<_>>(),
            legacy.shaders.iter().map(|shader| shader.hash).collect::<Vec<_>>()
        );
        assert_eq!(corrected.shaders[1].parameter_count, 17);
    }

    #[test]
    fn geometry_declaration_agrees_with_the_rage_reader() {
        let mut image = vec![0u8; 0x1000];
        let base = u64::from(RSC7_SYSTEM_BASE);
        let geometry = 0x100usize;
        let vertex_buffer = 0x200usize;
        let index_buffer = 0x300usize;
        let declaration = 0x400usize;

        // Geometry fields both readers share.
        put_u64(&mut image, geometry + 0x18, base | vertex_buffer as u64);
        put_u64(&mut image, geometry + 0x38, base | index_buffer as u64);
        put_u32(&mut image, geometry + 0x58, 0); // index count
        put_u32(&mut image, geometry + 0x5C, 1); // rage vertex count (u32)
        put_u16(&mut image, geometry + 0x60, 1); // legacy vertex count (u16)

        // Vertex buffer: stride, declaration pointer and vertex count.
        put_u16(&mut image, vertex_buffer + 0x08, 36);
        put_u32(&mut image, vertex_buffer + 0x18, 1);
        put_u64(&mut image, vertex_buffer + 0x30, base | declaration as u64);

        // 0x0059 = Position, Normal, Colour0, TexCoord0.
        put_u32(&mut image, declaration, 0x0059);
        put_u16(&mut image, declaration + 4, 36);
        let packed: u64 = 6 | (6 << 12) | (9 << 16) | (5 << 24);
        put_u64(&mut image, declaration + 8, packed);

        let reader = Rsc7VirtualReader::new(&image, &[]);
        let legacy = parse_geometry(&reader, base | geometry as u64).expect("legacy geometry parses");

        let corrected = crate::rage::RageGeometry::parse_at(
            &crate::rage::RageImage {
                header: synthetic_header(),
                image,
            },
            geometry,
            0,
            0,
        )
        .expect("corrected geometry parses");

        assert_eq!(legacy.vertex_declaration.channel_flags, corrected.declaration.flags);
        assert_eq!(legacy.vertex_stride, corrected.declaration.stride);
        let legacy_channels: Vec<_> = legacy
            .vertex_declaration
            .channels
            .iter()
            .map(|channel| {
                (
                    format!("{:?}", channel.semantic),
                    format!("{:?}", channel.channel_type),
                    channel.offset,
                )
            })
            .collect();
        let corrected_channels: Vec<_> = corrected
            .declaration
            .channels
            .iter()
            .map(|channel| {
                (
                    format!("{:?}", channel.semantic),
                    format!("{:?}", channel.format),
                    channel.offset,
                )
            })
            .collect();
        assert_eq!(legacy_channels, corrected_channels);
    }

    #[test]
    fn container_decoding_agrees_with_the_rage_reader() {
        let header = Rsc7Header {
            magic: RSC7_MAGIC,
            version: RSC7_VERSION_DRAWABLE,
            system_flags: 0xA002_0011,
            graphics_flags: 0x5000_0000,
        };
        let image = vec![0u8; 0x1000];
        let mut resource = header.to_bytes().to_vec();
        resource.extend_from_slice(&miniz_oxide::deflate::compress_to_vec(&image, 6));

        let (legacy_header, legacy_image) = decompress_rsc7(&resource).expect("legacy decode");
        let corrected = crate::rage::RageImage::decode(&resource).expect("corrected decode");

        assert_eq!(legacy_header.magic, corrected.header.magic);
        assert_eq!(legacy_header.version, corrected.header.version);
        assert_eq!(legacy_header.system_flags, corrected.header.system_flags);
        assert_eq!(legacy_header.graphics_flags, corrected.header.graphics_flags);
        assert_eq!(legacy_image, corrected.image);
    }

    fn empty_geometry() -> Rsc7Geometry {
        Rsc7Geometry {
            vertex_count: 0,
            index_count: 0,
            vertex_stride: 36,
            vertex_buffer_raw: Vec::new(),
            index_buffer_raw: Vec::new(),
            primitive_type: Rsc7PrimitiveType::Triangles,
            vertex_declaration: Rsc7VertexDeclaration::standard_p_n_c_uv(),
        }
    }

    #[test]
    fn indices_prefer_the_width_that_matches_the_buffer() {
        let mut geometry = empty_geometry();
        geometry.index_count = 2;

        geometry.index_buffer_raw = [7u32, 9].iter().flat_map(|value| value.to_le_bytes()).collect();
        assert_eq!(geometry.to_indices(), vec![7, 9], "exact 32-bit length reads u32");

        geometry.index_buffer_raw = [7u16, 9].iter().flat_map(|value| value.to_le_bytes()).collect();
        assert_eq!(geometry.to_indices(), vec![7, 9], "exact 16-bit length reads u16");

        // A hostile count is not turned into an enormous reservation.
        geometry.index_count = u32::MAX;
        geometry.index_buffer_raw.clear();
        assert!(geometry.to_indices().is_empty());
    }

    #[test]
    fn vertex_buffer_reservation_is_bounded_by_the_raw_data() {
        let mut geometry = empty_geometry();
        geometry.vertex_count = u32::MAX;
        geometry.vertex_stride = 36;
        geometry.vertex_buffer_raw = vec![0u8; 72];

        let vertices = geometry.to_vertex_buffer();
        assert_eq!(vertices.len(), 2, "only the two addressable vertices are produced");
    }

    #[test]
    fn a_channel_offset_at_the_usize_ceiling_does_not_overflow() {
        // `Rsc7VertexChannel` fields are public, so `offset` can be any usize.
        // `offset + width` used to overflow (panic in debug, wrap then index
        // panic in release) before the bounds check.
        let mut geometry = empty_geometry();
        geometry.vertex_count = 1;
        geometry.vertex_stride = 36;
        geometry.vertex_buffer_raw = vec![0u8; 36];
        geometry.vertex_declaration.channels = vec![
            Rsc7VertexChannel {
                semantic: Rsc7VertexChannelSemantic::Position,
                channel_type: Rsc7VertexChannelType::Float3,
                offset: usize::MAX,
            },
            Rsc7VertexChannel {
                semantic: Rsc7VertexChannelSemantic::Normal,
                channel_type: Rsc7VertexChannelType::Float3,
                offset: usize::MAX - 8,
            },
            Rsc7VertexChannel {
                semantic: Rsc7VertexChannelSemantic::TexCoord0,
                channel_type: Rsc7VertexChannelType::Half2,
                offset: usize::MAX - 2,
            },
            Rsc7VertexChannel {
                semantic: Rsc7VertexChannelSemantic::Color0,
                channel_type: Rsc7VertexChannelType::UByte4,
                offset: usize::MAX - 3,
            },
        ];

        let vertices = geometry.to_vertex_buffer();
        assert_eq!(vertices.len(), 1);
        // Every out-of-bounds channel keeps its default instead of panicking.
        assert_eq!(vertices[0].position, Vec3::ZERO);
        assert_eq!(vertices[0].normal, Vec3::ZERO);
        assert_eq!(vertices[0].uv0, Vec2::ZERO);
        assert_eq!(vertices[0].color, Vec4::ONE);
    }

    #[test]
    fn null_graphics_pointer_is_rejected_instead_of_aliasing_offset_zero() {
        let reader = Rsc7VirtualReader::new(&[], &[1, 2, 3, 4]);

        let null = reader.resolve_graphics_slice(0, 2);
        assert!(matches!(null, Err(Rsc7Error::InvalidPointer { address: 0, segment: "graphics" })));

        let valid = reader
            .resolve_graphics_slice(u64::from(RSC7_GRAPHICS_BASE), 2)
            .expect("base pointer resolves");
        assert_eq!(valid, &[1, 2]);
    }

    #[test]
    fn graphics_slice_length_overflow_is_a_typed_error() {
        let reader = Rsc7VirtualReader::new(&[], &[0u8; 8]);
        let result = reader.resolve_graphics_slice(u64::from(RSC7_GRAPHICS_BASE), usize::MAX);
        assert!(matches!(result, Err(Rsc7Error::InvalidPointer { .. })));
    }

    #[test]
    fn hostile_geometry_counts_do_not_panic() {
        let base = u64::from(RSC7_SYSTEM_BASE);
        let mut image = vec![0u8; 0x400];
        let geometry = 0x100usize;
        let vertex_buffer = 0x200usize;
        let index_buffer = 0x300usize;

        put_u64(&mut image, geometry + 0x18, base | vertex_buffer as u64);
        put_u64(&mut image, geometry + 0x38, base | index_buffer as u64);
        put_u32(&mut image, geometry + 0x58, u32::MAX); // index count
        put_u16(&mut image, geometry + 0x60, u16::MAX); // vertex count

        put_u16(&mut image, vertex_buffer + 0x08, u16::MAX); // stride
        put_u64(&mut image, vertex_buffer + 0x10, u64::from(RSC7_GRAPHICS_BASE));

        put_u64(&mut image, index_buffer + 0x10, u64::from(RSC7_GRAPHICS_BASE));

        let reader = Rsc7VirtualReader::new(&image, &[0u8; 16]);
        let parsed = parse_geometry(&reader, base | geometry as u64).expect("geometry parses");
        assert!(parsed.vertex_buffer_raw.is_empty());
        assert!(parsed.index_buffer_raw.is_empty());
        assert_eq!(parsed.index_count, u32::MAX);
    }

    #[test]
    fn lod_geometry_count_is_bounded_by_the_segment() {
        assert_eq!(bounded_entry_count(0x100, 0x100, u32::MAX), 0);
        assert_eq!(bounded_entry_count(0x100, 0xF0, u32::MAX), 2);
        assert_eq!(bounded_entry_count(0x100, 0x110, u32::MAX), 0, "offset past the end");
        assert_eq!(bounded_entry_count(0x100, 0, 3), 3, "a plausible count is kept");
        assert_eq!(bounded_entry_count(0x100, 0, u32::MAX), 32);
    }

    #[test]
    fn decompression_is_bounded_by_the_limit() {
        let header = Rsc7Header {
            magic: RSC7_MAGIC,
            version: RSC7_VERSION_DRAWABLE,
            system_flags: 0,
            graphics_flags: 0,
        };
        let payload = vec![0u8; 64 * 1024];

        let mut resource = header.to_bytes().to_vec();
        resource.extend_from_slice(&miniz_oxide::deflate::compress_to_vec(&payload, 6));
        let error = decompress_rsc7_with_limit(&resource, 1024).expect_err("bomb is rejected");
        assert!(matches!(error, Rsc7Error::DecompressionFailed(_)));
        let (_, decoded) = decompress_rsc7_with_limit(&resource, 128 * 1024).expect("fits");
        assert_eq!(decoded, payload);

        let mut zlib_resource = header.to_bytes().to_vec();
        zlib_resource.extend_from_slice(&miniz_oxide::deflate::compress_to_vec_zlib(&payload, 6));
        assert!(decompress_rsc7_with_limit(&zlib_resource, 1024).is_err());
    }

    #[test]
    fn page_count_encoding_saturates_instead_of_wrapping() {
        let decoded = Rsc7VirtualAllocation::decode(Rsc7VirtualAllocation::encode(0, 2048));
        assert_eq!(decoded.page_count, 0x7FF);

        let single = Rsc7VirtualAllocation::decode(Rsc7VirtualAllocation::encode(0, 0));
        assert_eq!(single.page_count, 1);
    }

    #[test]
    fn padded_index_buffers_use_the_vertex_count_not_padding() {
        let mut geometry = empty_geometry();
        geometry.index_count = 2;
        geometry.vertex_count = 3;

        // u16 indices followed by 8 padding bytes: 12 bytes reaches
        // 4 * index_count, but a small mesh can only use 16-bit indices.
        let mut padded_u16 = Vec::new();
        padded_u16.extend_from_slice(&7u16.to_le_bytes());
        padded_u16.extend_from_slice(&9u16.to_le_bytes());
        padded_u16.extend_from_slice(&[0u8; 8]);
        geometry.index_buffer_raw = padded_u16;
        assert_eq!(
            geometry.to_indices(),
            vec![7, 9],
            "padding must not promote a u16 buffer to u32"
        );

        // A wide mesh (above 65 535 vertices) keeps the u32 reading.
        geometry.vertex_count = 0x1_0000;
        let mut padded_u32 = Vec::new();
        padded_u32.extend_from_slice(&7u32.to_le_bytes());
        padded_u32.extend_from_slice(&9u32.to_le_bytes());
        padded_u32.extend_from_slice(&[0u8; 4]);
        geometry.index_buffer_raw = padded_u32;
        assert_eq!(geometry.to_indices(), vec![7, 9], "a wide mesh reads u32");

        // Too short for the chosen width: no indices instead of a panic.
        geometry.vertex_count = 3;
        geometry.index_buffer_raw = vec![0u8; 3];
        assert!(geometry.to_indices().is_empty());
    }

    #[test]
    fn lod_tier_deduplicates_geometry_and_enforces_the_output_budget() {
        let base = u64::from(RSC7_SYSTEM_BASE);
        let mut image = vec![0u8; 0x400];
        let lod = 0x080usize;
        let geom_list = 0x100usize;
        let geometry = 0x180usize;
        let vertex_buffer = 0x220usize;
        let index_buffer = 0x280usize;

        // Drawable root -> LOD model -> geometry pointer list.
        put_u64(&mut image, 0x00, base | lod as u64);
        put_u64(&mut image, lod + 0x08, base | geom_list as u64);
        put_u32(&mut image, lod + 0x10, 4); // declared count
        // Four entries naming the same geometry, half of them without the
        // segment base: deduplication must use the resolved offset.
        for (slot, pointer) in [
            base | geometry as u64,
            geometry as u64,
            base | geometry as u64,
            geometry as u64,
        ]
        .into_iter()
        .enumerate()
        {
            put_u64(&mut image, geom_list + slot * 8, pointer);
        }

        put_u64(&mut image, geometry + 0x18, base | vertex_buffer as u64);
        put_u64(&mut image, geometry + 0x38, base | index_buffer as u64);
        put_u32(&mut image, geometry + 0x58, 2); // index count
        put_u16(&mut image, geometry + 0x60, 1); // vertex count

        put_u16(&mut image, vertex_buffer + 0x08, 4); // stride
        put_u64(&mut image, vertex_buffer + 0x10, u64::from(RSC7_GRAPHICS_BASE));
        put_u64(&mut image, index_buffer + 0x10, u64::from(RSC7_GRAPHICS_BASE) | 4);

        let reader = Rsc7VirtualReader::new(&image, &[0u8; 16]);
        let min = Vec3::new(0.0, 0.0, 0.0);
        let max = Vec3::new(1.0, 1.0, 1.0);

        let mut budget = 1024usize;
        let model = parse_lod_tier(&reader, 0, min, max, &mut budget)
            .expect("tier parses")
            .expect("tier present");
        assert_eq!(model.submeshes.len(), 1, "duplicate pointers parse once");
        assert_eq!(model.submeshes[0].vertex_buffer_raw.len(), 4);
        assert_eq!(model.submeshes[0].index_buffer_raw.len(), 4);
        assert_eq!(
            budget,
            1024 - 8
                - RSC7_GEOMETRY_DEDUP_ENTRY_BYTES
                - geometry_metadata_bytes(&model.submeshes[0]),
            "only the unique geometry, its metadata and its dedup entry are charged"
        );

        // A budget smaller than one geometry's copied bytes fails with the
        // typed error before anything beyond the budget is retained.
        let mut tight = 4usize;
        let err = parse_lod_tier(&reader, 0, min, max, &mut tight)
            .expect_err("the output budget is enforced");
        assert!(matches!(err, Rsc7Error::GeometryOutputBudgetExceeded { .. }));
    }

    /// Builds a drawable image whose LOD tier at offset 0 lists `entries`
    /// pointers cycling through `records` distinct geometry records, each
    /// naming the same vertex/index buffers. `declared` is the untrusted count
    /// stored in the LOD record; `graphics_len` sizes the graphics segment
    /// (0 makes every buffer copy length fail, so only metadata is charged).
    fn lod_amplification_image(
        declared: u32,
        entries: usize,
        records: usize,
        graphics_len: usize,
    ) -> (Vec<u8>, Vec<u8>) {
        assert!(records > 0 && entries > 0);
        let base = u64::from(RSC7_SYSTEM_BASE);
        let lod = 0x000usize;
        let geom_list = 0x100usize;
        let record_stride = 0x80usize;
        let records_start = (geom_list + entries * 8 + 0x7F) & !0x7F;
        let vertex_buffer = records_start + records * record_stride;
        let index_buffer = vertex_buffer + 0x40;
        let mut image = vec![0u8; index_buffer + 0x40];

        // The tier pointer is read at the offset handed to parse_lod_tier (0).
        put_u64(&mut image, lod, base | lod as u64);
        put_u64(&mut image, lod + 0x08, base | geom_list as u64);
        put_u32(&mut image, lod + 0x10, declared);

        for slot in 0..entries {
            let record = records_start + (slot % records) * record_stride;
            put_u64(&mut image, geom_list + slot * 8, base | record as u64);
        }
        for record in 0..records {
            let at = records_start + record * record_stride;
            put_u64(&mut image, at + 0x18, base | vertex_buffer as u64);
            put_u64(&mut image, at + 0x38, base | index_buffer as u64);
            put_u32(&mut image, at + 0x58, 2); // index count -> 4 bytes
            put_u16(&mut image, at + 0x60, 1); // vertex count -> 4 bytes at stride 4
        }

        put_u16(&mut image, vertex_buffer + 0x08, 4); // vertex stride
        put_u64(&mut image, vertex_buffer + 0x10, u64::from(RSC7_GRAPHICS_BASE));
        put_u64(&mut image, index_buffer + 0x10, u64::from(RSC7_GRAPHICS_BASE) | 4);

        (image, vec![0u8; graphics_len])
    }

    #[test]
    fn many_entries_naming_one_geometry_are_charged_once() {
        let (image, graphics) = lod_amplification_image(64, 64, 1, 8);
        let reader = Rsc7VirtualReader::new(&image, &graphics);
        let min = Vec3::ZERO;
        let max = Vec3::ONE;

        let mut wide = RSC7_MAX_GEOMETRY_OUTPUT_BYTES;
        let model = parse_lod_tier(&reader, 0, min, max, &mut wide)
            .expect("tier parses")
            .expect("tier present");
        assert_eq!(model.submeshes.len(), 1, "64 pointers to one record parse once");
        let consumed = RSC7_MAX_GEOMETRY_OUTPUT_BYTES - wide;

        // Exactly the bytes of that one retained geometry are charged.
        let mut exact = consumed;
        let model = parse_lod_tier(&reader, 0, min, max, &mut exact)
            .expect("tier parses at the exact budget")
            .expect("tier present");
        assert_eq!(model.submeshes.len(), 1);
        assert_eq!(exact, 0);

        let mut one_short = consumed - 1;
        let err = parse_lod_tier(&reader, 0, min, max, &mut one_short)
            .expect_err("one byte short is a typed error");
        assert!(matches!(err, Rsc7Error::GeometryOutputBudgetExceeded { .. }));
    }

    #[test]
    fn distinct_records_aliasing_the_same_graphics_bytes_are_charged_per_copy() {
        let min = Vec3::ZERO;
        let max = Vec3::ONE;

        let (one_image, one_graphics) = lod_amplification_image(1, 1, 1, 8);
        let mut wide = RSC7_MAX_GEOMETRY_OUTPUT_BYTES;
        parse_lod_tier(
            &Rsc7VirtualReader::new(&one_image, &one_graphics),
            0,
            min,
            max,
            &mut wide,
        )
        .expect("tier parses")
        .expect("tier present");
        let one_copy = RSC7_MAX_GEOMETRY_OUTPUT_BYTES - wide;

        let (two_image, two_graphics) = lod_amplification_image(2, 2, 2, 8);
        let two_reader = Rsc7VirtualReader::new(&two_image, &two_graphics);
        let mut exact = one_copy * 2;
        let model = parse_lod_tier(&two_reader, 0, min, max, &mut exact)
            .expect("tier parses")
            .expect("tier present");
        assert_eq!(model.submeshes.len(), 2);
        assert_eq!(exact, 0, "two aliasing records retain and charge two copies");

        let mut one_short = one_copy * 2 - 1;
        let err = parse_lod_tier(&two_reader, 0, min, max, &mut one_short)
            .expect_err("aliasing copies are not free");
        assert!(matches!(err, Rsc7Error::GeometryOutputBudgetExceeded { .. }));
    }

    #[test]
    fn output_budget_boundary_is_exact_for_distinct_geometry() {
        let (image, graphics) = lod_amplification_image(4, 4, 4, 8);
        let reader = Rsc7VirtualReader::new(&image, &graphics);
        let min = Vec3::ZERO;
        let max = Vec3::ONE;

        let mut wide = RSC7_MAX_GEOMETRY_OUTPUT_BYTES;
        let model = parse_lod_tier(&reader, 0, min, max, &mut wide)
            .expect("tier parses")
            .expect("tier present");
        assert_eq!(model.submeshes.len(), 4);
        let consumed = RSC7_MAX_GEOMETRY_OUTPUT_BYTES - wide;

        // The exact total budget is accepted...
        let mut exact = consumed;
        let model = parse_lod_tier(&reader, 0, min, max, &mut exact)
            .expect("tier parses at the exact budget")
            .expect("tier present");
        assert_eq!(model.submeshes.len(), 4);
        assert_eq!(exact, 0);

        // ...and one byte less is the typed error, never a silent truncation.
        let mut one_short = consumed - 1;
        match parse_lod_tier(&reader, 0, min, max, &mut one_short) {
            Err(Rsc7Error::GeometryOutputBudgetExceeded { requested, remaining }) => {
                assert!(remaining < requested);
            }
            other => panic!("expected the typed budget error, got {other:?}"),
        }
    }

    #[test]
    fn hostile_count_cannot_allocate_geometry_metadata_past_the_budget() {
        // u32::MAX entries, every one naming a distinct record whose buffers
        // copy nothing (the graphics segment is empty): only metadata is
        // charged. Without metadata accounting this returned thousands of
        // empty submeshes and left the budget untouched.
        let (image, graphics) = lod_amplification_image(u32::MAX, 4096, 4096, 0);
        let reader = Rsc7VirtualReader::new(&image, &graphics);
        let mut budget = 4096usize;
        let err = parse_lod_tier(&reader, 0, Vec3::ZERO, Vec3::ONE, &mut budget)
            .expect_err("the hostile count is stopped by the output budget");
        assert!(matches!(err, Rsc7Error::GeometryOutputBudgetExceeded { .. }));
    }

    #[test]
    fn decode_output_budget_shrinks_with_the_payload() {
        assert_eq!(geometry_output_budget(0), RSC7_MAX_GEOMETRY_OUTPUT_BYTES);
        assert_eq!(
            geometry_output_budget(RSC7_MAX_GEOMETRY_OUTPUT_BYTES / 2),
            RSC7_MAX_GEOMETRY_OUTPUT_BYTES / 2
        );
        assert_eq!(geometry_output_budget(RSC7_MAX_GEOMETRY_OUTPUT_BYTES), 0);
        assert_eq!(geometry_output_budget(RSC7_MAX_GEOMETRY_OUTPUT_BYTES + 1), 0);
    }
}
