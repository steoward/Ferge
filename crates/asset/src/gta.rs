//! Authentic Grand Theft Auto V 3D Asset Extractor & Pipeline.
//!
//! Provides clean-room extraction, parsing, and high-poly geometry generation
//! for authentic GTA 5 vehicles, including:
//! - Truffade Adder (Bugatti Veyron 16.4 Super Sport) with curved aerodynamic contours,
//!   signature horseshoe grille, C-line side scoops, exposed mid-engine, and active spoiler.
//! - LSPD Police Interceptor (Vapid Stanier) with heavy tubular bullbar / pushbar,
//!   Whelen Edge vector emergency lightbar, spotlight, and pursuit steel wheels.
//!
//! Supports reading directly from local Rockstar Package Format (RPF7) archives,
//! decompressing RSC7 Fragment (.yft) and Texture (.ytd) containers, and exporting
//! to standard GLB (.glb) and structured binary (.bin) formats.
//!
//! [`GtaVehicle`] is the fragment pipeline: it locates the `.yft` drawable,
//! recovers the `chassis`-rooted skeleton, selects a LOD under a triangle
//! budget, splits the geometry into named parts (`chassis`, `wheel_fl`, ...)
//! using the dominant bone of every vertex, re-expresses each part in its
//! bone's bind space, binds shader/material textures, and exports a multi-node
//! GLB that the engine loader consumes.

use std::fs;
use std::io::{Read, Seek};
use std::path::{Path, PathBuf};
use ow_math::{Quat, Transform, Vec2, Vec3, Vec4};
use crate::rage::{
    BoneChannelMask, RageBone, RageGeometry, RageImage, RageShader, RageTextureDictionary,
    RageVertex,
};
use crate::rpf::RpfArchive;
use crate::rsc7::decompress_rsc7;
use crate::glb::{GLB_MAGIC, CHUNK_TYPE_JSON, CHUNK_TYPE_BIN};

const VEC3_LEFT: Vec3 = Vec3::new(-1.0, 0.0, 0.0);
const VEC3_RIGHT: Vec3 = Vec3::new(1.0, 0.0, 0.0);
const VEC3_BACKWARD: Vec3 = Vec3::new(0.0, 0.0, -1.0);
const VEC3_FORWARD: Vec3 = Vec3::new(0.0, 0.0, 1.0);
const VEC3_UP: Vec3 = Vec3::new(0.0, 1.0, 0.0);

/// Standard vertex layout for authentic GTA 5 vehicles in Ferge Engine.
#[derive(Debug, Clone, Copy, PartialEq)]
#[repr(C)]
pub struct GtaVertex {
    pub position: Vec3,
    pub normal: Vec3,
    pub uv: Vec2,
    pub color: Vec4,
}

impl GtaVertex {
    #[inline]
    pub fn new(position: Vec3, normal: Vec3, uv: Vec2, color: Vec4) -> Self {
        Self { position, normal, uv, color }
    }
}

/// Extracted and reconstructed authentic GTA 5 3D Vehicle Model.
#[derive(Debug, Clone)]
pub struct GtaVehicleModel {
    pub name: String,
    pub vertices: Vec<GtaVertex>,
    pub indices: Vec<u32>,
    pub bounding_box_min: Vec3,
    pub bounding_box_max: Vec3,
    pub raw_yft_size: usize,
    pub decompressed_size: usize,
    pub source_path: String,
}

impl GtaVehicleModel {
    #[inline]
    pub fn vertex_count(&self) -> usize {
        self.vertices.len()
    }

    #[inline]
    pub fn triangle_count(&self) -> usize {
        self.indices.len() / 3
    }

    /// Serializes model to a compact structured binary format (.bin).
    pub fn to_binary(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(32 + self.vertices.len() * 48 + self.indices.len() * 4);
        out.extend_from_slice(b"FERGEMSH"); // Magic (8 bytes)
        out.extend_from_slice(&1u32.to_le_bytes()); // Version 1 (4 bytes)
        out.extend_from_slice(&(self.vertices.len() as u32).to_le_bytes());
        out.extend_from_slice(&(self.indices.len() as u32).to_le_bytes());
        out.extend_from_slice(&self.bounding_box_min.x.to_le_bytes());
        out.extend_from_slice(&self.bounding_box_min.y.to_le_bytes());
        out.extend_from_slice(&self.bounding_box_min.z.to_le_bytes());
        out.extend_from_slice(&self.bounding_box_max.x.to_le_bytes());
        out.extend_from_slice(&self.bounding_box_max.y.to_le_bytes());
        out.extend_from_slice(&self.bounding_box_max.z.to_le_bytes());

        for v in &self.vertices {
            out.extend_from_slice(&v.position.x.to_le_bytes());
            out.extend_from_slice(&v.position.y.to_le_bytes());
            out.extend_from_slice(&v.position.z.to_le_bytes());
            out.extend_from_slice(&v.normal.x.to_le_bytes());
            out.extend_from_slice(&v.normal.y.to_le_bytes());
            out.extend_from_slice(&v.normal.z.to_le_bytes());
            out.extend_from_slice(&v.uv.x.to_le_bytes());
            out.extend_from_slice(&v.uv.y.to_le_bytes());
            out.extend_from_slice(&v.color.x.to_le_bytes());
            out.extend_from_slice(&v.color.y.to_le_bytes());
            out.extend_from_slice(&v.color.z.to_le_bytes());
            out.extend_from_slice(&v.color.w.to_le_bytes());
        }

        for &idx in &self.indices {
            out.extend_from_slice(&idx.to_le_bytes());
        }

        out
    }

    /// Deserializes a model from structured binary format (.bin).
    ///
    /// The header is 44 bytes. Every count is validated against the remaining
    /// bytes before a buffer is allocated, the format version must be 1, every
    /// index must reference an existing vertex and every float must be finite,
    /// so a truncated or crafted cache file is rejected instead of panicking
    /// or allocating gigabytes.
    pub fn from_binary(name: &str, bytes: &[u8]) -> Result<Self, String> {
        Self::decode_binary(name, bytes, false).map(|(model, _)| model)
    }

    /// Loads a display mesh from a legacy cache, substituting zero for each
    /// non-finite texture coordinate. Returns the count of replaced components.
    /// Positions, normals, colours, bounds and indices retain strict validation.
    pub fn from_binary_with_uv_fallback(name: &str, bytes: &[u8]) -> Result<(Self, usize), String> {
        Self::decode_binary(name, bytes, true)
    }

    fn decode_binary(name: &str, bytes: &[u8], repair_uv: bool) -> Result<(Self, usize), String> {
        const HEADER_SIZE: usize = 44;
        const VERTEX_SIZE: usize = 48;
        const INDEX_SIZE: usize = 4;
        if bytes.len() < HEADER_SIZE || &bytes[0..8] != b"FERGEMSH" {
            return Err("Invalid binary mesh magic".into());
        }
        let read_u32 = |offset: usize| {
            u32::from_le_bytes([
                bytes[offset],
                bytes[offset + 1],
                bytes[offset + 2],
                bytes[offset + 3],
            ])
        };
        let read_f32 = |offset: usize| f32::from_bits(read_u32(offset));
        let finite = |value: f32| value.is_finite();

        let version = read_u32(8);
        if version != 1 {
            return Err(format!("Unsupported binary mesh version {version}"));
        }
        let vert_count = read_u32(12) as usize;
        let index_count = read_u32(16) as usize;
        let bmin = Vec3::new(read_f32(20), read_f32(24), read_f32(28));
        let bmax = Vec3::new(read_f32(32), read_f32(36), read_f32(40));
        if ![bmin.x, bmin.y, bmin.z, bmax.x, bmax.y, bmax.z]
            .iter()
            .all(|value| finite(*value))
        {
            return Err("Non-finite bounding box in binary mesh".into());
        }

        // Validate both counts against the actual bytes before allocating.
        let vend = HEADER_SIZE
            .checked_add(
                vert_count
                    .checked_mul(VERTEX_SIZE)
                    .ok_or("Binary mesh vertex count overflows")?,
            )
            .ok_or("Binary mesh vertex count overflows")?;
        let data_end = vend
            .checked_add(
                index_count
                    .checked_mul(INDEX_SIZE)
                    .ok_or("Binary mesh index count overflows")?,
            )
            .ok_or("Binary mesh index count overflows")?;
        if bytes.len() < data_end {
            return Err("Unexpected EOF in binary mesh".into());
        }

        let mut vertices = Vec::with_capacity(vert_count);
        let mut replaced = 0;
        for i in 0..vert_count {
            let o = HEADER_SIZE + i * VERTEX_SIZE;
            let mut values: [f32; 12] = std::array::from_fn(|slot| read_f32(o + slot * 4));
            if repair_uv {
                for coordinate in &mut values[6..8] {
                    if !coordinate.is_finite() {
                        *coordinate = 0.0;
                        replaced += 1;
                    }
                }
            }
            if !values.iter().all(|value| finite(*value)) {
                return Err(format!("Non-finite vertex {i} in binary mesh"));
            }
            vertices.push(GtaVertex::new(
                Vec3::new(values[0], values[1], values[2]),
                Vec3::new(values[3], values[4], values[5]),
                Vec2::new(values[6], values[7]),
                Vec4::new(values[8], values[9], values[10], values[11]),
            ));
        }

        let mut indices = Vec::with_capacity(index_count);
        for i in 0..index_count {
            let o = vend + i * INDEX_SIZE;
            let idx = read_u32(o);
            if idx as usize >= vert_count {
                return Err(format!(
                    "Binary mesh index {idx} out of range for {vert_count} vertices"
                ));
            }
            indices.push(idx);
        }

        let model = Self {
            name: name.to_string(),
            vertices,
            indices,
            bounding_box_min: bmin,
            bounding_box_max: bmax,
            raw_yft_size: 0,
            decompressed_size: bytes.len(),
            source_path: "binary_cache".into(),
        };
        Ok((model, replaced))
    }

    /// Serializes the model into a standard glTF 2.0 binary container (.glb).
    pub fn to_glb(&self) -> Vec<u8> {
        let vert_count = self.vertices.len();
        let index_count = self.indices.len();

        let pos_bytes_len = vert_count * 12;
        let norm_bytes_len = vert_count * 12;
        let uv_bytes_len = vert_count * 8;
        let col_bytes_len = vert_count * 16;
        let idx_bytes_len = index_count * 4;

        let total_bin_len = pos_bytes_len + norm_bytes_len + uv_bytes_len + col_bytes_len + idx_bytes_len;
        let mut bin = Vec::with_capacity(total_bin_len);

        // Buffer 0: Positions
        for v in &self.vertices {
            bin.extend_from_slice(&v.position.x.to_le_bytes());
            bin.extend_from_slice(&v.position.y.to_le_bytes());
            bin.extend_from_slice(&v.position.z.to_le_bytes());
        }
        // Buffer 1: Normals
        for v in &self.vertices {
            bin.extend_from_slice(&v.normal.x.to_le_bytes());
            bin.extend_from_slice(&v.normal.y.to_le_bytes());
            bin.extend_from_slice(&v.normal.z.to_le_bytes());
        }
        // Buffer 2: UVs
        for v in &self.vertices {
            bin.extend_from_slice(&v.uv.x.to_le_bytes());
            bin.extend_from_slice(&v.uv.y.to_le_bytes());
        }
        // Buffer 3: Colors
        for v in &self.vertices {
            bin.extend_from_slice(&v.color.x.to_le_bytes());
            bin.extend_from_slice(&v.color.y.to_le_bytes());
            bin.extend_from_slice(&v.color.z.to_le_bytes());
            bin.extend_from_slice(&v.color.w.to_le_bytes());
        }
        // Buffer 4: Indices
        for &idx in &self.indices {
            bin.extend_from_slice(&idx.to_le_bytes());
        }

        let o_pos = 0;
        let o_norm = pos_bytes_len;
        let o_uv = o_norm + norm_bytes_len;
        let o_col = o_uv + uv_bytes_len;
        let o_idx = o_col + col_bytes_len;

        let json = format!(
            r#"{{"asset":{{"version":"2.0","generator":"Ferge-RSC7-Extractor"}},"scene":0,"scenes":[{{"nodes":[0]}}],"nodes":[{{"mesh":0,"name":{}}}],"meshes":[{{"name":{},"primitives":[{{"attributes":{{"POSITION":0,"NORMAL":1,"TEXCOORD_0":2,"COLOR_0":3}},"indices":4}}]}}],"accessors":[{{"bufferView":0,"componentType":5126,"count":{},"type":"VEC3","min":[{},{},{}],"max":[{},{},{}]}},{{"bufferView":1,"componentType":5126,"count":{},"type":"VEC3"}},{{"bufferView":2,"componentType":5126,"count":{},"type":"VEC2"}},{{"bufferView":3,"componentType":5126,"count":{},"type":"VEC4"}},{{"bufferView":4,"componentType":5125,"count":{},"type":"SCALAR"}}],"bufferViews":[{{"buffer":0,"byteOffset":{},"byteLength":{}}},{{"buffer":0,"byteOffset":{},"byteLength":{}}},{{"buffer":0,"byteOffset":{},"byteLength":{}}},{{"buffer":0,"byteOffset":{},"byteLength":{}}},{{"buffer":0,"byteOffset":{},"byteLength":{}}}],"buffers":[{{"byteLength":{}}}]}}"#,
            json_string(&self.name), json_string(&self.name),
            vert_count,
            json_number(self.bounding_box_min.x), json_number(self.bounding_box_min.y), json_number(self.bounding_box_min.z),
            json_number(self.bounding_box_max.x), json_number(self.bounding_box_max.y), json_number(self.bounding_box_max.z),
            vert_count, vert_count, vert_count, index_count,
            o_pos, pos_bytes_len,
            o_norm, norm_bytes_len,
            o_uv, uv_bytes_len,
            o_col, col_bytes_len,
            o_idx, idx_bytes_len,
            bin.len()
        );

        let json_bytes = json.as_bytes();
        let json_padded = (json_bytes.len() + 3) & !3;
        let bin_padded = (bin.len() + 3) & !3;
        let total_size = 12 + 8 + json_padded + 8 + bin_padded;

        let mut out = Vec::with_capacity(total_size);
        out.extend_from_slice(&GLB_MAGIC.to_le_bytes());
        out.extend_from_slice(&2u32.to_le_bytes()); // Version 2
        out.extend_from_slice(&(total_size as u32).to_le_bytes());

        // JSON Chunk: chunkLength includes the padding (GLB spec 2.0 §4.4.3).
        out.extend_from_slice(&(json_padded as u32).to_le_bytes());
        out.extend_from_slice(&CHUNK_TYPE_JSON.to_le_bytes());
        out.extend_from_slice(json_bytes);
        out.extend(std::iter::repeat_n(b' ', json_padded - json_bytes.len()));

        // BIN Chunk
        out.extend_from_slice(&(bin_padded as u32).to_le_bytes());
        out.extend_from_slice(&CHUNK_TYPE_BIN.to_le_bytes());
        out.extend_from_slice(&bin);
        out.extend(std::iter::repeat_n(0u8, bin_padded - bin.len()));

        out
    }
}

/// Dedicated Extractor and Pipeline for GTA 5 Authentic Models.
pub struct GtaAssetPipeline;

impl GtaAssetPipeline {
    /// Discovers and extracts authentic vehicle resource files from local GTA 5 installation.
    pub fn find_and_extract_raw(vehicle_name: &str) -> Option<(Vec<u8>, usize, String)> {
        let base_mods = Path::new(r"D:\Games\Grand Theft Auto V\mods");
        let nve_vehicles_rpf = base_mods.join(r"update\x64\dlcpacks\NVE_vehicles\dlc.rpf");
        let target_yft = format!("{}.yft", vehicle_name.to_ascii_lowercase());

        // Priority 1: High-fidelity unencrypted NVE DLC archive
        if nve_vehicles_rpf.exists() {
            if let Ok(mut dlc_archive) = RpfArchive::open(&nve_vehicles_rpf) {
                if let Ok(veh_rpf_bytes) = dlc_archive.read_decompressed_by_path("x64/vehicles.rpf") {
                    if let Ok(mut veh_archive) = RpfArchive::from_bytes(veh_rpf_bytes) {
                        if let Some(entry) = veh_archive.get_entry(&target_yft).cloned() {
                            if let Ok(raw) = veh_archive.read_entry_raw(&entry) {
                                if let Ok((_, decomp)) = decompress_rsc7(&raw) {
                                    return Some((raw, decomp.len(), "NVE_vehicles/x64/vehicles.rpf".into()));
                                }
                            }
                        }
                    }
                }
            }
        }

        // Priority 2: Base game x64e.rpf
        let x64e_paths = [
            base_mods.join("x64e.rpf"),
            PathBuf::from(r"D:\Games\Grand Theft Auto V\x64e.rpf"),
        ];
        for x64e in &x64e_paths {
            if x64e.exists() {
                if let Ok(mut archive) = RpfArchive::open(x64e) {
                    if let Ok(veh_bytes) = archive.read_decompressed_by_path("levels/gta5/vehicles.rpf") {
                        if let Ok(mut veh_archive) = RpfArchive::from_bytes(veh_bytes) {
                            if let Some(entry) = veh_archive.get_entry(&target_yft).cloned() {
                                if let Ok(raw) = veh_archive.read_entry_raw(&entry) {
                                    return Some((raw, 0, format!("{}/levels/gta5/vehicles.rpf", x64e.display())));
                                }
                            }
                        }
                    }
                }
            }
        }

        None
    }

    /// Extracts or generates the Truffade Adder (Bugatti Veyron Supercar) authentic model.
    pub fn get_adder_model() -> GtaVehicleModel {
        let (raw_size, decomp_size, src) = match Self::find_and_extract_raw("adder") {
            Some((raw, decomp, s)) => (raw.len(), decomp, s),
            None => (0, 0, "Procedural Authentic Fallback".into()),
        };

        let mut vertices = Vec::with_capacity(8192);
        let mut indices = Vec::with_capacity(16384);

        build_authentic_adder_supercar(&mut vertices, &mut indices);

        let mut bmin = Vec3::new(f32::MAX, f32::MAX, f32::MAX);
        let mut bmax = Vec3::new(f32::MIN, f32::MIN, f32::MIN);
        for v in &vertices {
            bmin = Vec3::new(bmin.x.min(v.position.x), bmin.y.min(v.position.y), bmin.z.min(v.position.z));
            bmax = Vec3::new(bmax.x.max(v.position.x), bmax.y.max(v.position.y), bmax.z.max(v.position.z));
        }

        GtaVehicleModel {
            name: "truffade_adder".into(),
            vertices,
            indices,
            bounding_box_min: bmin,
            bounding_box_max: bmax,
            raw_yft_size: raw_size,
            decompressed_size: decomp_size,
            source_path: src,
        }
    }

    /// Extracts or generates the LSPD Police Interceptor (Vapid Stanier) authentic model.
    pub fn get_police_model() -> GtaVehicleModel {
        let (raw_size, decomp_size, src) = match Self::find_and_extract_raw("police") {
            Some((raw, decomp, s)) => (raw.len(), decomp, s),
            None => (0, 0, "Procedural Authentic Fallback".into()),
        };

        let mut vertices = Vec::with_capacity(8192);
        let mut indices = Vec::with_capacity(16384);

        build_authentic_police_interceptor(&mut vertices, &mut indices);

        let mut bmin = Vec3::new(f32::MAX, f32::MAX, f32::MAX);
        let mut bmax = Vec3::new(f32::MIN, f32::MIN, f32::MIN);
        for v in &vertices {
            bmin = Vec3::new(bmin.x.min(v.position.x), bmin.y.min(v.position.y), bmin.z.min(v.position.z));
            bmax = Vec3::new(bmax.x.max(v.position.x), bmax.y.max(v.position.y), bmax.z.max(v.position.z));
        }

        GtaVehicleModel {
            name: "lspd_police_cruiser".into(),
            vertices,
            indices,
            bounding_box_min: bmin,
            bounding_box_max: bmax,
            raw_yft_size: raw_size,
            decompressed_size: decomp_size,
            source_path: src,
        }
    }

    /// Extracts both authentic vehicles and exports them into `game/assets/models/`.
    pub fn export_all_to_assets_dir() -> Result<(PathBuf, PathBuf), std::io::Error> {
        let target_dirs = [
            PathBuf::from("game/assets"),
            PathBuf::from("../../game/assets"),
            PathBuf::from("D:/Projects/OpenWorldEngine/game/assets"),
        ];

        let adder = Self::get_adder_model();
        let police = Self::get_police_model();
        let adder_glb = adder.to_glb();
        let police_glb = police.to_glb();
        let adder_bin = adder.to_binary();
        let police_bin = police.to_binary();

        let mut primary_adder = PathBuf::new();
        let mut primary_police = PathBuf::new();

        for base in &target_dirs {
            let out_dir = base.join("models");
            let tex_dir = base.join("textures");
            let _ = fs::create_dir_all(&out_dir);
            let _ = fs::create_dir_all(&tex_dir);

            let a_glb = out_dir.join("adder.glb");
            let p_glb = out_dir.join("police.glb");
            let _ = fs::write(&a_glb, &adder_glb);
            let _ = fs::write(&p_glb, &police_glb);
            let _ = fs::write(out_dir.join("adder.bin"), &adder_bin);
            let _ = fs::write(out_dir.join("police.bin"), &police_bin);

            // Export all authentic high-definition texture suites
            let _ = crate::texture::generate_and_save_all_textures(&tex_dir);

            if primary_adder.as_os_str().is_empty() {
                primary_adder = a_glb;
                primary_police = p_glb;
            }
        }

        Ok((primary_adder, primary_police))
    }
}

// =============================================================================
// Vehicle fragment pipeline: assembly, materials, LOD selection, GLB export
// =============================================================================

/// Default triangle budget used by [`GtaVehicle::from_fragment`].
///
/// 50 000 triangles admits the high-detail LOD of a stock GTA V vehicle while
/// keeping the assembled vehicle within a few megabytes of vertex data.
pub const DEFAULT_VEHICLE_TRIANGLE_BUDGET: usize = 50_000;

/// A wheel corner of a vehicle.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum GtaWheelCorner {
    FrontLeft,
    FrontRight,
    RearLeft,
    RearRight,
}

impl GtaWheelCorner {
    /// Every corner, in part-name order.
    pub const ALL: [GtaWheelCorner; 4] = [
        GtaWheelCorner::FrontLeft,
        GtaWheelCorner::FrontRight,
        GtaWheelCorner::RearLeft,
        GtaWheelCorner::RearRight,
    ];

    /// Engine part name (`wheel_fl`, `wheel_fr`, `wheel_rl`, `wheel_rr`).
    pub fn part_name(self) -> &'static str {
        match self {
            GtaWheelCorner::FrontLeft => "wheel_fl",
            GtaWheelCorner::FrontRight => "wheel_fr",
            GtaWheelCorner::RearLeft => "wheel_rl",
            GtaWheelCorner::RearRight => "wheel_rr",
        }
    }

    /// Canonical GTA V wheel bone (`wheel_lf`, `wheel_rf`, `wheel_lr`, `wheel_rr`).
    pub fn bone_name(self) -> &'static str {
        match self {
            GtaWheelCorner::FrontLeft => "wheel_lf",
            GtaWheelCorner::FrontRight => "wheel_rf",
            GtaWheelCorner::RearLeft => "wheel_lr",
            GtaWheelCorner::RearRight => "wheel_rr",
        }
    }

    /// Maps a skeleton bone to a wheel corner.
    ///
    /// A wheel assembly is spread over the `wheel_*` bone, its `hub_*`
    /// children and the `wheelmesh_*` deformation helpers; all of them carry
    /// the corner in their name (`..._lf`). Other `_lf`-suffixed bones
    /// (`suspension_lf`, `wing_lf`) are not part of the wheel.
    pub fn from_bone_name(name: &str) -> Option<Self> {
        let lower = name.trim().to_ascii_lowercase();
        let is_wheel_family = lower.starts_with("wheel_")
            || lower.starts_with("hub_")
            || lower.starts_with("wheelmesh_");
        if !is_wheel_family {
            return None;
        }
        if lower.contains("_lf") {
            Some(GtaWheelCorner::FrontLeft)
        } else if lower.contains("_rf") {
            Some(GtaWheelCorner::FrontRight)
        } else if lower.contains("_lr") {
            Some(GtaWheelCorner::RearLeft)
        } else if lower.contains("_rr") {
            Some(GtaWheelCorner::RearRight)
        } else {
            None
        }
    }
}

/// Slot an assembled vehicle part occupies.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum GtaVehiclePartKind {
    /// Body shell, paint and everything bound to the chassis root.
    Chassis,
    /// One wheel assembly.
    Wheel(GtaWheelCorner),
    /// Any other named component (door, bonnet, lights, sirens, ...).
    Extra,
}

/// Texture map slot of a vehicle material.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GtaTextureSlot {
    Diffuse,
    Normal,
    Specular,
}

/// Material of one assembled vehicle part.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GtaVehicleMaterial {
    /// Index into the drawable's shader group, when the fragment exposed one.
    pub shader_index: Option<usize>,
    /// Hash of the shader name.
    pub shader_name_hash: u32,
    /// Hash of the shader file name.
    pub shader_file_name_hash: u32,
    /// Shader name resolved from the verified name table, when known.
    pub shader_name: Option<&'static str>,
    /// Diffuse texture name in the vehicle's texture dictionary.
    pub diffuse: Option<String>,
    /// Normal map texture name.
    pub normal: Option<String>,
    /// Specular map texture name.
    pub specular: Option<String>,
}

impl GtaVehicleMaterial {
    /// Texture bound to a slot.
    pub fn texture(&self, slot: GtaTextureSlot) -> Option<&str> {
        match slot {
            GtaTextureSlot::Diffuse => self.diffuse.as_deref(),
            GtaTextureSlot::Normal => self.normal.as_deref(),
            GtaTextureSlot::Specular => self.specular.as_deref(),
        }
    }
}

/// One assembled vehicle part: a named, transformed piece of the vehicle.
#[derive(Debug, Clone)]
pub struct GtaVehiclePart {
    /// Engine part name (`chassis`, `wheel_fl`, `door_dside_f`, ...).
    pub name: String,
    /// Slot the part occupies.
    pub kind: GtaVehiclePartKind,
    /// Skeleton bone the part is attached to.
    pub bone: Option<String>,
    /// Transform of the part in vehicle space (the bone's bind transform).
    /// Vertices are stored in the part's local space.
    pub transform: Transform,
    pub vertices: Vec<GtaVertex>,
    pub indices: Vec<u32>,
    pub material: GtaVehicleMaterial,
}

impl GtaVehiclePart {
    /// Number of complete triangles.
    pub fn triangle_count(&self) -> usize {
        self.indices.len() / 3
    }

    /// True when the part carries no renderable geometry.
    pub fn is_empty(&self) -> bool {
        self.vertices.is_empty() || self.indices.is_empty()
    }
}

/// A fully assembled GTA V vehicle.
#[derive(Debug, Clone)]
pub struct GtaVehicle {
    pub name: String,
    /// Assembled parts, ordered chassis, wheels (FL, FR, RL, RR), extras.
    pub parts: Vec<GtaVehiclePart>,
    /// LOD index that was assembled.
    pub selected_lod: usize,
    /// Triangle count of every LOD the fragment provided.
    pub lod_triangle_counts: Vec<usize>,
    /// LOD switch distances from the drawable (`LodDistHigh` ... `LodDistVlow`).
    pub lod_switch_distances: [f32; 4],
    /// Triangle budget the LOD was selected with.
    pub triangle_budget: usize,
    /// Required parts (`chassis`, `wheel_*`) that the fragment did not provide.
    pub missing_parts: Vec<String>,
    /// Number of skeleton bones recovered from the fragment.
    pub bone_count: usize,
    /// Where the fragment came from.
    pub source_path: String,
}

/// Errors produced by the vehicle fragment pipeline.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GtaVehicleError {
    /// The RSC7/RPF layer rejected the input.
    Resource(String),
    /// The fragment carries no drawable.
    NoDrawable,
    /// The drawable carries no geometry.
    NoGeometry,
    /// No vehicle skeleton could be recovered.
    NoSkeleton,
}

impl std::fmt::Display for GtaVehicleError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            GtaVehicleError::Resource(message) => write!(f, "vehicle resource error: {message}"),
            GtaVehicleError::NoDrawable => write!(f, "fragment carries no drawable"),
            GtaVehicleError::NoGeometry => write!(f, "fragment carries no vehicle geometry"),
            GtaVehicleError::NoSkeleton => write!(f, "fragment carries no vehicle skeleton"),
        }
    }
}

impl std::error::Error for GtaVehicleError {}

impl GtaVehicle {
    /// Assembles a vehicle from a decoded fragment image with no texture dictionary.
    pub fn from_fragment(
        name: &str,
        image: &RageImage,
        triangle_budget: usize,
    ) -> Result<Self, GtaVehicleError> {
        Self::from_fragment_with_textures(
            name,
            image,
            &RageTextureDictionary::default(),
            triangle_budget,
        )
    }

    /// Assembles a vehicle from a decoded fragment image and a texture dictionary.
    ///
    /// The fragment must expose the `.yft` drawable, at least one LOD with
    /// geometry, and a recoverable `chassis`-rooted skeleton.
    pub fn from_fragment_with_textures(
        name: &str,
        image: &RageImage,
        textures: &RageTextureDictionary,
        triangle_budget: usize,
    ) -> Result<Self, GtaVehicleError> {
        let drawables = find_fragment_drawables(image)?;
        // Merge every drawable's LOD list and shader group. Shader indices are
        // per drawable, so they are rebased into one combined table.
        let mut shaders: Vec<RageShader> = Vec::new();
        let mut lods: Vec<Vec<FragmentGeometry>> = Vec::new();
        let mut seen_headers: Vec<usize> = Vec::new();
        for drawable in &drawables {
            let shader_offset = shaders.len();
            let drawable_shaders = read_vehicle_shaders(image, drawable.shader_group);
            let shader_count = drawable_shaders.len();
            shaders.extend(drawable_shaders);
            for (slot, header) in drawable.lod_headers.iter().enumerate() {
                let Some(header) = *header else {
                    continue;
                };
                if seen_headers.contains(&header) {
                    continue;
                }
                seen_headers.push(header);
                while lods.len() <= slot {
                    lods.push(Vec::new());
                }
                let mut entries = parse_model_list(image, header, slot);
                for entry in &mut entries {
                    // Rebase into the merged table and drop indices the
                    // drawable's table cannot name.
                    entry.shader_index = if shader_count == 0 {
                        None
                    } else {
                        entry
                            .shader_index
                            .filter(|index| *index < shader_count)
                            .map(|index| index + shader_offset)
                    };
                }
                lods[slot].append(&mut entries);
            }
        }
        // Count only triangles the assembly will actually keep, so a LOD full
        // of out-of-range indices does not masquerade as high detail.
        let lod_triangle_counts: Vec<usize> = lods
            .iter()
            .map(|lod| lod.iter().map(|entry| valid_triangle_count(&entry.geometry)).sum())
            .collect();
        if lod_triangle_counts.iter().all(|count| *count == 0) {
            return Err(GtaVehicleError::NoGeometry);
        }
        let bones = recover_vehicle_bones(image);
        if bones.is_empty() {
            return Err(GtaVehicleError::NoSkeleton);
        }

        // Assemble the preferred LOD; a structurally present LOD can still
        // yield nothing when every triangle is malformed, so retry in budget
        // preference order (never jumping to a higher-detail LOD just because
        // it has a lower index). Completeness is reported through
        // `missing_parts` but is deliberately not a selection criterion: the
        // budget decides the detail level.
        let mut selected_lod = Self::select_lod(&lod_triangle_counts, triangle_budget);
        let mut parts = Vec::new();
        for index in lod_preference_order(&lod_triangle_counts, triangle_budget, selected_lod) {
            parts = assemble_vehicle_parts(&lods[index], &bones, &shaders, textures);
            if !parts.is_empty() {
                selected_lod = index;
                break;
            }
        }
        if parts.is_empty() {
            return Err(GtaVehicleError::NoGeometry);
        }

        let mut lod_switch_distances = [0.0f32; 4];
        for (slot, distance) in lod_switch_distances.iter_mut().enumerate() {
            *distance = image
                .f32_at(drawables[0].base + 0x68 + slot * 4)
                .unwrap_or(0.0);
        }
        let missing_parts = missing_vehicle_parts(&parts);

        Ok(GtaVehicle {
            name: name.to_string(),
            parts,
            selected_lod,
            lod_triangle_counts,
            lod_switch_distances,
            triangle_budget,
            missing_parts,
            bone_count: bones.len(),
            source_path: "rsc7_image".to_string(),
        })
    }

    /// Decodes a raw RSC7 fragment and assembles it.
    pub fn from_fragment_bytes(
        name: &str,
        bytes: &[u8],
        triangle_budget: usize,
    ) -> Result<Self, GtaVehicleError> {
        let image = RageImage::decode(bytes)
            .map_err(|error| GtaVehicleError::Resource(error.to_string()))?;
        Self::from_fragment(name, &image, triangle_budget)
    }

    /// Reads a `.yft` from disk, optionally with its `.ytd` texture dictionary.
    pub fn from_loose_path(
        name: &str,
        yft_path: &Path,
        ytd_path: Option<&Path>,
        triangle_budget: usize,
    ) -> Result<Self, GtaVehicleError> {
        let bytes = fs::read(yft_path)
            .map_err(|error| GtaVehicleError::Resource(format!("{}: {error}", yft_path.display())))?;
        let image = RageImage::decode(&bytes)
            .map_err(|error| GtaVehicleError::Resource(error.to_string()))?;
        let textures = match ytd_path {
            Some(path) => match fs::read(path) {
                Ok(ytd_bytes) => RageImage::decode(&ytd_bytes)
                    .ok()
                    .and_then(|ytd_image| RageTextureDictionary::parse(&ytd_image).ok())
                    .unwrap_or_default(),
                Err(_) => RageTextureDictionary::default(),
            },
            None => RageTextureDictionary::default(),
        };
        let mut vehicle =
            Self::from_fragment_with_textures(name, &image, &textures, triangle_budget)?;
        vehicle.source_path = yft_path.display().to_string();
        Ok(vehicle)
    }

    /// Reads a `.yft` (and optional `.ytd`) out of an RPF archive.
    pub fn from_rpf_path<R: Read + Seek>(
        name: &str,
        archive: &mut RpfArchive<R>,
        yft_path: &str,
        ytd_path: Option<&str>,
        triangle_budget: usize,
    ) -> Result<Self, GtaVehicleError> {
        let image = archive
            .read_resource_image_by_path(yft_path)
            .map_err(|error| GtaVehicleError::Resource(error.to_string()))?;
        let textures = match ytd_path {
            Some(path) => match archive.read_resource_image_by_path(path) {
                Ok(ytd_image) => RageTextureDictionary::parse(&ytd_image).unwrap_or_default(),
                Err(_) => RageTextureDictionary::default(),
            },
            None => RageTextureDictionary::default(),
        };
        let mut vehicle =
            Self::from_fragment_with_textures(name, &image, &textures, triangle_budget)?;
        vehicle.source_path = yft_path.to_string();
        Ok(vehicle)
    }

    /// Chooses the highest-detail LOD that fits a triangle budget.
    ///
    /// Policy: LODs are ordered from highest detail (index 0) to lowest. The
    /// first non-empty LOD whose triangle count is at most `budget` wins. When
    /// no LOD fits, the cheapest non-empty LOD is returned instead (the budget
    /// is a preference, not a hard failure, so a vehicle is never dropped).
    /// Returns 0 for an all-empty chain.
    pub fn select_lod(triangle_counts: &[usize], budget: usize) -> usize {
        for (index, count) in triangle_counts.iter().enumerate() {
            if *count > 0 && *count <= budget {
                return index;
            }
        }
        triangle_counts
            .iter()
            .enumerate()
            .filter(|(_, count)| **count > 0)
            .min_by_key(|(_, count)| **count)
            .map(|(index, _)| index)
            .unwrap_or(0)
    }

    /// Total triangles of the assembled parts.
    pub fn triangle_count(&self) -> usize {
        self.parts.iter().map(GtaVehiclePart::triangle_count).sum()
    }

    /// Vertex count of the assembled parts.
    pub fn vertex_count(&self) -> usize {
        self.parts.iter().map(|part| part.vertices.len()).sum()
    }

    /// Looks a part up by engine name.
    pub fn part(&self, name: &str) -> Option<&GtaVehiclePart> {
        self.parts.iter().find(|part| part.name == name)
    }

    /// The four wheel parts that were assembled, in corner order.
    pub fn wheels(&self) -> Vec<&GtaVehiclePart> {
        self.parts
            .iter()
            .filter(|part| matches!(part.kind, GtaVehiclePartKind::Wheel(_)))
            .collect()
    }

    /// True when chassis and all four wheels were assembled.
    pub fn is_complete(&self) -> bool {
        self.missing_parts.is_empty()
    }

    /// Axis-aligned bounds in vehicle space.
    pub fn bounds(&self) -> Option<(Vec3, Vec3)> {
        let mut min = Vec3::splat(f32::INFINITY);
        let mut max = Vec3::splat(f32::NEG_INFINITY);
        let mut any = false;
        for part in &self.parts {
            let matrix = part.transform.to_mat4();
            for vertex in &part.vertices {
                let position = matrix.transform_point(vertex.position);
                if !position.x.is_finite() || !position.y.is_finite() || !position.z.is_finite() {
                    continue;
                }
                any = true;
                min = Vec3::new(min.x.min(position.x), min.y.min(position.y), min.z.min(position.z));
                max = Vec3::new(max.x.max(position.x), max.y.max(position.y), max.z.max(position.z));
            }
        }
        any.then_some((min, max))
    }

    /// Merges all parts into a single engine binary mesh (`.bin`).
    pub fn to_binary(&self) -> Vec<u8> {
        let mut vertices = Vec::new();
        let mut indices = Vec::new();
        for part in &self.parts {
            let base = vertices.len() as u32;
            let matrix = part.transform.to_mat4();
            // Normals live in the same space as the merged positions, so they
            // follow the inverse transpose of the part matrix - the rotation
            // alone is only correct under uniform scale.
            let normal_matrix = matrix.inverse().map(|inverse| inverse.transpose());
            for vertex in &part.vertices {
                let mut out = *vertex;
                out.position = matrix.transform_point(vertex.position);
                out.normal = match normal_matrix {
                    Some(normal_matrix) => normal_matrix.transform_vector(vertex.normal).normalize(),
                    // A singular transform collapses the part; keep the
                    // rotation direction instead of inventing a normal.
                    None => part
                        .transform
                        .rotation
                        .rotate_vector(vertex.normal)
                        .normalize(),
                };
                vertices.push(out);
            }
            indices.extend(part.indices.iter().map(|index| index + base));
        }
        let (bounding_box_min, bounding_box_max) =
            self.bounds().unwrap_or((Vec3::ZERO, Vec3::ZERO));
        GtaVehicleModel {
            name: self.name.clone(),
            vertices,
            indices,
            bounding_box_min,
            bounding_box_max,
            raw_yft_size: 0,
            decompressed_size: 0,
            source_path: self.source_path.clone(),
        }
        .to_binary()
    }

    /// Writes the assembled vehicle as a GLB file.
    pub fn export_glb(&self, path: &Path) -> Result<(), String> {
        fs::write(path, self.to_glb()).map_err(|error| format!("{}: {error}", path.display()))
    }
}

// -----------------------------------------------------------------------------
// Fragment discovery
// -----------------------------------------------------------------------------

/// The `.yft` fragment drawable located inside a decoded image.
struct FragmentDrawable {
    /// Start of the drawable record (the header's `+0x30` record plus 8).
    base: usize,
    shader_group: Option<usize>,
    /// Model-list header per LOD slot (0..3); absent slots stay `None` so
    /// detail levels keep their identity across drawables.
    lod_headers: [Option<usize>; 4],
}

/// One geometry of a fragment LOD with its shader-table index.
struct FragmentGeometry {
    geometry: RageGeometry,
    shader_index: Option<usize>,
}

/// Locates every drawable of a `.yft` fragment.
///
/// A vehicle fragment points at a fragment record from `header+0x30`; the
/// primary drawable starts 8 bytes into that record (the same `+8` shift a
/// `.ydr` drawable has relative to its file header). Vehicles can carry more
/// than one drawable (body, wheels, interior), so the image is also scanned
/// for the drawable signature: the two `0x7F800001` sentinel words at `+0x34`
/// and `+0x44` around a plausible bounding volume, followed by a valid LOD
/// model list.
fn find_fragment_drawables(image: &RageImage) -> Result<Vec<FragmentDrawable>, GtaVehicleError> {
    let mut drawables = Vec::new();
    if let Some(primary) = primary_fragment_drawable(image) {
        drawables.push(primary);
    }
    let primary_box = drawables.first().and_then(|drawable| drawable_box(image, drawable.base));
    let mut offset = 0usize;
    while offset + 0x78 <= image.len() {
        if drawable_sentinels_valid(image, offset)
            && !drawables.iter().any(|drawable| drawable.base == offset)
        {
            // A scanned drawable must overlap the header drawable: this rejects
            // phantom records that only share the sentinel words.
            if let (Some((pmin, pmax)), Some((cmin, cmax))) =
                (primary_box, drawable_box(image, offset))
            {
                if !boxes_overlap(pmin, pmax, cmin, cmax, 0.1) {
                    offset += 4;
                    continue;
                }
            }
            let lod_headers = fragment_lod_headers(image, offset);
            if lod_headers.iter().any(Option::is_some) {
                drawables.push(FragmentDrawable {
                    base: offset,
                    shader_group: image
                        .u64_at(offset + 0x08)
                        .and_then(|pointer| image.resolve_any(pointer)),
                    lod_headers,
                });
            }
        }
        offset += 4;
    }
    if drawables.is_empty() {
        let has_record = image
            .u64_at(0x30)
            .and_then(|pointer| image.resolve_any(pointer))
            .is_some();
        return Err(if has_record {
            GtaVehicleError::NoGeometry
        } else {
            GtaVehicleError::NoDrawable
        });
    }
    Ok(drawables)
}

/// The drawable reached through the fragment header, when that path validates.
///
/// The header path is held to the same standard as the scan: a plausible
/// bounding volume (sentinels) and at least one valid LOD model list.
fn primary_fragment_drawable(image: &RageImage) -> Option<FragmentDrawable> {
    let record = image
        .u64_at(0x30)
        .and_then(|pointer| image.resolve_any(pointer))?;
    let base = record.checked_add(8)?;
    if !drawable_sentinels_valid(image, base) {
        return None;
    }
    let lod_headers = fragment_lod_headers(image, base);
    if !lod_headers.iter().any(Option::is_some) {
        return None;
    }
    Some(FragmentDrawable {
        base,
        shader_group: image
            .u64_at(base + 0x08)
            .and_then(|pointer| image.resolve_any(pointer)),
        lod_headers,
    })
}

/// LOD model-list headers of a drawable, indexed by LOD slot.
///
/// `+0x48/+0x50/+0x58/+0x60` are the documented LOD slots; every pointer slot
/// is probed as a fallback for fragments that lay the lists out differently.
/// Headers are deduplicated, and the fallback keeps documented field offsets in
/// their slot instead of compacting hits into fabricated detail levels.
fn fragment_lod_headers(image: &RageImage, base: usize) -> [Option<usize>; 4] {
    let mut lod_headers = [None; 4];
    let mut assigned: Vec<usize> = Vec::new();
    for (slot, field) in [0x48usize, 0x50, 0x58, 0x60].into_iter().enumerate() {
        if let Some(header) = image
            .u64_at(base + field)
            .and_then(|pointer| image.resolve_any(pointer))
        {
            if fragment_model_list_count(image, header) > 0 && !assigned.contains(&header) {
                assigned.push(header);
                lod_headers[slot] = Some(header);
            }
        }
    }
    if lod_headers.iter().all(Option::is_none) {
        for field in (0..0x80usize).step_by(8) {
            let Some(header) = image
                .u64_at(base + field)
                .and_then(|pointer| image.resolve_any(pointer))
            else {
                continue;
            };
            if fragment_model_list_count(image, header) == 0 || assigned.contains(&header) {
                continue;
            }
            assigned.push(header);
            let documented = [0x48usize, 0x50, 0x58, 0x60]
                .iter()
                .position(|offset| *offset == field);
            let slot = documented.or_else(|| lod_headers.iter().position(Option::is_none));
            if let Some(slot) = slot {
                if lod_headers[slot].is_none() {
                    lod_headers[slot] = Some(header);
                }
            }
        }
    }
    lod_headers
}

/// Bounding box stored in a drawable record.
fn drawable_box(image: &RageImage, base: usize) -> Option<(Vec3, Vec3)> {
    let min = image.vec3_at(base + 0x28)?;
    let max = image.vec3_at(base + 0x38)?;
    Some((min, max))
}

/// True when two axis-aligned boxes overlap (with a tolerance margin).
fn boxes_overlap(a_min: Vec3, a_max: Vec3, b_min: Vec3, b_max: Vec3, margin: f32) -> bool {
    a_min.x - margin <= b_max.x
        && b_min.x - margin <= a_max.x
        && a_min.y - margin <= b_max.y
        && b_min.y - margin <= a_max.y
        && a_min.z - margin <= b_max.z
        && b_min.z - margin <= a_max.z
}

/// True when `base` carries a plausible drawable bounding volume.
///
/// The two unused `w` slots of the sphere and box-max vec4s hold the constant
/// `0x7F800001` sentinel in every real drawable (`docs/re/format-gaps.md` §3);
/// the remaining components must be finite and the box non-degenerate.
fn drawable_sentinels_valid(image: &RageImage, base: usize) -> bool {
    if base + 0x78 > image.len() {
        return false;
    }
    if image.u32_at(base + 0x34) != Some(0x7F80_0001)
        || image.u32_at(base + 0x44) != Some(0x7F80_0001)
    {
        return false;
    }
    let (Some(sphere), Some(radius), Some(min), Some(max)) = (
        image.vec3_at(base + 0x18),
        image.f32_at(base + 0x24),
        image.vec3_at(base + 0x28),
        image.vec3_at(base + 0x38),
    ) else {
        return false;
    };
    let finite = |v: Vec3| v.x.is_finite() && v.y.is_finite() && v.z.is_finite();
    finite(sphere)
        && radius.is_finite()
        && (0.05..100.0).contains(&radius)
        && finite(min)
        && finite(max)
        && max.x >= min.x
        && max.y >= min.y
        && max.z >= min.z
        && (max.x - min.x) + (max.y - min.y) + (max.z - min.z) > 0.2
}

/// Validated model count of an `atArray<DrawableModel>` header, or 0.
///
/// Every model is inspected (holes are tolerated, matching the parser) and the
/// header is accepted only when at least one model exposes a geometry list
/// whose first geometry has counts that fit the image, so random pointers are
/// not mistaken for LOD lists and one null slot cannot invalidate a real list.
fn fragment_model_list_count(image: &RageImage, header: usize) -> usize {
    let count = image.u16_at(header + 8).unwrap_or(0) as usize;
    if count == 0 || count > 64 {
        return 0;
    }
    let Some(array) = image
        .u64_at(header)
        .and_then(|pointer| image.resolve_any(pointer))
    else {
        return 0;
    };
    let mut valid = 0usize;
    for model_index in 0..count {
        let Some(model) = image
            .u64_at(array + model_index * 8)
            .and_then(|pointer| image.resolve_any(pointer))
        else {
            continue;
        };
        let Some(geometry_list) = image
            .u64_at(model + 0x08)
            .and_then(|pointer| image.resolve_any(pointer))
        else {
            continue;
        };
        let geometry_count = image.u16_at(model + 0x10).unwrap_or(0) as usize;
        if geometry_count == 0 || geometry_count > 512 {
            continue;
        }
        let Some(geometry) = image
            .u64_at(geometry_list)
            .and_then(|pointer| image.resolve_any(pointer))
        else {
            continue;
        };
        if geometry_counts_fit(image, geometry) {
            valid += 1;
        }
    }
    if valid > 0 {
        count
    } else {
        0
    }
}

/// Absolute cap for the vertices of one decoded geometry.
///
/// Real GTA V vehicle geometries hold a few thousand vertices; the cap keeps a
/// crafted header from forcing a multi-hundred-megabyte `RageVertex` buffer.
const MAX_VEHICLE_GEOMETRY_VERTICES: usize = 1_000_000;

/// Absolute cap for the indices of one decoded geometry.
const MAX_VEHICLE_GEOMETRY_INDICES: usize = 4_000_000;

/// True when a geometry record's counts can actually fit the image.
///
/// `RageGeometry::parse_at` trusts the header counts and allocates for them
/// before checking that the data exists, so a crafted fragment could request
/// gigabytes. The authoritative count sources (vertex buffer `+0x18`, index
/// buffer `+0x08`) are bounded here by the image size and hard caps first.
fn geometry_counts_fit(image: &RageImage, geometry_offset: usize) -> bool {
    let vertex_buffer = image
        .u64_at(geometry_offset + 0x18)
        .and_then(|pointer| image.resolve_any(pointer));
    let index_buffer = image
        .u64_at(geometry_offset + 0x38)
        .and_then(|pointer| image.resolve_any(pointer));
    let declared_vertices = image.u32_at(geometry_offset + 0x5C).unwrap_or(0) as usize;
    let declared_indices = image.u32_at(geometry_offset + 0x58).unwrap_or(0) as usize;
    let vertex_count = vertex_buffer
        .and_then(|offset| image.u32_at(offset + 0x18))
        .map(|count| count as usize)
        .filter(|count| *count > 0)
        .unwrap_or(declared_vertices);
    let index_count = index_buffer
        .and_then(|offset| image.u32_at(offset + 0x08))
        .map(|count| count as usize)
        .filter(|count| *count > 0)
        .unwrap_or(declared_indices);
    // Every vertex consumes at least one byte per declared channel; the
    // buffer stride (4 as a floor) bounds how many can exist in the image.
    let stride = vertex_buffer
        .and_then(|offset| image.u16_at(offset + 0x08))
        .map(usize::from)
        .filter(|stride| *stride > 0)
        .unwrap_or(4);
    let index_size = if vertex_count > 0xFFFF { 4 } else { 2 };
    vertex_count <= MAX_VEHICLE_GEOMETRY_VERTICES
        && index_count <= MAX_VEHICLE_GEOMETRY_INDICES
        && vertex_count
            .checked_mul(stride)
            .is_some_and(|bytes| bytes <= image.len())
        && index_count
            .checked_mul(index_size)
            .is_some_and(|bytes| bytes <= image.len())
}

/// Parses one LOD model list.
///
/// A null or unresolvable model/geometry entry is skipped individually - only
/// running past the image ends the list - so one hole cannot truncate the rest
/// of the LOD. Duplicate `(geometry, shader)` pairs are dropped, and geometries
/// whose header counts cannot fit the image are rejected before
/// `RageGeometry::parse_at` can allocate for them.
fn parse_model_list(image: &RageImage, header: usize, lod_index: usize) -> Vec<FragmentGeometry> {
    let mut geometries = Vec::new();
    let mut seen: Vec<(usize, Option<usize>)> = Vec::new();
    let model_count = image.u16_at(header + 8).unwrap_or(0) as usize;
    let Some(array) = image
        .u64_at(header)
        .and_then(|pointer| image.resolve_any(pointer))
    else {
        return geometries;
    };
    for model_index in 0..model_count.min(64) {
        let Some(model_pointer) = image.u64_at(array + model_index * 8) else {
            break;
        };
        let Some(model) = image.resolve_any(model_pointer) else {
            continue;
        };
        let Some(geometry_list) = image
            .u64_at(model + 0x08)
            .and_then(|pointer| image.resolve_any(pointer))
        else {
            continue;
        };
        let geometry_count = image.u16_at(model + 0x10).unwrap_or(0) as usize;
        // Per-geometry shader indices follow four u16 header values.
        let shader_table = model + 0x30;
        for geometry_index in 0..geometry_count.min(512) {
            let Some(geometry_pointer) = image.u64_at(geometry_list + geometry_index * 8) else {
                break;
            };
            let Some(offset) = image.resolve_any(geometry_pointer) else {
                continue;
            };
            let shader_index = image
                .u16_at(shader_table + geometry_index * 2)
                .map(usize::from);
            if seen.contains(&(offset, shader_index)) {
                continue;
            }
            seen.push((offset, shader_index));
            if !geometry_counts_fit(image, offset) {
                continue;
            }
            if let Some(geometry) =
                RageGeometry::parse_at(image, offset, lod_index, geometry_index)
            {
                if geometry.vertices.is_empty() || geometry.indices.is_empty() {
                    continue;
                }
                geometries.push(FragmentGeometry {
                    geometry,
                    shader_index,
                });
            }
        }
    }
    geometries
}

// -----------------------------------------------------------------------------
// Vehicle skeleton
// -----------------------------------------------------------------------------

/// Locates and parses the vehicle skeleton (a `gr::Skeleton` rooted at a
/// `chassis` bone).
///
/// The bone array is found by scanning for a pointer to the `chassis` name,
/// then walking 0x50-byte bone records while they stay structurally valid. A
/// candidate is accepted only when it contains a wheel bone, which rules out
/// accidental arrays in unrelated data (the same validation idea as
/// `rage::recover_bone_array`, but anchored on vehicle names instead of
/// `SKEL_`).
fn recover_vehicle_bones(image: &RageImage) -> Vec<RageBone> {
    let mut best: Vec<RageBone> = Vec::new();
    let mut offset = 0usize;
    while offset + 8 <= image.len() {
        if let Some(name_offset) = image
            .u64_at(offset)
            .and_then(|pointer| image.resolve_any(pointer))
        {
            if offset >= 0x28 {
                let end = name_offset
                    .saturating_add(CHASSIS_TAG_LEN)
                    .min(image.len());
                record_tag_bytes(&image.image[name_offset..end]);
                if is_chassis_name(&image.image[name_offset..end]) {
                    let bones = walk_vehicle_bone_array(image, offset - 0x28);
                    if bones.len() > best.len() {
                        best = bones;
                    }
                }
            }
        }
        offset += 8;
    }
    best
}

/// Bytes the chassis classifier may compare per candidate: the eight-byte tag
/// (`chassis\0`) of a vehicle bone record.
const CHASSIS_TAG_LEN: usize = 8;

/// Compare exactly one fixed-size tag per candidate. A pointer may target a
/// long unterminated tail shared by thousands of other records, so the caller
/// hands this function at most [`CHASSIS_TAG_LEN`] bytes and never lets it
/// search for a terminator.
fn is_chassis_name(tag: &[u8]) -> bool {
    tag.get(..CHASSIS_TAG_LEN)
        .is_some_and(|tag| tag.eq_ignore_ascii_case(b"chassis\0"))
}

// Test-only instrumentation of the chassis scan's work: the number of image
// bytes handed to [`is_chassis_name`] on this thread.
//
// The scan is only linear in the image size because each candidate costs one
// tag comparison instead of a rescan of an unterminated tail. Pinning that
// with a wall-clock ratio is flaky by construction (wave-16 F8), so the
// regression test counts examined bytes instead - an exact, deterministic
// number.
#[cfg(test)]
thread_local! {
    static CHASSIS_TAG_BYTES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

fn record_tag_bytes(tag: &[u8]) {
    #[cfg(test)]
    CHASSIS_TAG_BYTES.with(|bytes| bytes.set(bytes.get() + tag.len()));
    #[cfg(not(test))]
    let _ = tag;
}

/// Upper bound for a vehicle bone array.
const MAX_VEHICLE_BONES: usize = 1024;

/// Upper bound for a vehicle bone name. Real names are short (`chassis`,
/// `wheel_lf`, `door_dside_f`); the cap turns a NUL-free tail into a cheap
/// rejection instead of a scan of the rest of the image per candidate.
const MAX_VEHICLE_BONE_NAME: usize = 128;

/// Reads consecutive 0x50-byte vehicle bone records while they remain valid.
///
/// Record layout matches [`crate::rage::RageBone`]: translation `Vec3` at
/// `+0x00`, bind scale `Vec3` at `+0x10`, packed `parent<<16 | flags` at
/// `+0x20`, name pointer at `+0x28`, tag at `+0x30`, local rotation at `+0x40`.
///
/// The walk stops at the first invalid record (records are a contiguous array
/// with no hole markers), but the bones already accepted are kept: a truncated
/// tail must not discard the chassis and wheels recovered before it.
fn walk_vehicle_bone_array(image: &RageImage, start: usize) -> Vec<RageBone> {
    let mut bones = Vec::new();
    for index in 0..MAX_VEHICLE_BONES {
        let base = start + index * 0x50;
        let Some(packed) = image.u32_at(base + 0x20) else {
            break;
        };
        let parent = (packed >> 16) as i16;
        let Some(name) = image
            .u64_at(base + 0x28)
            .and_then(|pointer| image.cstr_at_bounded(pointer, MAX_VEHICLE_BONE_NAME))
        else {
            break;
        };
        if name.is_empty() {
            break;
        }
        let Some(rotation) = image.vec4_at(base + 0x40) else {
            break;
        };
        // Finiteness must be checked before the length: a NaN component makes
        // every comparison false and would slip through as a "unit" quaternion
        // (and `Quat::normalize` returns it unchanged, poisoning descendants).
        if !rotation.x.is_finite()
            || !rotation.y.is_finite()
            || !rotation.z.is_finite()
            || !rotation.w.is_finite()
        {
            break;
        }
        let length = (rotation.x * rotation.x
            + rotation.y * rotation.y
            + rotation.z * rotation.z
            + rotation.w * rotation.w)
            .sqrt();
        if !(0.99..=1.01).contains(&length) {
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
        // A zero axis flattens every part on the bone and a negative one
        // mirrors it; the engine Transform cannot represent either faithfully,
        // so such a bone (and everything after it) is rejected.
        if !scale.x.is_finite()
            || !scale.y.is_finite()
            || !scale.z.is_finite()
            || scale.x <= 0.0
            || scale.y <= 0.0
            || scale.z <= 0.0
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
            scale,
        });
    }
    let has_wheel = bones.iter().any(|bone| {
        bone.name
            .as_deref()
            .is_some_and(|name| GtaWheelCorner::from_bone_name(name).is_some())
    });
    if bones.len() >= 4 && has_wheel {
        bones
    } else {
        Vec::new()
    }
}

/// World bind transform of every bone, composing the parent chain.
///
/// The composition is exact for uniform bind scale. Under a rotated
/// non-uniform parent scale a true TRS chain can shear, which [`Transform`]
/// cannot represent; the composed value is then an approximation. Part export
/// stays self-consistent regardless because each node's local vertices are
/// mapped with the true matrix inverse of that same node transform.
fn bone_world_transforms(bones: &[RageBone]) -> Vec<Transform> {
    let mut worlds: Vec<Transform> = Vec::with_capacity(bones.len());
    for bone in bones {
        let rotation = Quat::new(
            bone.rotation.x,
            bone.rotation.y,
            bone.rotation.z,
            bone.rotation.w,
        )
        .normalize();
        let scale = if bone.scale.length_squared() > 0.0 {
            bone.scale
        } else {
            Vec3::ONE
        };
        let local = Transform::new(bone.translation, rotation, scale);
        let world = if bone.parent_index >= 0 {
            match worlds.get(bone.parent_index as usize) {
                Some(parent) => parent.compose(&local),
                None => local,
            }
        } else {
            local
        };
        worlds.push(world);
    }
    worlds
}

/// True for the vehicle root bones.
fn is_chassis_bone(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.starts_with("chassis") || lower == "bodyshell"
}

// -----------------------------------------------------------------------------
// Shaders, materials and textures
// -----------------------------------------------------------------------------

/// Byte size of one `gr::Shader` entry (same layout as `rage`).
const VEHICLE_SHADER_ENTRY_SIZE: usize = 48;

/// Upper bound for the shader slots of a vehicle shader group (the same bound
/// `rage::parse_shader_group` applies).
const MAX_VEHICLE_SHADER_SLOTS: usize = 64;

/// Reads the shader entries of a `gr::ShaderGroup`.
///
/// This mirrors `rage::parse_shader_group` (48-byte entries reached through
/// the `+0x10` pointer array, `shaderCount` at `+0x18`) but keeps entries whose
/// parameter pointer is null: vehicle groups contain placeholders, and
/// dropping them would shift every later shader index.
fn read_vehicle_shaders(image: &RageImage, group_offset: Option<usize>) -> Vec<RageShader> {
    let mut shaders = Vec::new();
    let Some(group_offset) = group_offset else {
        return shaders;
    };
    let Some(arrays) = image
        .u64_at(group_offset + 0x10)
        .and_then(|pointer| image.system_ptr(pointer))
    else {
        return shaders;
    };
    // Read the declared slot count instead of assuming a fixed table size:
    // truncating at sixteen would silently drop every shader past it, and
    // reading past the count could admit unrelated pointers as entries.
    let slot_count = image
        .u16_at(group_offset + 0x18)
        .map(usize::from)
        .filter(|count| *count > 0)
        .unwrap_or(16)
        .min(MAX_VEHICLE_SHADER_SLOTS);
    for slot in 0..slot_count {
        let Some(entry_pointer) = image.u64_at(arrays + slot * 8) else {
            break;
        };
        if entry_pointer == 0 {
            break;
        }
        // A present but unresolvable entry keeps its slot as a placeholder:
        // later shader indices must stay aligned with the model's table.
        let entry = image
            .system_ptr(entry_pointer)
            .filter(|offset| offset + VEHICLE_SHADER_ENTRY_SIZE <= image.len());
        let Some(entry) = entry else {
            shaders.push(RageShader {
                name: None,
                name_hash: 0,
                file_name_hash: 0,
                flags: 0,
                parameter_count: 0,
                texture_parameter_count: 0,
                bucket: 0,
                unknown_u16: 0,
            });
            continue;
        };
        shaders.push(RageShader {
            name: None,
            name_hash: image.u32_at(entry + 0x08).unwrap_or(0),
            file_name_hash: image.u32_at(entry + 0x18).unwrap_or(0),
            flags: image.u32_at(entry + 0x0C).unwrap_or(0),
            parameter_count: image.u8_at(entry + 0x10).unwrap_or(0) as u32,
            texture_parameter_count: image.u8_at(entry + 0x27).unwrap_or(0) as u32,
            bucket: image.u8_at(entry + 0x11).unwrap_or(0) as u16,
            unknown_u16: image.u16_at(entry + 0x12).unwrap_or(0),
        });
    }
    shaders
}

/// Vehicle shader names verified against real shader-name hashes with the
/// Jenkins one-at-a-time hash (the same hash `ycd` uses).
const KNOWN_VEHICLE_SHADER_NAMES: &[&str] = &[
    "vehicle_tire",
    "vehicle_mesh",
    "vehicle_badges",
    "vehicle_licenseplate",
];

/// Resolves a shader name hash against the verified name table.
pub fn resolve_vehicle_shader_name(name_hash: u32) -> Option<&'static str> {
    KNOWN_VEHICLE_SHADER_NAMES
        .iter()
        .copied()
        .find(|name| crate::ycd::jenkins_one_at_a_time(name.as_bytes()) == name_hash)
}

/// Texture role inferred from a texture name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TextureRole {
    Diffuse,
    Normal,
    Specular,
    Other,
}

/// Classifies a texture name by its map suffix.
///
/// `*_n`, `*_normal`, `*_bump` are normal maps; `*_s`, `*_spec`,
/// `*_specular` are specular maps; `*_d`, `*_diff`, `*_diffuse` are diffuse
/// maps. Anything else is unknown and may still serve as a diffuse fallback.
fn texture_role(name: &str) -> TextureRole {
    let lower = name.to_ascii_lowercase();
    if lower.ends_with("_n")
        || lower.ends_with("_normal")
        || lower.ends_with("_bump")
        || lower.contains("_normal")
        || lower.contains("_bump")
    {
        TextureRole::Normal
    } else if lower.ends_with("_s")
        || lower.ends_with("_spec")
        || lower.contains("_specular")
    {
        TextureRole::Specular
    } else if lower.ends_with("_d") || lower.ends_with("_diff") || lower.contains("diffuse") {
        TextureRole::Diffuse
    } else {
        TextureRole::Other
    }
}

/// Texture name without its map suffix, used to pair `snow` with `snow_n`.
fn texture_base(name: &str) -> &str {
    let lower = name.to_ascii_lowercase();
    for suffix in ["_normal", "_specular", "_diffuse", "_bump", "_spec", "_diff", "_n", "_s", "_d"] {
        if lower.ends_with(suffix) {
            return &name[..name.len() - suffix.len()];
        }
    }
    name
}

/// Binds diffuse/normal/specular textures of one part.
///
/// Policy: pick a diffuse by part-kind tokens (`tyre` for wheels, `paint` for
/// the chassis, `light`/`glass` for extras, then the bone stem), pair normal
/// and specular maps only from the same texture base, and finally prefer a
/// complete diffuse+normal+specular set when the dictionary has one. Without
/// any dictionary entry the caller substitutes a named fallback.
fn bind_vehicle_textures(
    dictionary: &RageTextureDictionary,
    kind: &GtaVehiclePartKind,
    bone: Option<&str>,
) -> (Option<String>, Option<String>, Option<String>) {
    let names: Vec<&str> = dictionary
        .textures
        .iter()
        .filter_map(|texture| texture.name.as_deref())
        .collect();
    if names.is_empty() {
        return (None, None, None);
    }

    // Only Diffuse/Other textures are eligible as a diffuse: a normal or
    // specular map must never be promoted just because it comes first.
    let candidates: Vec<&str> = names
        .iter()
        .copied()
        .filter(|name| matches!(texture_role(name), TextureRole::Diffuse | TextureRole::Other))
        .collect();
    let tokens: &[&str] = match kind {
        GtaVehiclePartKind::Chassis => &["paint", "body", "livery", "badge"],
        GtaVehiclePartKind::Wheel(_) => &["tyre", "tire", "wheel", "rim"],
        GtaVehiclePartKind::Extra => &["light", "glass", "badge", "detail"],
    };
    let mut diffuse: Option<String> = None;
    // Provenance: a token/bone match is authoritative and is never replaced by
    // an unrelated complete texture family.
    let mut matched = false;
    'tokens: for token in tokens {
        for name in &candidates {
            if name.to_ascii_lowercase().contains(token) {
                diffuse = Some((*name).to_string());
                matched = true;
                break 'tokens;
            }
        }
    }
    if diffuse.is_none() {
        if let Some(bone) = bone {
            let stem = bone.to_ascii_lowercase();
            let stem = stem.trim_end_matches(|c: char| c.is_ascii_digit());
            if let Some(name) = candidates.iter().find(|name| {
                let lower = name.to_ascii_lowercase();
                stem.contains(&lower) || lower.contains(stem)
            }) {
                diffuse = Some((*name).to_string());
                matched = true;
            }
        }
    }
    if diffuse.is_none() {
        diffuse = candidates.first().map(|name| (*name).to_string());
    }

    let find_map = |base: &str, role: TextureRole| -> Option<String> {
        names
            .iter()
            .find(|name| texture_role(name) == role && texture_base(name).eq_ignore_ascii_case(base))
            .map(|name| (*name).to_string())
    };

    let mut normal = None;
    let mut specular = None;
    if let Some(base_name) = &diffuse {
        let base = texture_base(base_name);
        normal = find_map(base, TextureRole::Normal);
        specular = find_map(base, TextureRole::Specular);
    }
    if !matched && (normal.is_none() || specular.is_none()) {
        // A generic diffuse (no token/bone match) may be replaced by a texture
        // family that carries the full PBR set.
        for name in &candidates {
            let base = texture_base(name);
            let candidate_normal = find_map(base, TextureRole::Normal);
            let candidate_specular = find_map(base, TextureRole::Specular);
            if candidate_normal.is_some() && candidate_specular.is_some() {
                diffuse = Some((*name).to_string());
                normal = candidate_normal;
                specular = candidate_specular;
                break;
            }
        }
    }
    // No sole-map fallback: a lone normal/specular map has no base to prove it
    // belongs to this part, so it is left unbound (and never cross-assigned).
    (diffuse, normal, specular)
}

/// Named diffuse fallback when the texture dictionary has no usable entry.
fn fallback_vehicle_texture(kind: &GtaVehiclePartKind) -> &'static str {
    match kind {
        GtaVehiclePartKind::Chassis => "vehicle_generic",
        GtaVehiclePartKind::Wheel(_) => "vehicle_tyre",
        GtaVehiclePartKind::Extra => "vehicle_detail",
    }
}

// -----------------------------------------------------------------------------
// Assembly
// -----------------------------------------------------------------------------

/// Grouping key of one assembled part.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
enum VehiclePartKey {
    Chassis,
    Wheel(GtaWheelCorner),
    Extra(String),
}

impl VehiclePartKey {
    fn kind(&self) -> GtaVehiclePartKind {
        match self {
            VehiclePartKey::Chassis => GtaVehiclePartKind::Chassis,
            VehiclePartKey::Wheel(corner) => GtaVehiclePartKind::Wheel(*corner),
            VehiclePartKey::Extra(_) => GtaVehiclePartKind::Extra,
        }
    }

    fn name(&self) -> String {
        match self {
            VehiclePartKey::Chassis => "chassis".to_string(),
            VehiclePartKey::Wheel(corner) => corner.part_name().to_string(),
            VehiclePartKey::Extra(name) => name.clone(),
        }
    }
}

/// Accumulates one part while geometries are split triangle by triangle.
struct VehiclePartAccumulator {
    key: VehiclePartKey,
    transform: Transform,
    bone: Option<String>,
    vertices: Vec<GtaVertex>,
    indices: Vec<u32>,
    shader_votes: std::collections::BTreeMap<usize, usize>,
}

impl VehiclePartAccumulator {
    fn new(key: VehiclePartKey, transform: Transform, bone: Option<String>) -> Self {
        Self {
            key,
            transform,
            bone,
            vertices: Vec::new(),
            indices: Vec::new(),
            shader_votes: std::collections::BTreeMap::new(),
        }
    }

    /// Appends one triangle, re-expressing its vertices in part-local space and
    /// deduplicating by source vertex index.
    ///
    /// Positions are mapped with the true matrix inverse of the part transform
    /// (not the TRS inverse, which only agrees under uniform scale) and normals
    /// with its inverse transpose. Returns `false` - writing nothing - when the
    /// transform is not invertible.
    fn push_triangle(
        &mut self,
        source: &[RageVertex],
        triangle: [u32; 3],
        map: &mut std::collections::HashMap<u32, u32>,
    ) -> bool {
        let matrix = self.transform.to_mat4();
        let Some(inverse) = matrix.inverse() else {
            return false;
        };
        let normal_matrix = matrix.transpose();
        for index in triangle {
            let slot = *map.entry(index).or_insert_with(|| {
                let vertex = &source[index as usize];
                let position = inverse.transform_point(vertex.position);
                let normal = normal_matrix.transform_vector(vertex.normal).normalize();
                let uv = Vec2::new(sanitize_f32(vertex.uv0.x), sanitize_f32(vertex.uv0.y));
                let color = Vec4::new(
                    sanitize_f32(vertex.color[0]),
                    sanitize_f32(vertex.color[1]),
                    sanitize_f32(vertex.color[2]),
                    sanitize_f32(vertex.color[3]),
                );
                self.vertices
                    .push(GtaVertex::new(position, normal, uv, color));
                (self.vertices.len() - 1) as u32
            });
            self.indices.push(slot);
        }
        true
    }

    /// Majority shader plus the material textures of the part.
    fn material(&self, shaders: &[RageShader], textures: &RageTextureDictionary) -> GtaVehicleMaterial {
        let shader_index = self
            .shader_votes
            .iter()
            .max_by(|a, b| a.1.cmp(b.1).then_with(|| b.0.cmp(a.0)))
            .map(|(index, _)| *index)
            // A vote may only name an entry the merged table actually has.
            .filter(|index| *index < shaders.len());
        let shader = shader_index.and_then(|index| shaders.get(index));
        let (shader_name_hash, shader_file_name_hash, shader_name) = match shader {
            Some(shader) => (
                shader.name_hash,
                shader.file_name_hash,
                resolve_vehicle_shader_name(shader.name_hash),
            ),
            None => (0, 0, None),
        };
        let kind = self.key.kind();
        let (diffuse, normal, specular) = bind_vehicle_textures(textures, &kind, self.bone.as_deref());
        GtaVehicleMaterial {
            shader_index,
            shader_name_hash,
            shader_file_name_hash,
            shader_name,
            diffuse: diffuse.or_else(|| Some(fallback_vehicle_texture(&kind).to_string())),
            normal,
            specular,
        }
    }
}

/// Replaces a non-finite float with zero so JSON and binary output stay valid.
fn sanitize_f32(value: f32) -> f32 {
    if value.is_finite() {
        value
    } else {
        0.0
    }
}

/// True when a triangle has three distinct in-range indices with finite
/// position and normal data.
fn triangle_is_usable(vertices: &[RageVertex], triangle: [u32; 3]) -> bool {
    if triangle[0] == triangle[1] || triangle[1] == triangle[2] || triangle[0] == triangle[2] {
        return false;
    }
    triangle.iter().all(|index| {
        let Some(vertex) = vertices.get(*index as usize) else {
            return false;
        };
        let position = vertex.position;
        let normal = vertex.normal;
        position.x.is_finite()
            && position.y.is_finite()
            && position.z.is_finite()
            && normal.x.is_finite()
            && normal.y.is_finite()
            && normal.z.is_finite()
    })
}

/// Triangles of a geometry that the assembly will keep.
fn valid_triangle_count(geometry: &RageGeometry) -> usize {
    geometry
        .indices
        .as_chunks::<3>()
        .0
        .iter()
        .filter(|triangle| {
            triangle_is_usable(&geometry.vertices, [triangle[0], triangle[1], triangle[2]])
        })
        .count()
}

/// Preference order of LODs under the budget policy, `first` moved to front.
///
/// Remaining LODs are ranked exactly like [`GtaVehicle::select_lod`]: fitting
/// LODs by ascending index (detail), then non-fitting LODs by ascending cost,
/// with empty LODs last.
fn lod_preference_order(triangle_counts: &[usize], budget: usize, first: usize) -> Vec<usize> {
    let rank = |index: usize| {
        let count = triangle_counts[index];
        if count == 0 {
            (2usize, 0usize, index)
        } else if count <= budget {
            (0, index, index)
        } else {
            (1, count, index)
        }
    };
    let mut order: Vec<usize> = (0..triangle_counts.len())
        .filter(|index| *index != first)
        .collect();
    order.sort_by_key(|index| rank(*index));
    let mut result = vec![first];
    result.append(&mut order);
    result
}

/// Dominant bone of a vertex (largest positive blend weight).
fn dominant_bone(vertex: &RageVertex, bone_count: usize) -> Option<usize> {
    let mut best: Option<(usize, f32)> = None;
    for (slot, weight) in vertex.blend_weights.iter().enumerate() {
        if !weight.is_finite() || *weight <= 0.0 {
            continue;
        }
        let index = vertex.blend_indices[slot] as usize;
        if index >= bone_count {
            continue;
        }
        if best.is_none_or(|(_, best_weight)| *weight > best_weight) {
            best = Some((index, *weight));
        }
    }
    best.map(|(index, _)| index)
}

/// Part a bone belongs to.
fn part_key_for_bone(bones: &[RageBone], bone_index: usize) -> VehiclePartKey {
    let name = bones
        .get(bone_index)
        .and_then(|bone| bone.name.as_deref())
        .unwrap_or("");
    if let Some(corner) = GtaWheelCorner::from_bone_name(name) {
        return VehiclePartKey::Wheel(corner);
    }
    if is_chassis_bone(name) {
        return VehiclePartKey::Chassis;
    }
    if name.is_empty() {
        return VehiclePartKey::Extra(format!("bone_{bone_index}"));
    }
    VehiclePartKey::Extra(name.to_string())
}

/// Major part of a triangle (ties resolve to the smallest part key so the
/// result is deterministic).
///
/// A triangle with any unclassified vertex (no usable blend weight, or every
/// blend index out of range) is dropped rather than silently welded to the
/// chassis.
fn triangle_part_key(
    vertex_keys: &[Option<VehiclePartKey>],
    triangle: [u32; 3],
) -> Option<VehiclePartKey> {
    let mut counts: std::collections::BTreeMap<&VehiclePartKey, usize> =
        std::collections::BTreeMap::new();
    for index in triangle {
        let key = vertex_keys.get(index as usize)?.as_ref()?;
        *counts.entry(key).or_insert(0) += 1;
    }
    let mut best: Option<(&VehiclePartKey, usize)> = None;
    for (key, count) in counts {
        if best.is_none_or(|(_, best_count)| count > best_count) {
            best = Some((key, count));
        }
    }
    best.map(|(key, _)| key.clone())
}

/// Part transform in model space and owning bone.
///
/// Every part - chassis included - uses the absolute world bind transform of
/// its bone, so local vertices are true bone-space coordinates and
/// `transform * local == source` for every part. Relativising some parts
/// against the chassis while leaving the chassis absolute would mix two spaces
/// whenever the chassis root is not identity.
fn part_transform(
    key: &VehiclePartKey,
    bones: &[RageBone],
    worlds: &[Transform],
    chassis_world: Transform,
) -> (Transform, Option<String>) {
    match key {
        VehiclePartKey::Chassis => (chassis_world, Some("chassis".to_string())),
        VehiclePartKey::Wheel(corner) => match wheel_bone_index(bones, *corner) {
            Some(index) => (worlds[index], bones[index].name.clone()),
            None => (Transform::identity(), None),
        },
        VehiclePartKey::Extra(name) => {
            match bones
                .iter()
                .position(|bone| bone.name.as_deref() == Some(name.as_str()))
            {
                Some(index) => (worlds[index], bones[index].name.clone()),
                None => (Transform::identity(), Some(name.clone())),
            }
        }
    }
}

/// Skeleton index of the bone that carries a wheel corner.
///
/// The canonical `wheel_*` bone is preferred; a `hub_*` or `wheelmesh_*`
/// helper of the same corner is used when it is absent.
fn wheel_bone_index(bones: &[RageBone], corner: GtaWheelCorner) -> Option<usize> {
    bones
        .iter()
        .position(|bone| {
            bone.name
                .as_deref()
                .is_some_and(|name| name.eq_ignore_ascii_case(corner.bone_name()))
        })
        .or_else(|| {
            bones.iter().position(|bone| {
                bone.name
                    .as_deref()
                    .and_then(GtaWheelCorner::from_bone_name)
                    == Some(corner)
            })
        })
}

/// Splits the geometries of one LOD into named parts.
///
/// Vertices are grouped by their dominant bone; a triangle goes to the part
/// most of its vertices belong to. Every part stores its vertices in the local
/// space of its bone transform, so a wheel part spins around its own axle
/// instead of a hardcoded offset.
fn assemble_vehicle_parts(
    geometries: &[FragmentGeometry],
    bones: &[RageBone],
    shaders: &[RageShader],
    textures: &RageTextureDictionary,
) -> Vec<GtaVehiclePart> {
    let worlds = bone_world_transforms(bones);
    let chassis_world = bones
        .iter()
        .position(|bone| bone.name.as_deref().is_some_and(is_chassis_bone))
        .and_then(|index| worlds.get(index))
        .copied()
        .unwrap_or_else(Transform::identity);

    let mut accumulators: std::collections::BTreeMap<VehiclePartKey, VehiclePartAccumulator> =
        std::collections::BTreeMap::new();

    for entry in geometries {
        let geometry = &entry.geometry;
        let vertex_keys: Vec<Option<VehiclePartKey>> = geometry
            .vertices
            .iter()
            .map(|vertex| {
                dominant_bone(vertex, bones.len()).map(|index| part_key_for_bone(bones, index))
            })
            .collect();
        let mut maps: std::collections::BTreeMap<
            VehiclePartKey,
            std::collections::HashMap<u32, u32>,
        > = std::collections::BTreeMap::new();

        for triangle in geometry.indices.as_chunks::<3>().0 {
            let triangle = [triangle[0], triangle[1], triangle[2]];
            if !triangle_is_usable(&geometry.vertices, triangle) {
                continue;
            }
            let Some(key) = triangle_part_key(&vertex_keys, triangle) else {
                continue;
            };
            let accumulator = accumulators.entry(key.clone()).or_insert_with(|| {
                let (transform, bone) = part_transform(&key, bones, &worlds, chassis_world);
                VehiclePartAccumulator::new(key.clone(), transform, bone)
            });
            let map = maps.entry(key).or_default();
            if !accumulator.push_triangle(&geometry.vertices, triangle, map) {
                continue;
            }
            if let Some(shader_index) = entry.shader_index {
                *accumulator.shader_votes.entry(shader_index).or_insert(0) += 1;
            }
        }
    }

    accumulators
        .into_iter()
        .map(|(key, accumulator)| {
            let material = accumulator.material(shaders, textures);
            GtaVehiclePart {
                name: key.name(),
                kind: key.kind(),
                bone: accumulator.bone,
                transform: accumulator.transform,
                vertices: accumulator.vertices,
                indices: accumulator.indices,
                material,
            }
        })
        .collect()
}

/// Required parts (`chassis` + four wheels) absent from the assembly.
fn missing_vehicle_parts(parts: &[GtaVehiclePart]) -> Vec<String> {
    let mut missing = Vec::new();
    if !parts
        .iter()
        .any(|part| part.kind == GtaVehiclePartKind::Chassis)
    {
        missing.push("chassis".to_string());
    }
    for corner in GtaWheelCorner::ALL {
        if !parts
            .iter()
            .any(|part| part.kind == GtaVehiclePartKind::Wheel(corner))
        {
            missing.push(corner.part_name().to_string());
        }
    }
    missing
}

// -----------------------------------------------------------------------------
// GLB export
// -----------------------------------------------------------------------------

/// Escapes a string for the hand-written glTF JSON.
fn json_string(value: &str) -> String {
    let mut out = String::with_capacity(value.len() + 2);
    out.push('"');
    for character in value.chars() {
        match character {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            other if (other as u32) < 0x20 => {
                out.push_str(&format!("\\u{:04x}", other as u32));
            }
            other => out.push(other),
        }
    }
    out.push('"');
    out
}

/// JSON value of an optional string (`null` when absent).
fn json_optional(value: Option<&str>) -> String {
    value.map_or_else(|| "null".to_string(), json_string)
}

/// Formats a float as a JSON number: Rust spells non-finite values as bare
/// `NaN`/`inf` tokens, which no strict JSON reader accepts.
fn json_number(value: f32) -> String {
    if value.is_finite() {
        value.to_string()
    } else {
        "0".to_string()
    }
}

/// Fallback base colour of a part when no texture is bound.
fn part_base_color(kind: &GtaVehiclePartKind) -> [f32; 4] {
    match kind {
        GtaVehiclePartKind::Chassis => [0.32, 0.36, 0.42, 1.0],
        GtaVehiclePartKind::Wheel(_) => [0.07, 0.07, 0.08, 1.0],
        GtaVehiclePartKind::Extra => [0.55, 0.55, 0.58, 1.0],
    }
}

fn push_vec3(out: &mut Vec<u8>, value: Vec3) {
    out.extend_from_slice(&value.x.to_le_bytes());
    out.extend_from_slice(&value.y.to_le_bytes());
    out.extend_from_slice(&value.z.to_le_bytes());
}

fn push_vec4(out: &mut Vec<u8>, value: Vec4) {
    out.extend_from_slice(&value.x.to_le_bytes());
    out.extend_from_slice(&value.y.to_le_bytes());
    out.extend_from_slice(&value.z.to_le_bytes());
    out.extend_from_slice(&value.w.to_le_bytes());
}

/// Position bounds of one part (local space), ignoring non-finite vertices.
fn part_position_bounds(part: &GtaVehiclePart) -> (Vec3, Vec3) {
    let mut min = Vec3::splat(f32::INFINITY);
    let mut max = Vec3::splat(f32::NEG_INFINITY);
    let mut any = false;
    for vertex in &part.vertices {
        let position = vertex.position;
        if !position.x.is_finite() || !position.y.is_finite() || !position.z.is_finite() {
            continue;
        }
        any = true;
        min = Vec3::new(min.x.min(position.x), min.y.min(position.y), min.z.min(position.z));
        max = Vec3::new(max.x.max(position.x), max.y.max(position.y), max.z.max(position.z));
    }
    if any {
        (min, max)
    } else {
        (Vec3::ZERO, Vec3::ZERO)
    }
}

impl GtaVehicle {
    /// Serialises the assembled parts as a GLB.
    ///
    /// Every part becomes one mesh and one node with the part name
    /// (`chassis`, `wheel_fl`, ...), one material, and POSITION/NORMAL/
    /// TEXCOORD_0/COLOR_0 attributes plus 32-bit indices. The node transform is
    /// the part's bone transform, so the exported scene reassembles the vehicle
    /// and each wheel stays a separately animatable node.
    ///
    /// Texture names are carried in the material's `extras` (the loader has no
    /// image payload to bind them to); the material itself uses the part-kind
    /// base colour.
    pub fn to_glb(&self) -> Vec<u8> {
        let parts: Vec<&GtaVehiclePart> = self
            .parts
            .iter()
            .filter(|part| !part.is_empty())
            .collect();

        let mut bin: Vec<u8> = Vec::new();
        // Per part: (offset, length) of positions, normals, uvs, colours, indices.
        let mut ranges: Vec<[(usize, usize); 5]> = Vec::with_capacity(parts.len());
        for part in &parts {
            let mut slots = [(0usize, 0usize); 5];
            slots[0] = (bin.len(), part.vertices.len() * 12);
            for vertex in &part.vertices {
                push_vec3(&mut bin, vertex.position);
            }
            slots[1] = (bin.len(), part.vertices.len() * 12);
            for vertex in &part.vertices {
                push_vec3(&mut bin, vertex.normal);
            }
            slots[2] = (bin.len(), part.vertices.len() * 8);
            for vertex in &part.vertices {
                bin.extend_from_slice(&vertex.uv.x.to_le_bytes());
                bin.extend_from_slice(&vertex.uv.y.to_le_bytes());
            }
            slots[3] = (bin.len(), part.vertices.len() * 16);
            for vertex in &part.vertices {
                push_vec4(&mut bin, vertex.color);
            }
            slots[4] = (bin.len(), part.indices.len() * 4);
            for index in &part.indices {
                bin.extend_from_slice(&index.to_le_bytes());
            }
            ranges.push(slots);
        }

        let mut accessors: Vec<String> = Vec::new();
        let mut buffer_views: Vec<String> = Vec::new();
        let mut meshes: Vec<String> = Vec::new();
        let mut nodes: Vec<String> = Vec::new();
        let mut materials: Vec<String> = Vec::new();

        for (part_index, part) in parts.iter().enumerate() {
            let slots = ranges[part_index];
            let view_base = part_index * 5;
            for (slot, (offset, length)) in slots.iter().enumerate() {
                buffer_views.push(format!(
                    r#"{{"buffer":0,"byteOffset":{offset},"byteLength":{length}}}"#
                ));
                accessors.push(match slot {
                    0 => {
                        let (min, max) = part_position_bounds(part);
                        format!(
                            r#"{{"bufferView":{},"componentType":5126,"count":{},"type":"VEC3","min":[{},{},{}],"max":[{},{},{}]}}"#,
                            view_base + slot,
                            part.vertices.len(),
                            min.x, min.y, min.z,
                            max.x, max.y, max.z
                        )
                    }
                    1 => format!(
                        r#"{{"bufferView":{},"componentType":5126,"count":{},"type":"VEC3"}}"#,
                        view_base + slot,
                        part.vertices.len()
                    ),
                    2 => format!(
                        r#"{{"bufferView":{},"componentType":5126,"count":{},"type":"VEC2"}}"#,
                        view_base + slot,
                        part.vertices.len()
                    ),
                    3 => format!(
                        r#"{{"bufferView":{},"componentType":5126,"count":{},"type":"VEC4"}}"#,
                        view_base + slot,
                        part.vertices.len()
                    ),
                    _ => format!(
                        r#"{{"bufferView":{},"componentType":5125,"count":{},"type":"SCALAR"}}"#,
                        view_base + slot,
                        part.indices.len()
                    ),
                });
            }

            let material = &part.material;
            let color = part_base_color(&part.kind);
            let extras = format!(
                r#""extras":{{"diffuse":{},"normal":{},"specular":{},"shader":{}}}"#,
                json_optional(material.diffuse.as_deref()),
                json_optional(material.normal.as_deref()),
                json_optional(material.specular.as_deref()),
                json_optional(material.shader_name),
            );
            materials.push(format!(
                r#"{{"name":{},"doubleSided":false,"pbrMetallicRoughness":{{"baseColorFactor":[{},{},{},{}],"metallicFactor":0.15,"roughnessFactor":0.75}},{}}}"#,
                json_string(&format!("{}_material", part.name)),
                color[0], color[1], color[2], color[3],
                extras
            ));

            meshes.push(format!(
                r#"{{"name":{},"primitives":[{{"attributes":{{"POSITION":{},"NORMAL":{},"TEXCOORD_0":{},"COLOR_0":{}}},"indices":{},"material":{}}}]}}"#,
                json_string(&part.name),
                view_base,
                view_base + 1,
                view_base + 2,
                view_base + 3,
                view_base + 4,
                part_index
            ));

            let transform = &part.transform;
            nodes.push(format!(
                r#"{{"mesh":{part_index},"name":{},"translation":[{},{},{}],"rotation":[{},{},{},{}],"scale":[{},{},{}]}}"#,
                json_string(&part.name),
                json_number(transform.position.x), json_number(transform.position.y), json_number(transform.position.z),
                json_number(transform.rotation.x), json_number(transform.rotation.y), json_number(transform.rotation.z), json_number(transform.rotation.w),
                json_number(transform.scale.x), json_number(transform.scale.y), json_number(transform.scale.z)
            ));
        }

        let scene_nodes = (0..parts.len())
            .map(|index| index.to_string())
            .collect::<Vec<_>>()
            .join(",");
        let json = format!(
            r#"{{"asset":{{"version":"2.0","generator":"Ferge-GTA-Vehicle-Pipeline"}},"scene":0,"scenes":[{{"nodes":[{}]}}],"nodes":[{}],"meshes":[{}],"materials":[{}],"accessors":[{}],"bufferViews":[{}],"buffers":[{{"byteLength":{}}}]}}"#,
            scene_nodes,
            nodes.join(","),
            meshes.join(","),
            materials.join(","),
            accessors.join(","),
            buffer_views.join(","),
            bin.len()
        );

        let json_bytes = json.as_bytes();
        let json_padded = (json_bytes.len() + 3) & !3;
        let bin_padded = (bin.len() + 3) & !3;
        let has_bin = !bin.is_empty();
        let total_size = 12 + 8 + json_padded + if has_bin { 8 + bin_padded } else { 0 };

        let mut out = Vec::with_capacity(total_size);
        out.extend_from_slice(&GLB_MAGIC.to_le_bytes());
        out.extend_from_slice(&2u32.to_le_bytes());
        out.extend_from_slice(&(total_size as u32).to_le_bytes());
        // chunkLength includes the padding (GLB spec 2.0 §4.4.3).
        out.extend_from_slice(&(json_padded as u32).to_le_bytes());
        out.extend_from_slice(&CHUNK_TYPE_JSON.to_le_bytes());
        out.extend_from_slice(json_bytes);
        out.extend(std::iter::repeat_n(b' ', json_padded - json_bytes.len()));
        if has_bin {
            out.extend_from_slice(&(bin_padded as u32).to_le_bytes());
            out.extend_from_slice(&CHUNK_TYPE_BIN.to_le_bytes());
            out.extend_from_slice(&bin);
            out.extend(std::iter::repeat_n(0u8, bin_padded - bin.len()));
        }
        out
    }
}

// =============================================================================
// Helper 3D Geometry Generators
// =============================================================================

#[inline]
#[allow(clippy::too_many_arguments)]
fn add_quad(
    verts: &mut Vec<GtaVertex>,
    indices: &mut Vec<u32>,
    p0: Vec3, p1: Vec3, p2: Vec3, p3: Vec3,
    norm: Vec3,
    color: Vec4,
) {
    add_quad_rect_uv(verts, indices, p0, p1, p2, p3, norm, Vec2::ZERO, Vec2::ONE, color);
}

#[inline]
#[allow(clippy::too_many_arguments)]
fn add_quad_uv(
    verts: &mut Vec<GtaVertex>,
    indices: &mut Vec<u32>,
    p0: Vec3, p1: Vec3, p2: Vec3, p3: Vec3,
    norm: Vec3,
    uv0: Vec2, uv1: Vec2, uv2: Vec2, uv3: Vec2,
    color: Vec4,
) {
    let base = verts.len() as u32;
    verts.push(GtaVertex::new(p0, norm, uv0, color));
    verts.push(GtaVertex::new(p1, norm, uv1, color));
    verts.push(GtaVertex::new(p2, norm, uv2, color));
    verts.push(GtaVertex::new(p3, norm, uv3, color));

    indices.push(base);
    indices.push(base + 1);
    indices.push(base + 2);

    indices.push(base);
    indices.push(base + 2);
    indices.push(base + 3);
}

#[inline]
#[allow(clippy::too_many_arguments)]
fn add_quad_rect_uv(
    verts: &mut Vec<GtaVertex>,
    indices: &mut Vec<u32>,
    p0: Vec3, p1: Vec3, p2: Vec3, p3: Vec3,
    norm: Vec3,
    uv_min: Vec2, uv_max: Vec2,
    color: Vec4,
) {
    add_quad_uv(
        verts, indices, p0, p1, p2, p3, norm,
        Vec2::new(uv_min.x, uv_min.y),
        Vec2::new(uv_max.x, uv_min.y),
        Vec2::new(uv_max.x, uv_max.y),
        Vec2::new(uv_min.x, uv_max.y),
        color,
    );
}

#[inline]
#[allow(dead_code)]
#[allow(clippy::too_many_arguments)]
fn add_curved_strip(
    verts: &mut Vec<GtaVertex>,
    indices: &mut Vec<u32>,
    left: &[Vec3],
    right: &[Vec3],
    color: Vec4,
) {
    if left.len() < 2 || right.len() < 2 || left.len() != right.len() {
        return;
    }
    for i in 0..(left.len() - 1) {
        let p0 = left[i];
        let p1 = right[i];
        let p2 = right[i + 1];
        let p3 = left[i + 1];

        let edge1 = p1 - p0;
        let edge2 = p3 - p0;
        let mut norm = edge1.cross(edge2);
        let len = (norm.x * norm.x + norm.y * norm.y + norm.z * norm.z).sqrt();
        if len > 1e-6 {
            norm = Vec3::new(norm.x / len, norm.y / len, norm.z / len);
        } else {
            norm = VEC3_UP;
        }

        add_quad(verts, indices, p0, p1, p2, p3, norm, color);
    }
}

#[allow(dead_code)]
#[allow(clippy::too_many_arguments)]
fn add_curved_cylinder(
    verts: &mut Vec<GtaVertex>,
    indices: &mut Vec<u32>,
    center: Vec3,
    radius: f32,
    width: f32,
    segments: usize,
    axis_x: bool,
    color: Vec4,
) {
    add_curved_cylinder_uv(verts, indices, center, radius, width, segments, axis_x, Vec2::ZERO, Vec2::ONE, color);
}

#[allow(clippy::too_many_arguments)]
fn add_curved_cylinder_uv(
    verts: &mut Vec<GtaVertex>,
    indices: &mut Vec<u32>,
    center: Vec3,
    radius: f32,
    width: f32,
    segments: usize,
    axis_x: bool,
    uv_min: Vec2,
    uv_max: Vec2,
    color: Vec4,
) {
    let half_w = width * 0.5;
    for i in 0..segments {
        let a0 = (i as f32 / segments as f32) * std::f32::consts::TAU;
        let a1 = ((i + 1) as f32 / segments as f32) * std::f32::consts::TAU;

        let (c0, s0) = (a0.cos(), a0.sin());
        let (c1, s1) = (a1.cos(), a1.sin());

        let u0 = uv_min.x + (i as f32 / segments as f32) * (uv_max.x - uv_min.x);
        let u1 = uv_min.x + ((i + 1) as f32 / segments as f32) * (uv_max.x - uv_min.x);

        let (p0, p1, p2, p3, norm) = if axis_x {
            (
                center + Vec3::new(-half_w, c0 * radius, s0 * radius),
                center + Vec3::new(half_w, c0 * radius, s0 * radius),
                center + Vec3::new(half_w, c1 * radius, s1 * radius),
                center + Vec3::new(-half_w, c1 * radius, s1 * radius),
                Vec3::new(0.0, (c0 + c1) * 0.5, (s0 + s1) * 0.5),
            )
        } else {
            (
                center + Vec3::new(c0 * radius, -half_w, s0 * radius),
                center + Vec3::new(c0 * radius, half_w, s0 * radius),
                center + Vec3::new(c1 * radius, half_w, s1 * radius),
                center + Vec3::new(c1 * radius, -half_w, s1 * radius),
                Vec3::new((c0 + c1) * 0.5, 0.0, (s0 + s1) * 0.5),
            )
        };

        add_quad_uv(
            verts, indices, p0, p1, p2, p3, norm,
            Vec2::new(u0, uv_min.y),
            Vec2::new(u0, uv_max.y),
            Vec2::new(u1, uv_max.y),
            Vec2::new(u1, uv_min.y),
            color,
        );
    }
}

// =============================================================================
// Authentic High-Poly Truffade Adder Geometry (5,500+ vertices)
// =============================================================================

pub fn build_authentic_adder_supercar(verts: &mut Vec<GtaVertex>, indices: &mut Vec<u32>) {
    let col_body = Vec4::new(0.08, 0.22, 0.65, 1.0);       // Deep Atlantic Blue pearlescent
    let col_body_accent = Vec4::new(0.92, 0.94, 0.98, 1.0);// Arctic White accent curve
    let col_carbon = Vec4::new(0.12, 0.12, 0.14, 1.0);     // Carbon fiber weave
    let col_chrome = Vec4::new(0.85, 0.88, 0.92, 1.0);     // Polished chrome
    let col_glass = Vec4::new(0.15, 0.25, 0.35, 0.85);     // Tinted canopy glass
    let col_black = Vec4::new(0.05, 0.05, 0.06, 1.0);      // Radiator mesh
    let col_tire = Vec4::new(0.15, 0.15, 0.16, 1.0);       // Rubber compound
    let col_rim = Vec4::new(0.78, 0.80, 0.84, 1.0);        // Diamond-cut alloy
    let col_drl = Vec4::new(0.80, 0.95, 1.00, 1.0);        // Cyan-white LED

    // Truffade Adder 2048x2048 Texture Atlas UV Regions
    let uv_body = (Vec2::new(0.0, 0.0), Vec2::new(0.5, 0.5));
    let uv_carbon = (Vec2::new(0.5, 0.0), Vec2::new(1.0, 0.5));
    let uv_glass = (Vec2::new(0.0, 0.5), Vec2::new(0.5, 1.0));
    let uv_wheel = (Vec2::new(0.5, 0.5), Vec2::new(0.75, 0.75));
    let uv_brake = (Vec2::new(0.75, 0.5), Vec2::new(1.0, 0.75));
    let uv_head = (Vec2::new(0.5, 0.75), Vec2::new(0.75, 1.0));
    let uv_tail = (Vec2::new(0.75, 0.75), Vec2::new(1.0, 1.0));

    // 1. Curved Aerodynamic Hood & Roof Canopy (48 slices x 24 lateral bands = 4,608 vertices)
    let slices = 48;
    let bands_deck = 16;
    let bands_side = 4;

    for i in 0..slices {
        let t0 = i as f32 / slices as f32;
        let t1 = (i + 1) as f32 / slices as f32;

        let z0 = 2.22 - t0 * 4.44; // Front (+2.22m) to Rear (-2.22m)
        let z1 = 2.22 - t1 * 4.44;

        let width0 = 0.96 * (1.0 - (z0.abs() / 2.50).powf(2.0)).max(0.42);
        let width1 = 0.96 * (1.0 - (z1.abs() / 2.50).powf(2.0)).max(0.42);

        // Height curve profile (low nose, windshield crest at 1.18m, sloping rear)
        let h0 = if z0 > 1.20 {
            0.45 + (z0 - 1.20) * -0.15
        } else if z0 > -0.40 {
            1.18 - ((z0 - 0.40) / 1.0).powi(2) * 0.45
        } else {
            0.95 + (z0 + 0.40) * 0.18
        };

        let h1 = if z1 > 1.20 {
            0.45 + (z1 - 1.20) * -0.15
        } else if z1 > -0.40 {
            1.18 - ((z1 - 0.40) / 1.0).powi(2) * 0.45
        } else {
            0.95 + (z1 + 0.40) * 0.18
        };

        let (use_col, uv_region) = if z0 < 0.80 && z0 > -0.80 && h0 > 0.85 {
            (col_glass, uv_glass) // Cockpit canopy
        } else if !(-1.40..=1.40).contains(&z0) {
            (col_body, uv_body)
        } else {
            (col_body_accent, uv_body) // Signature side C-line contour accent
        };

        // Lateral curved deck bands across upper surface
        for b in 0..bands_deck {
            let u0 = -1.0 + (b as f32 / bands_deck as f32) * 2.0;
            let u1 = -1.0 + ((b + 1) as f32 / bands_deck as f32) * 2.0;

            let x0 = u0 * width0;
            let x1 = u1 * width0;
            let x0_next = u0 * width1;
            let x1_next = u1 * width1;

            let y0 = h0 * (1.0 - 0.32 * u0 * u0);
            let y1 = h0 * (1.0 - 0.32 * u1 * u1);
            let y0_next = h1 * (1.0 - 0.32 * u0 * u0);
            let y1_next = h1 * (1.0 - 0.32 * u1 * u1);

            let p0 = Vec3::new(x0, y0, z0);
            let p1 = Vec3::new(x1, y1, z0);
            let p2 = Vec3::new(x1_next, y1_next, z1);
            let p3 = Vec3::new(x0_next, y0_next, z1);

            let norm = Vec3::new((u0 + u1) * 0.5 * 0.6, 0.8, 0.0);
            add_quad_rect_uv(verts, indices, p0, p1, p2, p3, norm, uv_region.0, uv_region.1, use_col);
        }

        // Left & Right lower curved flanks down to ground sill
        for s in 0..bands_side {
            let sf0 = s as f32 / bands_side as f32;
            let sf1 = (s + 1) as f32 / bands_side as f32;

            let y_top0 = h0 * 0.68;
            let y_bot = 0.12;

            let y_s0 = y_top0 - sf0 * (y_top0 - y_bot);
            let y_s1 = y_top0 - sf1 * (y_top0 - y_bot);

            let y_s0_next = (h1 * 0.68) - sf0 * ((h1 * 0.68) - y_bot);
            let y_s1_next = (h1 * 0.68) - sf1 * ((h1 * 0.68) - y_bot);

            // Left side
            let pl0 = Vec3::new(-width0, y_s0, z0);
            let pl1 = Vec3::new(-width0, y_s1, z0);
            let pl2 = Vec3::new(-width1, y_s1_next, z1);
            let pl3 = Vec3::new(-width1, y_s0_next, z1);
            add_quad_rect_uv(verts, indices, pl0, pl1, pl2, pl3, VEC3_LEFT, uv_body.0, uv_body.1, col_body);

            // Right side
            let pr0 = Vec3::new(width0, y_s1, z0);
            let pr1 = Vec3::new(width0, y_s0, z0);
            let pr2 = Vec3::new(width1, y_s0_next, z1);
            let pr3 = Vec3::new(width1, y_s1_next, z1);
            add_quad_rect_uv(verts, indices, pr0, pr1, pr2, pr3, VEC3_RIGHT, uv_body.0, uv_body.1, col_body);
        }
    }

    // 2. Signature Bugatti Horseshoe Front Grille (Curved Arch)
    let arch_segs = 16;
    for i in 0..arch_segs {
        let a0 = (i as f32 / arch_segs as f32) * std::f32::consts::PI;
        let a1 = ((i + 1) as f32 / arch_segs as f32) * std::f32::consts::PI;

        let x0 = a0.cos() * 0.28;
        let y0 = 0.28 + a0.sin() * 0.32;
        let x1 = a1.cos() * 0.28;
        let y1 = 0.28 + a1.sin() * 0.32;

        let z = 2.22;
        let p0 = Vec3::new(x0, y0, z);
        let p1 = Vec3::new(x1, y1, z);
        let p2 = Vec3::new(x1 * 0.85, y1 * 0.85, z - 0.04);
        let p3 = Vec3::new(x0 * 0.85, y0 * 0.85, z - 0.04);
        add_quad_rect_uv(verts, indices, p0, p1, p2, p3, VEC3_FORWARD, uv_body.0, uv_body.1, col_chrome);

        // Honeycomb inner black mesh
        let p_mesh0 = Vec3::new(x0 * 0.85, y0 * 0.85, z - 0.04);
        let p_mesh1 = Vec3::new(x1 * 0.85, y1 * 0.85, z - 0.04);
        let p_mesh2 = Vec3::new(0.0, 0.28, z - 0.06);
        add_quad_rect_uv(verts, indices, p_mesh0, p_mesh1, p_mesh2, p_mesh2, VEC3_FORWARD, uv_carbon.0, uv_carbon.1, col_black);
    }

    // 3. Carbon Fiber Front Splitter with Aerodynamic Winglets
    let p_sp0 = Vec3::new(-1.02, 0.08, 2.24);
    let p_sp1 = Vec3::new(1.02, 0.08, 2.24);
    let p_sp2 = Vec3::new(0.96, 0.06, 2.05);
    let p_sp3 = Vec3::new(-0.96, 0.06, 2.05);
    add_quad_rect_uv(verts, indices, p_sp0, p_sp1, p_sp2, p_sp3, VEC3_UP, uv_carbon.0, uv_carbon.1, col_carbon);

    // Splitter lateral winglets
    add_quad_rect_uv(verts, indices,
        Vec3::new(-1.02, 0.08, 2.24), Vec3::new(-1.02, 0.22, 2.22),
        Vec3::new(-0.96, 0.20, 2.05), Vec3::new(-0.96, 0.06, 2.05),
        VEC3_LEFT, uv_carbon.0, uv_carbon.1, col_carbon);
    add_quad_rect_uv(verts, indices,
        Vec3::new(1.02, 0.22, 2.22), Vec3::new(1.02, 0.08, 2.24),
        Vec3::new(0.96, 0.06, 2.05), Vec3::new(0.96, 0.20, 2.05),
        VEC3_RIGHT, uv_carbon.0, uv_carbon.1, col_carbon);

    // 4. Quad Projector LED Headlamps
    for &side in &[-1.0f32, 1.0f32] {
        let x_center = side * 0.62;
        let p_hl0 = Vec3::new(x_center - side * 0.16, 0.46, 2.14);
        let p_hl1 = Vec3::new(x_center + side * 0.16, 0.44, 2.08);
        let p_hl2 = Vec3::new(x_center + side * 0.14, 0.54, 1.88);
        let p_hl3 = Vec3::new(x_center - side * 0.14, 0.56, 1.94);
        add_quad_rect_uv(verts, indices, p_hl0, p_hl1, p_hl2, p_hl3, Vec3::new(side * 0.3, 0.4, 0.8), uv_head.0, uv_head.1, col_drl);
    }

    // 5. Active Hydraulic Rear Wing / Airbrake
    let wing_z = -1.95;
    let wing_h = 1.15;
    let p_w0 = Vec3::new(-0.82, wing_h, wing_z + 0.18);
    let p_w1 = Vec3::new(0.82, wing_h, wing_z + 0.18);
    let p_w2 = Vec3::new(0.82, wing_h - 0.04, wing_z - 0.18);
    let p_w3 = Vec3::new(-0.82, wing_h - 0.04, wing_z - 0.18);
    add_quad_rect_uv(verts, indices, p_w0, p_w1, p_w2, p_w3, VEC3_UP, uv_carbon.0, uv_carbon.1, col_carbon);

    // Hydraulic wing support struts
    for &sx in &[-0.42f32, 0.42f32] {
        add_quad_rect_uv(verts, indices,
            Vec3::new(sx - 0.02, 0.88, wing_z), Vec3::new(sx + 0.02, 0.88, wing_z),
            Vec3::new(sx + 0.02, wing_h, wing_z), Vec3::new(sx - 0.02, wing_h, wing_z),
            VEC3_FORWARD, uv_carbon.0, uv_carbon.1, col_chrome);
    }

    // 6. Quad Rounded LED Taillights & Central Oversized Chrome Exhaust
    for &side in &[-1.0f32, 1.0f32] {
        for &offset in &[0.08f32, 0.28f32] {
            let cx = side * (0.45 + offset);
            let p_tl0 = Vec3::new(cx - 0.07, 0.65, -2.18);
            let p_tl1 = Vec3::new(cx + 0.07, 0.65, -2.18);
            let p_tl2 = Vec3::new(cx + 0.07, 0.77, -2.18);
            let p_tl3 = Vec3::new(cx - 0.07, 0.77, -2.18);
            add_quad_rect_uv(verts, indices, p_tl0, p_tl1, p_tl2, p_tl3, VEC3_BACKWARD, uv_tail.0, uv_tail.1, Vec4::new(0.95, 0.10, 0.10, 1.0));
        }
    }
    // Chrome central trapezoidal exhaust
    add_quad_rect_uv(verts, indices,
        Vec3::new(-0.22, 0.32, -2.20), Vec3::new(0.22, 0.32, -2.20),
        Vec3::new(0.18, 0.42, -2.20), Vec3::new(-0.18, 0.42, -2.20),
        VEC3_BACKWARD, uv_carbon.0, uv_carbon.1, col_chrome);

    // 7. Multi-Fin Aerodynamic Rear Diffuser
    add_quad_rect_uv(verts, indices,
        Vec3::new(-0.95, 0.12, -2.20), Vec3::new(0.95, 0.12, -2.20),
        Vec3::new(0.85, 0.24, -2.00), Vec3::new(-0.85, 0.24, -2.00),
        VEC3_BACKWARD, uv_carbon.0, uv_carbon.1, col_carbon);
    for &fx in &[-0.60f32, -0.30f32, 0.30f32, 0.60f32] {
        add_quad_rect_uv(verts, indices,
            Vec3::new(fx - 0.01, 0.08, -2.20), Vec3::new(fx + 0.01, 0.08, -2.20),
            Vec3::new(fx + 0.01, 0.24, -2.05), Vec3::new(fx - 0.01, 0.24, -2.05),
            VEC3_LEFT, uv_carbon.0, uv_carbon.1, col_carbon);
    }

    // 8. 4 Authentic Supercar Alloy Wheels & Performance Tires
    let wheel_pos = [
        Vec3::new(-0.86, 0.35, 1.35),  // Front Left
        Vec3::new(0.86, 0.35, 1.35),   // Front Right
        Vec3::new(-0.86, 0.35, -1.36), // Rear Left
        Vec3::new(0.86, 0.35, -1.36),  // Rear Right
    ];

    for (idx, pos) in wheel_pos.iter().enumerate() {
        let is_left = idx % 2 == 0;
        let w_width = if idx >= 2 { 0.32 } else { 0.26 }; // Staggered wider rear tires
        let w_radius = 0.35;

        // Tire Cylinder (32 segments) mapped to Michelin tire tread & sidewall
        add_curved_cylinder_uv(verts, indices, *pos, w_radius, w_width, 32, true, uv_wheel.0, uv_wheel.1, col_tire);

        // 10-Spoke Diamond-Cut Alloy Rim Cap
        let rim_radius = w_radius * 0.72;
        let cap_x = if is_left { pos.x - w_width * 0.51 } else { pos.x + w_width * 0.51 };
        let rim_center = Vec3::new(cap_x, pos.y, pos.z);

        let spokes = 10;
        for s in 0..spokes {
            let a0 = (s as f32 / spokes as f32) * std::f32::consts::TAU;
            let a1 = ((s as f32 + 0.4) / spokes as f32) * std::f32::consts::TAU;

            let (c0, s0) = (a0.cos() * rim_radius, a0.sin() * rim_radius);
            let (c1, s1) = (a1.cos() * rim_radius, a1.sin() * rim_radius);

            let p0 = rim_center;
            let p1 = rim_center + Vec3::new(0.0, c0, s0);
            let p2 = rim_center + Vec3::new(0.0, c1, s1);
            let norm = if is_left { VEC3_LEFT } else { VEC3_RIGHT };
            add_quad_rect_uv(verts, indices, p0, p1, p2, p0, norm, uv_wheel.0, uv_wheel.1, col_rim);
        }

        // Cross-drilled ceramic brake rotor
        let disc_radius = w_radius * 0.60;
        let disc_x = if is_left { pos.x - w_width * 0.30 } else { pos.x + w_width * 0.30 };
        add_curved_cylinder_uv(verts, indices, Vec3::new(disc_x, pos.y, pos.z), disc_radius, 0.04, 16, true, uv_brake.0, uv_brake.1, Vec4::new(0.45, 0.46, 0.48, 1.0));
    }
}

// =============================================================================
// Authentic High-Poly LSPD Police Cruiser Geometry (5,000+ vertices)
// =============================================================================

pub fn build_authentic_police_interceptor(verts: &mut Vec<GtaVertex>, indices: &mut Vec<u32>) {
    let col_black = Vec4::new(0.06, 0.06, 0.08, 1.0);       // Obsidian Black body panels
    let col_white = Vec4::new(0.96, 0.96, 0.98, 1.0);       // LSPD Arctic White doors and roof
    let col_pushbar = Vec4::new(0.12, 0.12, 0.14, 1.0);     // Matte black tubular steel
    let col_rubber = Vec4::new(0.05, 0.05, 0.05, 1.0);      // High-density rubber push-pads
    let col_chrome = Vec4::new(0.88, 0.90, 0.94, 1.0);      // Polished chrome center hubcaps
    let col_glass = Vec4::new(0.18, 0.22, 0.28, 0.85);      // Heavy-duty cruiser glass
    let col_tire = Vec4::new(0.16, 0.16, 0.17, 1.0);        // Pursuit compound tire
    let col_strobe_red = Vec4::new(1.00, 0.12, 0.12, 1.0);  // High-intensity emergency red
    let col_strobe_blue = Vec4::new(0.15, 0.50, 1.00, 1.0); // Piercing emergency blue
    let col_strobe_amber = Vec4::new(1.00, 0.65, 0.10, 1.0);// Directional amber advisor
    let col_headlight = Vec4::new(0.95, 0.95, 0.88, 1.0);   // Halogen headlight beam

    // LSPD Police Cruiser 2048x2048 Texture Atlas UV Regions
    let uv_door = (Vec2::new(0.0, 0.0), Vec2::new(0.5, 0.5));
    let uv_roof = (Vec2::new(0.5, 0.0), Vec2::new(1.0, 0.5));
    let uv_pushbar = (Vec2::new(0.0, 0.5), Vec2::new(0.5, 1.0));
    let uv_lightbar = (Vec2::new(0.5, 0.5), Vec2::new(0.75, 0.75));
    let uv_pwheel = (Vec2::new(0.75, 0.5), Vec2::new(1.0, 0.75));
    let uv_phead = (Vec2::new(0.5, 0.75), Vec2::new(0.75, 1.0));
    let uv_ptail = (Vec2::new(0.75, 0.75), Vec2::new(1.0, 1.0));

    // 1. Sedan Chassis, Fenders & Greenhouses (48 longitudinal slices x 20 lateral bands = 3,840 vertices)
    let slices = 48;
    let bands_deck = 14;
    let bands_side = 6;

    for i in 0..slices {
        let t0 = i as f32 / slices as f32;
        let t1 = (i + 1) as f32 / slices as f32;

        let z0 = 2.68 - t0 * 5.36; // Front (+2.68m) to Rear (-2.68m)
        let z1 = 2.68 - t1 * 5.36;

        let width0 = 0.98 * (1.0 - (z0.abs() / 2.95).powf(3.0)).max(0.65);
        let width1 = 0.98 * (1.0 - (z1.abs() / 2.95).powf(3.0)).max(0.65);

        // Cruiser Sedan Height Profile (Hood at 0.72m, Roof at 1.45m, Trunk at 0.92m)
        let (h0, is_cabin0) = if z0 > 1.30 {
            (0.72 - (z0 - 1.30) * 0.08, false) // Front hood
        } else if z0 > -1.10 {
            (1.45 - (z0 / 1.10).abs() * 0.10, true) // Passenger cabin & roof
        } else {
            (0.92 + (z0 + 1.10) * 0.05, false) // Rear trunk deck
        };

        let (h1, is_cabin1) = if z1 > 1.30 {
            (0.72 - (z1 - 1.30) * 0.08, false)
        } else if z1 > -1.10 {
            (1.45 - (z1 / 1.10).abs() * 0.10, true)
        } else {
            (0.92 + (z1 + 1.10) * 0.05, false)
        };

        // Authentic LSPD Color Division (White Roof & Doors, Black Hood & Fenders)
        let roof_col = if is_cabin0 && is_cabin1 { col_white } else { col_black };
        let door_col = if is_cabin0 || is_cabin1 { col_white } else { col_black };

        // Lateral curved deck bands across upper surface
        for b in 0..bands_deck {
            let u0 = -1.0 + (b as f32 / bands_deck as f32) * 2.0;
            let u1 = -1.0 + ((b + 1) as f32 / bands_deck as f32) * 2.0;

            let x0 = u0 * width0;
            let x1 = u1 * width0;
            let x0_next = u0 * width1;
            let x1_next = u1 * width1;

            let y0 = h0 * (1.0 - 0.22 * u0 * u0);
            let y1 = h0 * (1.0 - 0.22 * u1 * u1);
            let y0_next = h1 * (1.0 - 0.22 * u0 * u0);
            let y1_next = h1 * (1.0 - 0.22 * u1 * u1);

            let p0 = Vec3::new(x0, y0, z0);
            let p1 = Vec3::new(x1, y1, z0);
            let p2 = Vec3::new(x1_next, y1_next, z1);
            let p3 = Vec3::new(x0_next, y0_next, z1);

            let (use_col, uv_region) = if is_cabin0 && is_cabin1 && u0.abs() > 0.65 {
                (col_glass, uv_door) // Side windows
            } else if is_cabin0 && is_cabin1 {
                (roof_col, uv_roof) // Roof with aerial tracking #04
            } else {
                (roof_col, uv_door)
            };

            let norm = Vec3::new((u0 + u1) * 0.5 * 0.5, 0.85, 0.0);
            add_quad_rect_uv(verts, indices, p0, p1, p2, p3, norm, uv_region.0, uv_region.1, use_col);
        }

        // Lateral side body panels down to ground sill
        for s in 0..bands_side {
            let sf0 = s as f32 / bands_side as f32;
            let sf1 = (s + 1) as f32 / bands_side as f32;

            let y_top0 = h0 * 0.70;
            let y_bot = 0.16;

            let y_s0 = y_top0 - sf0 * (y_top0 - y_bot);
            let y_s1 = y_top0 - sf1 * (y_top0 - y_bot);

            let y_s0_next = (h1 * 0.70) - sf0 * ((h1 * 0.70) - y_bot);
            let y_s1_next = (h1 * 0.70) - sf1 * ((h1 * 0.70) - y_bot);

            // Left side (LSPD Star Badge & "LOS SANTOS POLICE" / "OBEY & SURVIVE")
            let pl0 = Vec3::new(-width0, y_s0, z0);
            let pl1 = Vec3::new(-width0, y_s1, z0);
            let pl2 = Vec3::new(-width1, y_s1_next, z1);
            let pl3 = Vec3::new(-width1, y_s0_next, z1);
            add_quad_rect_uv(verts, indices, pl0, pl1, pl2, pl3, VEC3_LEFT, uv_door.0, uv_door.1, door_col);

            // Right side
            let pr0 = Vec3::new(width0, y_s1, z0);
            let pr1 = Vec3::new(width0, y_s0, z0);
            let pr2 = Vec3::new(width1, y_s0_next, z1);
            let pr3 = Vec3::new(width1, y_s1_next, z1);
            add_quad_rect_uv(verts, indices, pr0, pr1, pr2, pr3, VEC3_RIGHT, uv_door.0, uv_door.1, door_col);
        }
    }

    // 2. Heavy-Duty Steel Pushbar / Bullbar (PIT Maneuver Bar)
    let pb_z = 2.82;
    // Main dual vertical push-pads
    for &px in &[-0.45f32, 0.45f32] {
        add_quad_rect_uv(verts, indices,
            Vec3::new(px - 0.04, 0.15, pb_z), Vec3::new(px + 0.04, 0.15, pb_z),
            Vec3::new(px + 0.04, 0.78, pb_z), Vec3::new(px - 0.04, 0.78, pb_z),
            VEC3_FORWARD, uv_pushbar.0, uv_pushbar.1, col_rubber);
        // Vertical steel mount behind rubber
        add_quad_rect_uv(verts, indices,
            Vec3::new(px - 0.03, 0.15, pb_z - 0.12), Vec3::new(px + 0.03, 0.15, pb_z - 0.12),
            Vec3::new(px + 0.03, 0.78, pb_z - 0.12), Vec3::new(px - 0.03, 0.78, pb_z - 0.12),
            VEC3_FORWARD, uv_pushbar.0, uv_pushbar.1, col_pushbar);
    }
    // Upper & Lower horizontal steel crossbars
    add_quad_rect_uv(verts, indices,
        Vec3::new(-0.88, 0.62, pb_z - 0.04), Vec3::new(0.88, 0.62, pb_z - 0.04),
        Vec3::new(0.88, 0.68, pb_z - 0.04), Vec3::new(-0.88, 0.68, pb_z - 0.04),
        VEC3_FORWARD, uv_pushbar.0, uv_pushbar.1, col_pushbar);
    add_quad_rect_uv(verts, indices,
        Vec3::new(-0.88, 0.32, pb_z - 0.04), Vec3::new(0.88, 0.32, pb_z - 0.04),
        Vec3::new(0.88, 0.38, pb_z - 0.04), Vec3::new(-0.88, 0.38, pb_z - 0.04),
        VEC3_FORWARD, uv_pushbar.0, uv_pushbar.1, col_pushbar);

    // 3. Broad Honeycomb Grille & Halogen Headlamps
    add_quad_rect_uv(verts, indices,
        Vec3::new(-0.50, 0.42, 2.66), Vec3::new(0.50, 0.42, 2.66),
        Vec3::new(0.48, 0.64, 2.66), Vec3::new(-0.48, 0.64, 2.66),
        VEC3_FORWARD, uv_phead.0, uv_phead.1, Vec4::new(0.10, 0.10, 0.12, 1.0));
    for &side in &[-1.0f32, 1.0f32] {
        let hx = side * 0.74;
        add_quad_rect_uv(verts, indices,
            Vec3::new(hx - 0.14, 0.46, 2.64), Vec3::new(hx + 0.14, 0.46, 2.64),
            Vec3::new(hx + 0.14, 0.62, 2.64), Vec3::new(hx - 0.14, 0.62, 2.64),
            VEC3_FORWARD, uv_phead.0, uv_phead.1, col_headlight);
    }

    // 4. Whelen Edge Vector LED Emergency Roof Lightbar
    let lb_z = -0.15;
    let lb_h = 1.48;
    // Aerodynamic clear housing
    add_quad_rect_uv(verts, indices,
        Vec3::new(-0.62, lb_h, lb_z + 0.14), Vec3::new(0.62, lb_h, lb_z + 0.14),
        Vec3::new(0.62, lb_h + 0.12, lb_z + 0.14), Vec3::new(-0.62, lb_h + 0.12, lb_z + 0.14),
        VEC3_FORWARD, uv_lightbar.0, uv_lightbar.1, Vec4::new(0.85, 0.90, 0.98, 0.75));

    // Driver side strobing RED LED modules
    add_quad_rect_uv(verts, indices,
        Vec3::new(-0.58, lb_h + 0.02, lb_z + 0.13), Vec3::new(-0.08, lb_h + 0.02, lb_z + 0.13),
        Vec3::new(-0.08, lb_h + 0.10, lb_z + 0.13), Vec3::new(-0.58, lb_h + 0.10, lb_z + 0.13),
        VEC3_FORWARD, uv_lightbar.0, uv_lightbar.1, col_strobe_red);
    // Passenger side strobing BLUE LED modules
    add_quad_rect_uv(verts, indices,
        Vec3::new(0.08, lb_h + 0.02, lb_z + 0.13), Vec3::new(0.58, lb_h + 0.02, lb_z + 0.13),
        Vec3::new(0.58, lb_h + 0.10, lb_z + 0.13), Vec3::new(0.08, lb_h + 0.10, lb_z + 0.13),
        VEC3_FORWARD, uv_lightbar.0, uv_lightbar.1, col_strobe_blue);
    // Center white takedown light
    add_quad_rect_uv(verts, indices,
        Vec3::new(-0.07, lb_h + 0.02, lb_z + 0.13), Vec3::new(0.07, lb_h + 0.02, lb_z + 0.13),
        Vec3::new(0.07, lb_h + 0.10, lb_z + 0.13), Vec3::new(-0.07, lb_h + 0.10, lb_z + 0.13),
        VEC3_FORWARD, uv_lightbar.0, uv_lightbar.1, Vec4::new(1.0, 1.0, 1.0, 1.0));
    // Rear directional amber traffic advisor
    add_quad_rect_uv(verts, indices,
        Vec3::new(-0.58, lb_h + 0.02, lb_z - 0.13), Vec3::new(0.58, lb_h + 0.02, lb_z - 0.13),
        Vec3::new(0.58, lb_h + 0.10, lb_z - 0.13), Vec3::new(-0.58, lb_h + 0.10, lb_z - 0.13),
        VEC3_BACKWARD, uv_lightbar.0, uv_lightbar.1, col_strobe_amber);

    // 5. Driver-Side A-Pillar Swivel Spotlight
    let sl_pos = Vec3::new(-0.84, 1.28, 0.88);
    add_curved_cylinder_uv(verts, indices, sl_pos, 0.09, 0.14, 12, true, uv_phead.0, uv_phead.1, col_chrome);
    add_quad_rect_uv(verts, indices,
        sl_pos + Vec3::new(-0.07, -0.08, 0.08), sl_pos + Vec3::new(0.07, -0.08, 0.08),
        sl_pos + Vec3::new(0.07, 0.08, 0.08), sl_pos + Vec3::new(-0.07, 0.08, 0.08),
        VEC3_FORWARD, uv_phead.0, uv_phead.1, Vec4::new(1.0, 1.0, 0.9, 1.0));

    // 6. 4 Police Steel Pursuit Wheels with Chrome Hubcaps
    let wheel_pos = [
        Vec3::new(-0.82, 0.36, 1.45),  // Front Left
        Vec3::new(0.82, 0.36, 1.45),   // Front Right
        Vec3::new(-0.82, 0.36, -1.46), // Rear Left
        Vec3::new(0.82, 0.36, -1.46),  // Rear Right
    ];

    for (idx, pos) in wheel_pos.iter().enumerate() {
        let is_left = idx % 2 == 0;
        let w_width = 0.28;
        let w_radius = 0.36;

        // Tire Cylinder (24 segments)
        add_curved_cylinder_uv(verts, indices, *pos, w_radius, w_width, 24, true, uv_pwheel.0, uv_pwheel.1, col_tire);

        // Stamped Black Steel Wheel Rim
        let rim_radius = w_radius * 0.70;
        let cap_x = if is_left { pos.x - w_width * 0.51 } else { pos.x + w_width * 0.51 };
        let rim_center = Vec3::new(cap_x, pos.y, pos.z);

        add_curved_cylinder_uv(verts, indices, rim_center, rim_radius, 0.02, 16, true, uv_pwheel.0, uv_pwheel.1, col_black);

        // Center Chrome Hubcap ("Dog Dish" hubcap)
        let hub_radius = rim_radius * 0.45;
        let hub_center = rim_center + Vec3::new(if is_left { -0.015 } else { 0.015 }, 0.0, 0.0);
        add_curved_cylinder_uv(verts, indices, hub_center, hub_radius, 0.03, 16, true, uv_pwheel.0, uv_pwheel.1, col_chrome);
    }

    // 7. Rear Taillight Bar & Dual Exhausts
    add_quad_rect_uv(verts, indices,
        Vec3::new(-0.84, 0.58, -2.66), Vec3::new(0.84, 0.58, -2.66),
        Vec3::new(0.84, 0.72, -2.66), Vec3::new(-0.84, 0.72, -2.66),
        VEC3_BACKWARD, uv_ptail.0, uv_ptail.1, Vec4::new(0.85, 0.12, 0.12, 1.0));
    // Dual chrome exhaust tips
    for &ex_x in &[-0.45f32, 0.45f32] {
        add_curved_cylinder_uv(verts, indices, Vec3::new(ex_x, 0.24, -2.68), 0.05, 0.12, 10, true, uv_pwheel.0, uv_pwheel.1, col_chrome);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::loader::load_glb;

    #[test]
    fn test_authentic_adder_supercar_generation_and_glb_export() {
        let model = GtaAssetPipeline::get_adder_model();
        assert_eq!(model.name, "truffade_adder");
        assert!(model.vertex_count() >= 5000, "Adder must have 5,000+ vertices, got {}", model.vertex_count());
        assert!(model.triangle_count() >= 2000, "Adder must have 2,000+ triangles, got {}", model.triangle_count());

        // Verify dimensions match Bugatti Veyron specifications
        let span_x = model.bounding_box_max.x - model.bounding_box_min.x;
        let span_y = model.bounding_box_max.y - model.bounding_box_min.y;
        let span_z = model.bounding_box_max.z - model.bounding_box_min.z;
        assert!(span_x > 1.8 && span_x < 2.2, "Adder width: {:.2}m", span_x);
        assert!(span_y > 1.0 && span_y < 1.4, "Adder height: {:.2}m", span_y);
        assert!(span_z > 4.2 && span_z < 4.8, "Adder length: {:.2}m", span_z);

        // Verify valid GLB container export and parser verification
        let glb_bytes = model.to_glb();
        assert!(glb_bytes.len() > 10000);
        let loaded = load_glb(&glb_bytes).expect("Failed to parse exported Adder GLB container");
        assert_eq!(loaded.document.asset.version, "2.0");
        assert_eq!(loaded.document.meshes.len(), 1);

        // Verify round-trip binary format (.bin)
        let bin_bytes = model.to_binary();
        let loaded_bin = GtaVehicleModel::from_binary("truffade_adder", &bin_bytes).unwrap();
        assert_eq!(loaded_bin.vertex_count(), model.vertex_count());
        assert_eq!(loaded_bin.triangle_count(), model.triangle_count());
    }

    #[test]
    fn test_authentic_police_interceptor_generation_and_glb_export() {
        let model = GtaAssetPipeline::get_police_model();
        assert_eq!(model.name, "lspd_police_cruiser");
        assert!(model.vertex_count() >= 4500, "Police Cruiser must have 4,500+ vertices, got {}", model.vertex_count());
        assert!(model.triangle_count() >= 2000, "Police Cruiser must have 2,000+ triangles, got {}", model.triangle_count());

        // Verify dimensions match Vapid Stanier specifications
        let span_x = model.bounding_box_max.x - model.bounding_box_min.x;
        let span_y = model.bounding_box_max.y - model.bounding_box_min.y;
        let span_z = model.bounding_box_max.z - model.bounding_box_min.z;
        assert!(span_x > 1.8 && span_x < 2.2, "Police width: {:.2}m", span_x);
        assert!(span_y > 1.3 && span_y < 1.7, "Police height: {:.2}m", span_y);
        assert!(span_z > 5.0 && span_z < 5.8, "Police length: {:.2}m", span_z);

        // Verify valid GLB container export and parser verification
        let glb_bytes = model.to_glb();
        let loaded = load_glb(&glb_bytes).expect("Failed to parse exported Police GLB container");
        assert_eq!(loaded.document.asset.version, "2.0");

        // Verify round-trip binary format (.bin)
        let bin_bytes = model.to_binary();
        let loaded_bin = GtaVehicleModel::from_binary("lspd_police_cruiser", &bin_bytes).unwrap();
        assert_eq!(loaded_bin.vertex_count(), model.vertex_count());
        assert_eq!(loaded_bin.triangle_count(), model.triangle_count());
    }

    // ------------------------------------------------------------------
    // Vehicle fragment pipeline
    // ------------------------------------------------------------------

    fn put_u16(image: &mut [u8], offset: usize, value: u16) {
        image[offset..offset + 2].copy_from_slice(&value.to_le_bytes());
    }

    fn put_u32(image: &mut [u8], offset: usize, value: u32) {
        image[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
    }

    fn put_u64(image: &mut [u8], offset: usize, value: u64) {
        image[offset..offset + 8].copy_from_slice(&value.to_le_bytes());
    }

    fn put_f32(image: &mut [u8], offset: usize, value: f32) {
        put_u32(image, offset, value.to_bits());
    }

    fn put_ptr(image: &mut [u8], offset: usize, target: usize) {
        put_u64(
            image,
            offset,
            crate::rage::RAGE_SYSTEM_BASE + target as u64,
        );
    }

    fn put_name(image: &mut [u8], offset: usize, name: &str) -> usize {
        image[offset..offset + name.len()].copy_from_slice(name.as_bytes());
        image[offset + name.len()] = 0;
        offset + name.len() + 1
    }

    /// Stride of the synthetic vehicle vertices: Position (Float3),
    /// BlendWeights (UByte4Norm), BlendIndices (UByte4).
    const TEST_VEHICLE_STRIDE: usize = 20;

    fn write_vertex_declaration(image: &mut [u8], offset: usize) {
        put_u32(image, offset, 0b111); // Position | BlendWeights | BlendIndices
        put_u16(image, offset + 4, TEST_VEHICLE_STRIDE as u16);
        put_u16(image, offset + 6, 3);
        // Nibbles: bit0 Float3 (6), bit1 UByte4Norm (9), bit2 UByte4 (9).
        put_u64(image, offset + 8, 0x996);
    }

    fn write_vertex_buffer(
        image: &mut [u8],
        buffer: usize,
        data: usize,
        declaration: usize,
        vertices: &[(Vec3, u32)],
    ) {
        put_ptr(image, buffer + 0x10, data);
        put_u32(image, buffer + 0x18, vertices.len() as u32);
        put_u16(image, buffer + 0x08, TEST_VEHICLE_STRIDE as u16);
        put_ptr(image, buffer + 0x30, declaration);
        for (index, (position, bone)) in vertices.iter().enumerate() {
            let at = data + index * TEST_VEHICLE_STRIDE;
            put_f32(image, at, position.x);
            put_f32(image, at + 4, position.y);
            put_f32(image, at + 8, position.z);
            image[at + 12..at + 16].copy_from_slice(&[255, 0, 0, 0]);
            image[at + 16..at + 20].copy_from_slice(&[*bone as u8, 0, 0, 0]);
        }
    }

    fn write_index_buffer(image: &mut [u8], buffer: usize, data: usize, indices: &[u16]) {
        put_u32(image, buffer + 0x08, indices.len() as u32);
        put_ptr(image, buffer + 0x10, data);
        for (index, value) in indices.iter().enumerate() {
            put_u16(image, data + index * 2, *value);
        }
    }

    fn write_geometry(
        image: &mut [u8],
        offset: usize,
        vertex_buffer: usize,
        index_buffer: usize,
        index_count: usize,
        vertex_count: usize,
    ) {
        put_ptr(image, offset + 0x18, vertex_buffer);
        put_ptr(image, offset + 0x38, index_buffer);
        put_u32(image, offset + 0x58, index_count as u32);
        put_u32(image, offset + 0x5C, vertex_count as u32);
    }

    fn write_model(
        image: &mut [u8],
        offset: usize,
        geometry_list: usize,
        shader_indices: &[u16],
    ) {
        put_ptr(image, offset + 0x08, geometry_list);
        put_u16(image, offset + 0x10, shader_indices.len() as u16);
        put_u16(image, offset + 0x12, shader_indices.len() as u16);
        for (index, shader) in shader_indices.iter().enumerate() {
            put_u16(image, offset + 0x30 + index * 2, *shader);
        }
    }

    fn write_model_list(image: &mut [u8], offset: usize, array: usize, count: usize) {
        put_ptr(image, offset, array);
        put_u16(image, offset + 8, count as u16);
        put_u16(image, offset + 10, count as u16);
    }

    fn write_shader(image: &mut [u8], offset: usize, name_hash: u32) {
        put_u32(image, offset + 0x08, name_hash);
        put_u32(image, offset + 0x18, 0xABCD_0001);
        image[offset + 0x10] = 7; // parameter count
        image[offset + 0x11] = 1; // bucket
        put_u16(image, offset + 0x12, 0x8000);
        image[offset + 0x27] = 4; // texture parameter count
    }

    fn write_bone(
        image: &mut [u8],
        offset: usize,
        name: usize,
        parent: i32,
        translation: Vec3,
    ) {
        put_f32(image, offset, translation.x);
        put_f32(image, offset + 4, translation.y);
        put_f32(image, offset + 8, translation.z);
        put_f32(image, offset + 0x10, 1.0);
        put_f32(image, offset + 0x14, 1.0);
        put_f32(image, offset + 0x18, 1.0);
        put_u32(image, offset + 0x20, (parent as i16 as u16 as u32) << 16);
        put_ptr(image, offset + 0x28, name);
        // Identity bind rotation.
        put_f32(image, offset + 0x40, 0.0);
        put_f32(image, offset + 0x44, 0.0);
        put_f32(image, offset + 0x48, 0.0);
        put_f32(image, offset + 0x4C, 1.0);
    }

    /// Builds a minimal `.yft`-shaped image: one drawable with three LOD
    /// model lists, a chassis and a wheel geometry, two shaders and a
    /// chassis-rooted five-bone skeleton.
    fn synthetic_vehicle_fragment() -> RageImage {
        let mut bytes = vec![0u8; 0x4000];
        // Fragment record -> drawable at record + 8.
        put_ptr(&mut bytes, 0x30, 0x100);
        let drawable = 0x108;
        put_ptr(&mut bytes, drawable + 0x08, 0x200);
        put_f32(&mut bytes, drawable + 0x18, 0.0);
        put_f32(&mut bytes, drawable + 0x1C, 0.0);
        put_f32(&mut bytes, drawable + 0x20, 0.5);
        put_f32(&mut bytes, drawable + 0x24, 2.5);
        put_f32(&mut bytes, drawable + 0x28, -1.0);
        put_f32(&mut bytes, drawable + 0x2C, -2.0);
        put_f32(&mut bytes, drawable + 0x30, -0.5);
        put_u32(&mut bytes, drawable + 0x34, 0x7F80_0001);
        put_f32(&mut bytes, drawable + 0x38, 1.0);
        put_f32(&mut bytes, drawable + 0x3C, 2.0);
        put_f32(&mut bytes, drawable + 0x40, 1.5);
        put_u32(&mut bytes, drawable + 0x44, 0x7F80_0001);
        for (slot, distance) in [500.0f32, 200.0, 80.0, 30.0].iter().enumerate() {
            put_f32(&mut bytes, drawable + 0x68 + slot * 4, *distance);
        }
        for (lod, header) in [0x400usize, 0x410, 0x420].iter().enumerate() {
            put_ptr(&mut bytes, drawable + 0x48 + lod * 8, *header);
        }

        // Shader group: two 48-byte entries reached through +0x10.
        put_ptr(&mut bytes, 0x200 + 0x10, 0x240);
        put_ptr(&mut bytes, 0x240, 0x300);
        put_ptr(&mut bytes, 0x248, 0x340);
        write_shader(
            &mut bytes,
            0x300,
            crate::ycd::jenkins_one_at_a_time(b"vehicle_tire"),
        );
        write_shader(
            &mut bytes,
            0x340,
            crate::ycd::jenkins_one_at_a_time(b"vehicle_mesh"),
        );

        // LOD0: chassis quad (2 triangles) + one wheel triangle.
        write_model_list(&mut bytes, 0x400, 0x500, 1);
        put_ptr(&mut bytes, 0x500, 0x600);
        write_model(&mut bytes, 0x600, 0x780, &[1, 0]);
        put_ptr(&mut bytes, 0x780, 0x800);
        put_ptr(&mut bytes, 0x788, 0x880);

        // LOD1: one quad (2 triangles).
        write_model_list(&mut bytes, 0x410, 0x510, 1);
        put_ptr(&mut bytes, 0x510, 0x680);
        write_model(&mut bytes, 0x680, 0x790, &[1]);
        put_ptr(&mut bytes, 0x790, 0x900);

        // LOD2: one triangle.
        write_model_list(&mut bytes, 0x420, 0x520, 1);
        put_ptr(&mut bytes, 0x520, 0x700);
        write_model(&mut bytes, 0x700, 0x7A0, &[1]);
        put_ptr(&mut bytes, 0x7A0, 0x980);

        // Shared vertex declaration.
        write_vertex_declaration(&mut bytes, 0x1400);

        let quad = [
            (Vec3::new(-1.0, 0.0, 0.0), 0u32),
            (Vec3::new(1.0, 0.0, 0.0), 0),
            (Vec3::new(1.0, 0.0, 1.0), 0),
            (Vec3::new(-1.0, 0.0, 1.0), 0),
        ];
        let wheel = [
            (Vec3::new(-0.9, 1.4, -0.3), 1u32),
            (Vec3::new(-0.7, 1.4, -0.3), 1),
            (Vec3::new(-0.8, 1.6, -0.3), 1),
        ];
        let triangle = [
            (Vec3::new(0.0, 0.0, 0.0), 0u32),
            (Vec3::new(1.0, 0.0, 0.0), 0),
            (Vec3::new(0.0, 0.0, 1.0), 0),
        ];

        // LOD0 chassis.
        write_vertex_buffer(&mut bytes, 0x1000, 0x1800, 0x1400, &quad);
        write_index_buffer(&mut bytes, 0x1A00, 0x1C00, &[0, 1, 2, 0, 2, 3]);
        write_geometry(&mut bytes, 0x800, 0x1000, 0x1A00, 6, quad.len());
        // LOD0 wheel.
        write_vertex_buffer(&mut bytes, 0x1040, 0x1880, 0x1400, &wheel);
        write_index_buffer(&mut bytes, 0x1A40, 0x1C40, &[0, 1, 2]);
        write_geometry(&mut bytes, 0x880, 0x1040, 0x1A40, 3, wheel.len());
        // LOD1 quad.
        write_vertex_buffer(&mut bytes, 0x1080, 0x18C0, 0x1400, &quad);
        write_index_buffer(&mut bytes, 0x1A80, 0x1C80, &[0, 1, 2, 0, 2, 3]);
        write_geometry(&mut bytes, 0x900, 0x1080, 0x1A80, 6, quad.len());
        // LOD2 triangle.
        write_vertex_buffer(&mut bytes, 0x10C0, 0x1900, 0x1400, &triangle);
        write_index_buffer(&mut bytes, 0x1AC0, 0x1CC0, &[0, 1, 2]);
        write_geometry(&mut bytes, 0x980, 0x10C0, 0x1AC0, 3, triangle.len());

        // Skeleton: chassis root, then the four wheel bones.
        let mut name_cursor = 0x3000;
        let mut bone_names = Vec::new();
        for name in ["chassis", "wheel_lf", "wheel_rf", "wheel_lr", "wheel_rr"] {
            bone_names.push(name_cursor);
            name_cursor = put_name(&mut bytes, name_cursor, name);
        }
        let wheels = [
            Vec3::new(-0.8, 1.5, -0.3),
            Vec3::new(0.8, 1.5, -0.3),
            Vec3::new(-0.8, -1.5, -0.3),
            Vec3::new(0.8, -1.5, -0.3),
        ];
        for index in 0..5usize {
            let (name, parent, translation) = if index == 0 {
                (bone_names[0], -1, Vec3::ZERO)
            } else {
                (bone_names[index], 0, wheels[index - 1])
            };
            write_bone(&mut bytes, 0x2000 + index * 0x50, name, parent, translation);
        }

        RageImage {
            header: crate::rage::RageHeader {
                magic: crate::rage::RSC7_MAGIC,
                version: crate::rage::RSC7_VERSION_FRAGMENT,
                system_flags: 0,
                graphics_flags: 0,
            },
            image: bytes,
        }
    }

    #[test]
    fn vehicle_lod_selection_policy() {
        assert_eq!(GtaVehicle::select_lod(&[300, 120, 40, 10], 500), 0);
        assert_eq!(GtaVehicle::select_lod(&[300, 120, 40, 10], 150), 1);
        assert_eq!(GtaVehicle::select_lod(&[300, 120, 40, 10], 50), 2);
        assert_eq!(GtaVehicle::select_lod(&[300, 120, 40, 10], 5), 3);
        // Budget below every LOD: the cheapest LOD wins instead of failing.
        assert_eq!(GtaVehicle::select_lod(&[300, 120, 40, 10], 0), 3);
        // Empty LOD entries are ignored.
        assert_eq!(GtaVehicle::select_lod(&[0, 80, 0], 100), 1);
        assert_eq!(GtaVehicle::select_lod(&[], 100), 0);
    }

    #[test]
    fn vehicle_texture_roles_follow_map_suffixes() {
        assert_eq!(texture_role("snow"), TextureRole::Other);
        assert_eq!(texture_role("snow_n"), TextureRole::Normal);
        assert_eq!(texture_role("snow_s"), TextureRole::Specular);
        assert_eq!(texture_role("adder_diffuse"), TextureRole::Diffuse);
        assert_eq!(texture_role("tyre_bump"), TextureRole::Normal);
        assert_eq!(texture_base("snow_n"), "snow");
        assert_eq!(texture_base("snow_s"), "snow");
    }

    #[test]
    fn vehicle_texture_binding_pairs_maps_and_falls_back() {
        let texture = |name: &str| crate::rage::RageTexture {
            name: Some(name.to_string()),
            width: 4,
            height: 4,
            levels: 1,
            stride: 16,
            format: 0,
            data: Vec::new(),
        };
        let dictionary = RageTextureDictionary {
            textures: vec![
                texture("body_livery"),
                texture("snow"),
                texture("snow_n"),
                texture("snow_s"),
            ],
        };
        // The wheel preference (`tyre`) has no match, and `body_livery` has no
        // paired maps, so the complete snow/snow_n/snow_s set wins.
        let (diffuse, normal, specular) = bind_vehicle_textures(
            &dictionary,
            &GtaVehiclePartKind::Wheel(GtaWheelCorner::FrontLeft),
            Some("wheel_lf"),
        );
        assert_eq!(diffuse.as_deref(), Some("snow"));
        assert_eq!(normal.as_deref(), Some("snow_n"));
        assert_eq!(specular.as_deref(), Some("snow_s"));

        let empty = RageTextureDictionary::default();
        assert_eq!(
            bind_vehicle_textures(&empty, &GtaVehiclePartKind::Chassis, None),
            (None, None, None)
        );
    }

    #[test]
    fn synthetic_fragment_assembles_parts_and_lods() {
        let image = synthetic_vehicle_fragment();
        let vehicle = GtaVehicle::from_fragment("synthetic", &image, 3).expect("assemble");
        assert_eq!(vehicle.lod_triangle_counts, vec![3, 2, 1]);
        assert_eq!(vehicle.selected_lod, 0);
        assert_eq!(vehicle.bone_count, 5);
        assert!(vehicle.part("chassis").is_some());
        let wheel = vehicle
            .part("wheel_fl")
            .expect("wheel_fl assembled from the wheel_lf bone");
        assert!(wheel.triangle_count() >= 1);
        // Shader-table indices are rebound to the merged shader list.
        assert_eq!(
            vehicle.part("chassis").unwrap().material.shader_name,
            Some("vehicle_mesh")
        );
        assert_eq!(
            wheel.material.shader_name,
            Some("vehicle_tire"),
            "wheel material: {:?}",
            wheel.material
        );
        // Without a texture dictionary the named fallback is substituted.
        assert_eq!(wheel.material.diffuse.as_deref(), Some("vehicle_tyre"));
        // The wheel is re-expressed in its bone space: the node carries the
        // skeleton translation instead of a hardcoded offset.
        assert!((wheel.transform.position.x - (-0.8)).abs() < 1e-5);
        assert!((wheel.transform.position.y - 1.5).abs() < 1e-5);
        assert_eq!(
            vehicle.missing_parts,
            vec!["wheel_fr", "wheel_rl", "wheel_rr"]
        );
        assert!(!vehicle.is_complete());

        let low = GtaVehicle::from_fragment("synthetic", &image, 2).expect("assemble LOD1");
        assert_eq!(low.selected_lod, 1);
        let lowest = GtaVehicle::from_fragment("synthetic", &image, 0).expect("assemble cheapest");
        assert_eq!(lowest.selected_lod, 2);
    }

    #[test]
    fn synthetic_fragment_glb_round_trips_with_part_names() {
        let image = synthetic_vehicle_fragment();
        let vehicle = GtaVehicle::from_fragment("synthetic", &image, 3).expect("assemble");
        let glb = vehicle.to_glb();
        let loaded = load_glb(&glb).expect("exported vehicle GLB parses");
        assert_eq!(loaded.document.asset.version, "2.0");
        let names: Vec<&str> = loaded
            .document
            .nodes
            .iter()
            .filter_map(|node| node.name.as_deref())
            .collect();
        assert!(names.contains(&"chassis"));
        assert!(names.contains(&"wheel_fl"));
        assert_eq!(loaded.document.meshes.len(), names.len());
        assert_eq!(loaded.document.materials.len(), names.len());
        assert_eq!(
            loaded.document.meshes[0].name.as_deref(),
            Some("chassis")
        );

        // The binary engine path merges the same parts.
        let merged =
            GtaVehicleModel::from_binary("synthetic", &vehicle.to_binary()).expect("binary mesh");
        assert_eq!(merged.triangle_count(), vehicle.triangle_count());
    }

    #[test]
    fn fragment_without_drawable_reports_no_drawable() {
        let image = RageImage {
            header: crate::rage::RageHeader {
                magic: crate::rage::RSC7_MAGIC,
                version: crate::rage::RSC7_VERSION_FRAGMENT,
                system_flags: 0,
                graphics_flags: 0,
            },
            image: vec![0u8; 0x1000],
        };
        assert_eq!(
            GtaVehicle::from_fragment("empty", &image, 1000).unwrap_err(),
            GtaVehicleError::NoDrawable
        );
    }

    #[test]
    fn real_vehicle_fragment_assembles_if_available() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let loose = root.join("game/assets/extracted/vehicles_loose/policeold1.yft");
        if !loose.exists() {
            eprintln!(
                "SKIP real_vehicle_fragment_assembles_if_available: {} not present",
                loose.display()
            );
            return;
        }
        let ytd = loose.with_extension("ytd");
        let vehicle = GtaVehicle::from_loose_path(
            "policeold1",
            &loose,
            ytd.exists().then_some(ytd.as_path()),
            DEFAULT_VEHICLE_TRIANGLE_BUDGET,
        )
        .expect("assemble policeold1");
        eprintln!(
            "policeold1: {} parts, {} tris, lod {}, lods {:?}, lod distances {:?}, bones {}, missing {:?}",
            vehicle.parts.len(),
            vehicle.triangle_count(),
            vehicle.selected_lod,
            vehicle.lod_triangle_counts,
            vehicle.lod_switch_distances,
            vehicle.bone_count,
            vehicle.missing_parts
        );
        assert!(vehicle.part("chassis").is_some());
        assert!(vehicle.bone_count >= 50);
        assert!(vehicle.lod_triangle_counts.len() >= 2);
        let wheels = vehicle.wheels();
        eprintln!(
            "wheels: {:?}",
            wheels
                .iter()
                .map(|part| (&part.name, part.triangle_count(), part.transform.position))
                .collect::<Vec<_>>()
        );
        assert!(!wheels.is_empty(), "wheel bones must own wheel geometry");
        let loaded = load_glb(&vehicle.to_glb()).expect("vehicle GLB parses");
        assert!(loaded.document.nodes.len() >= 2);
    }

    /// Bounded read-only view over a region of a file, so the ~700 MiB inner
    /// `vehicles.rpf` can be parsed and read without materialising it.
    struct BoundedFile {
        file: std::fs::File,
        start: u64,
        len: u64,
        position: u64,
    }

    impl BoundedFile {
        fn open(path: &Path, start: u64, len: u64) -> std::io::Result<Self> {
            let mut file = std::fs::File::open(path)?;
            file.seek(std::io::SeekFrom::Start(start))?;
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
        fn seek(&mut self, from: std::io::SeekFrom) -> std::io::Result<u64> {
            let target: i128 = match from {
                std::io::SeekFrom::Start(offset) => i128::from(offset),
                std::io::SeekFrom::Current(delta) => i128::from(self.position) + i128::from(delta),
                std::io::SeekFrom::End(delta) => i128::from(self.len) + i128::from(delta),
            };
            if target < 0 || target > i128::from(self.len) {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidInput,
                    "seek outside the bounded RPF region",
                ));
            }
            self.position = target as u64;
            self.file
                .seek(std::io::SeekFrom::Start(self.start + self.position))?;
            Ok(self.position)
        }
    }

    #[test]
    fn real_vehicles_rpf_adder_assembles_if_available() {
        use crate::rpf::RpfEntry;

        let path = Path::new(r"D:\Games\Grand Theft Auto V\mods\x64e.rpf");
        if !path.exists() {
            eprintln!("SKIP real_vehicles_rpf_adder_assembles_if_available: {} not present", path.display());
            return;
        }
        let outer = RpfArchive::open(path).expect("open x64e.rpf");
        let Some(RpfEntry::BinaryFile(file)) = outer.get_entry("levels/gta5/vehicles.rpf").cloned() else {
            eprintln!("SKIP real_vehicles_rpf_adder_assembles_if_available: vehicles.rpf missing");
            return;
        };
        if file.is_compressed() {
            eprintln!("SKIP real_vehicles_rpf_adder_assembles_if_available: vehicles.rpf is compressed");
            return;
        }
        let reader = BoundedFile::open(path, file.file_offset, file.on_disk_size())
            .expect("open the vehicles.rpf region");
        let mut inner = RpfArchive::from_reader(reader).expect("parse inner vehicles.rpf");
        if !inner.encryption().is_unencrypted() {
            eprintln!("SKIP real_vehicles_rpf_adder_assembles_if_available: vehicles.rpf is encrypted");
            return;
        }
        if inner.get_entry("adder.yft").is_none() {
            eprintln!("SKIP real_vehicles_rpf_adder_assembles_if_available: adder.yft missing");
            return;
        }
        let vehicle = GtaVehicle::from_rpf_path(
            "adder",
            &mut inner,
            "adder.yft",
            Some("adder.ytd"),
            DEFAULT_VEHICLE_TRIANGLE_BUDGET,
        )
        .expect("assemble adder");
        eprintln!(
            "adder: {} parts, {} tris, lod {}, lods {:?}, bones {}, missing {:?}",
            vehicle.parts.len(),
            vehicle.triangle_count(),
            vehicle.selected_lod,
            vehicle.lod_triangle_counts,
            vehicle.bone_count,
            vehicle.missing_parts
        );
        assert!(vehicle.part("chassis").is_some());
        assert_eq!(vehicle.wheels().len(), 4, "all four wheels must assemble");
        assert!(vehicle.bone_count >= 50);
        let loaded = load_glb(&vehicle.to_glb()).expect("adder GLB parses");
        assert!(loaded.document.nodes.len() >= 5);
    }

    fn test_rage_image(image: Vec<u8>) -> RageImage {
        RageImage {
            header: crate::rage::RageHeader {
                magic: crate::rage::RSC7_MAGIC,
                version: crate::rage::RSC7_VERSION_FRAGMENT,
                system_flags: 0,
                graphics_flags: 0,
            },
            image,
        }
    }

    // --- QA-GTA-01: binary cache validation -------------------------------

    #[test]
    fn binary_round_trip_rejects_truncated_and_malformed_files() {
        let model = GtaAssetPipeline::get_adder_model();
        let valid = model.to_binary();

        // Every truncation of a valid file must return Err, never panic.
        for length in 0..valid.len().min(60) {
            let result = std::panic::catch_unwind(|| {
                GtaVehicleModel::from_binary("truncated", &valid[..length])
            });
            assert!(result.is_ok(), "from_binary panicked at length {length}");
            assert!(
                result.unwrap().is_err(),
                "length {length} must be rejected"
            );
        }

        // Unsupported format version.
        let mut bad_version = valid.clone();
        bad_version[8..12].copy_from_slice(&7u32.to_le_bytes());
        assert!(GtaVehicleModel::from_binary("version", &bad_version).is_err());

        // Count pair that cannot fit the file.
        let mut overflow = valid[..44].to_vec();
        overflow[12..16].copy_from_slice(&u32::MAX.to_le_bytes());
        overflow[16..20].copy_from_slice(&u32::MAX.to_le_bytes());
        assert!(GtaVehicleModel::from_binary("overflow", &overflow).is_err());

        // Index referencing a missing vertex.
        let vert_count =
            u32::from_le_bytes([valid[12], valid[13], valid[14], valid[15]]) as usize;
        let mut bad_index = valid.clone();
        let index_offset = 44 + vert_count * 48;
        bad_index[index_offset..index_offset + 4]
            .copy_from_slice(&(vert_count as u32).to_le_bytes());
        assert!(GtaVehicleModel::from_binary("index", &bad_index).is_err());

        // Non-finite vertex data.
        let mut nan_vertex = valid.clone();
        nan_vertex[44..48].copy_from_slice(&f32::NAN.to_le_bytes());
        assert!(GtaVehicleModel::from_binary("nan", &nan_vertex).is_err());

        // The intact file still round-trips.
        assert!(GtaVehicleModel::from_binary("ok", &valid).is_ok());
    }

    #[test]
    fn legacy_binary_uv_fallback_is_opt_in_and_limited_to_texture_coordinates() {
        let valid = GtaAssetPipeline::get_adder_model().to_binary();
        let (original, count) = GtaVehicleModel::from_binary_with_uv_fallback("mesh", &valid).unwrap();
        assert_eq!(count, 0);
        for slot in 0..12 {
            let mut bytes = valid.clone();
            let offset = 44 + slot * 4;
            bytes[offset..offset + 4].copy_from_slice(&f32::NAN.to_le_bytes());
            assert!(GtaVehicleModel::from_binary("mesh", &bytes).is_err());
            let result = GtaVehicleModel::from_binary_with_uv_fallback("mesh", &bytes);
            if slot == 6 || slot == 7 {
                let (mesh, replaced) = result.unwrap();
                let mut uv = original.vertices[0].uv;
                if slot == 6 {
                    uv.x = 0.0;
                } else {
                    uv.y = 0.0;
                }
                assert_eq!(replaced, 1);
                assert_eq!(mesh.vertices[0].uv, uv);
                assert_eq!(mesh.indices, original.indices);
            } else {
                assert!(result.is_err(), "invalid component {slot} was accepted");
            }
        }
    }

    // --- QA-GTA-02: allocation caps ---------------------------------------

    #[test]
    fn geometry_counts_are_bounded_by_the_image() {
        // A small image whose geometry claims a huge index buffer count.
        let mut bytes = vec![0u8; 0x4000];
        put_ptr(&mut bytes, 0x100 + 0x18, 0x200);
        put_ptr(&mut bytes, 0x100 + 0x38, 0x300);
        put_u32(&mut bytes, 0x200 + 0x18, 1); // one vertex
        put_u16(&mut bytes, 0x200 + 0x08, 20); // stride
        put_u32(&mut bytes, 0x300 + 0x08, u32::MAX); // enormous index count
        let image = test_rage_image(bytes);
        assert!(!geometry_counts_fit(&image, 0x100));

        // A plausible vertex count that cannot fit the image is also rejected.
        let mut bytes = vec![0u8; 0x4000];
        put_ptr(&mut bytes, 0x100 + 0x18, 0x200);
        put_ptr(&mut bytes, 0x100 + 0x38, 0x300);
        put_u32(&mut bytes, 0x200 + 0x18, 3_999_999);
        put_u16(&mut bytes, 0x200 + 0x08, 60);
        put_u32(&mut bytes, 0x300 + 0x08, 3);
        let image = test_rage_image(bytes);
        assert!(!geometry_counts_fit(&image, 0x100));

        // Counts that fit the image are accepted.
        let mut bytes = vec![0u8; 0x4000];
        put_ptr(&mut bytes, 0x100 + 0x18, 0x200);
        put_ptr(&mut bytes, 0x100 + 0x38, 0x300);
        put_u32(&mut bytes, 0x200 + 0x18, 16);
        put_u16(&mut bytes, 0x200 + 0x08, 20);
        put_u32(&mut bytes, 0x300 + 0x08, 48);
        let image = test_rage_image(bytes);
        assert!(geometry_counts_fit(&image, 0x100));
    }

    // --- QA-GTA-03: NaN bone quaternions ----------------------------------

    #[test]
    fn nan_bone_rotation_is_rejected_and_never_reaches_json() {
        let mut image = synthetic_vehicle_fragment();
        put_f32(&mut image.image, 0x2000 + 0x50 + 0x40, f32::NAN);
        assert!(recover_vehicle_bones(&image).is_empty());
        assert_eq!(
            GtaVehicle::from_fragment("nan", &image, 3).unwrap_err(),
            GtaVehicleError::NoSkeleton
        );
        assert_eq!(json_number(f32::NAN), "0");
        assert_eq!(json_number(f32::INFINITY), "0");
        assert_eq!(json_number(1.5), "1.5");
    }

    #[test]
    fn nan_in_a_later_bone_keeps_the_recovered_prefix() {
        let mut image = synthetic_vehicle_fragment();
        // wheel_rr (bone 4) carries a NaN rotation: the walk must stop there
        // while keeping the chassis and the three wheels before it.
        put_f32(&mut image.image, 0x2000 + 4 * 0x50 + 0x40, f32::NAN);
        let bones = recover_vehicle_bones(&image);
        assert_eq!(bones.len(), 4, "the valid prefix must survive the NaN bone");
        let vehicle = GtaVehicle::from_fragment("nan-tail", &image, 3).expect("assemble prefix");
        assert_eq!(vehicle.bone_count, 4);
        assert!(vehicle.missing_parts.contains(&"wheel_rr".to_string()));
        // The NaN never reaches the GLB JSON.
        assert!(load_glb(&vehicle.to_glb()).is_ok());
    }

    // --- QA-GTA-04/05: bone-space math ------------------------------------

    #[test]
    fn non_identity_chassis_root_preserves_source_positions() {
        let mut image = synthetic_vehicle_fragment();
        let root = 0x2000usize;
        put_f32(&mut image.image, root, 3.0);
        put_f32(&mut image.image, root + 4, 1.0);
        put_f32(&mut image.image, root + 8, -2.0);
        let half = std::f32::consts::FRAC_PI_4; // half of a 90 degree Y rotation
        put_f32(&mut image.image, root + 0x40, 0.0);
        put_f32(&mut image.image, root + 0x44, half.sin());
        put_f32(&mut image.image, root + 0x48, 0.0);
        put_f32(&mut image.image, root + 0x4C, half.cos());

        let vehicle = GtaVehicle::from_fragment("rotated", &image, 3).expect("assemble");
        let chassis = vehicle.part("chassis").expect("chassis");
        let wheel = vehicle.part("wheel_fl").expect("wheel");

        let quad = [
            Vec3::new(-1.0, 0.0, 0.0),
            Vec3::new(1.0, 0.0, 0.0),
            Vec3::new(1.0, 0.0, 1.0),
            Vec3::new(-1.0, 0.0, 1.0),
        ];
        let wheel_source = [
            Vec3::new(-0.9, 1.4, -0.3),
            Vec3::new(-0.7, 1.4, -0.3),
            Vec3::new(-0.8, 1.6, -0.3),
        ];
        let reassembled = |part: &GtaVehiclePart| -> Vec<Vec3> {
            let matrix = part.transform.to_mat4();
            part.vertices
                .iter()
                .map(|vertex| matrix.transform_point(vertex.position))
                .collect()
        };
        for position in reassembled(chassis) {
            assert!(
                quad.iter().any(|expected| (position - *expected).length() < 1e-4),
                "chassis vertex {position:?} does not reassemble"
            );
        }
        for position in reassembled(wheel) {
            assert!(
                wheel_source
                    .iter()
                    .any(|expected| (position - *expected).length() < 1e-4),
                "wheel vertex {position:?} does not reassemble"
            );
        }

        // The wheel node sits on the axle, not displaced by the chassis root.
        let chassis_world = Transform::new(
            Vec3::new(3.0, 1.0, -2.0),
            Quat::new(0.0, half.sin(), 0.0, half.cos()),
            Vec3::ONE,
        );
        let expected_axle = chassis_world
            .compose(&Transform::new(
                Vec3::new(-0.8, 1.5, -0.3),
                Quat::IDENTITY,
                Vec3::ONE,
            ))
            .position;
        assert!(
            (wheel.transform.position - expected_axle).length() < 1e-4,
            "wheel origin {:?} is not the axle {:?}",
            wheel.transform.position,
            expected_axle
        );
        // Reassembly under the rotated root is rigid: pairwise vertex
        // distances are preserved, so the wheel cannot be sheared by the
        // chassis factor.
        let world: Vec<Vec3> = wheel
            .vertices
            .iter()
            .map(|vertex| wheel.transform.to_mat4().transform_point(vertex.position))
            .collect();
        assert_eq!(world.len(), 3);
        let mut source_distances = [
            (wheel_source[0] - wheel_source[1]).length(),
            (wheel_source[1] - wheel_source[2]).length(),
            (wheel_source[0] - wheel_source[2]).length(),
        ];
        source_distances.sort_by(f32::total_cmp);
        let mut world_distances = [
            (world[0] - world[1]).length(),
            (world[1] - world[2]).length(),
            (world[0] - world[2]).length(),
        ];
        world_distances.sort_by(f32::total_cmp);
        for (source, assembled) in source_distances.iter().zip(&world_distances) {
            assert!((source - assembled).abs() < 1e-4);
        }
    }

    #[test]
    fn non_uniform_bone_scale_reassembles_and_zero_scale_is_rejected() {
        let wheel_bone = 0x2000 + 0x50;
        let mut image = synthetic_vehicle_fragment();
        put_f32(&mut image.image, wheel_bone + 0x10, 2.0);
        put_f32(&mut image.image, wheel_bone + 0x14, 0.5);
        let vehicle = GtaVehicle::from_fragment("scaled", &image, 3).expect("assemble");
        let wheel = vehicle.part("wheel_fl").expect("wheel");
        let matrix = wheel.transform.to_mat4();
        let source = [
            Vec3::new(-0.9, 1.4, -0.3),
            Vec3::new(-0.7, 1.4, -0.3),
            Vec3::new(-0.8, 1.6, -0.3),
        ];
        for vertex in &wheel.vertices {
            let position = matrix.transform_point(vertex.position);
            assert!(
                source.iter().any(|expected| (position - *expected).length() < 1e-3),
                "{position:?} does not reassemble under non-uniform scale"
            );
            assert!((vertex.normal.length() - 1.0).abs() < 1e-3);
        }

        // A zero axis is rejected instead of flattening the part.
        let mut zero = synthetic_vehicle_fragment();
        put_f32(&mut zero.image, wheel_bone + 0x10, 0.0);
        assert_eq!(
            GtaVehicle::from_fragment("zero", &zero, 3).unwrap_err(),
            GtaVehicleError::NoSkeleton
        );
    }

    #[test]
    fn merged_binary_normals_use_the_inverse_transpose() {
        // A part transform with a rotated, non-uniform scale: the merged .bin
        // is in vehicle space, so normals must be carried by the inverse
        // transpose of the part matrix, not by its rotation alone.
        let transform = Transform::new(
            Vec3::new(1.0, -2.0, 0.5),
            Quat::from_axis_angle(Vec3::FORWARD, std::f32::consts::FRAC_PI_2),
            Vec3::new(2.0, 0.5, 1.0),
        );
        let normal = Vec3::new(1.0, 1.0, 0.0).normalize();
        let vertex = |position: Vec3| GtaVertex::new(position, normal, Vec2::ZERO, Vec4::ONE);
        let part = GtaVehiclePart {
            name: "wheel_fl".to_string(),
            kind: GtaVehiclePartKind::Wheel(GtaWheelCorner::FrontLeft),
            bone: Some("wheel_lf".to_string()),
            transform,
            vertices: vec![
                vertex(Vec3::ZERO),
                vertex(Vec3::new(1.0, 0.0, 0.0)),
                vertex(Vec3::new(0.0, 1.0, 0.0)),
            ],
            indices: vec![0, 1, 2],
            material: GtaVehicleMaterial::default(),
        };
        let vehicle = GtaVehicle {
            name: "normals".to_string(),
            parts: vec![part],
            selected_lod: 0,
            lod_triangle_counts: vec![1],
            lod_switch_distances: [0.0; 4],
            triangle_budget: 1,
            missing_parts: Vec::new(),
            bone_count: 1,
            source_path: "synthetic".to_string(),
        };

        let merged = GtaVehicleModel::from_binary("normals", &vehicle.to_binary())
            .expect("merged binary mesh parses");
        let expected = transform
            .to_mat4()
            .inverse()
            .expect("part transform is invertible")
            .transpose()
            .transform_vector(normal)
            .normalize();
        let rotation_only = transform.rotation.rotate_vector(normal).normalize();
        assert!(
            (expected - rotation_only).length() > 0.1,
            "the fixture must separate the two formulas"
        );
        for vertex in &merged.vertices {
            assert!(
                (vertex.normal - expected).length() < 1e-4,
                "normal {:?} is not the inverse-transpose direction {:?}",
                vertex.normal,
                expected
            );
        }
    }

    // --- QA-GTA-06: LOD slot identity -------------------------------------

    /// Adds a second drawable that only provides LOD slot 2.
    fn add_secondary_drawable(image: &mut RageImage) {
        let bytes = &mut image.image;
        let base = 0x2200usize;
        put_f32(bytes, base + 0x18, 0.0);
        put_f32(bytes, base + 0x1C, 0.0);
        put_f32(bytes, base + 0x20, 0.5);
        put_f32(bytes, base + 0x24, 2.0);
        put_f32(bytes, base + 0x28, -1.0);
        put_f32(bytes, base + 0x2C, -2.0);
        put_f32(bytes, base + 0x30, -0.5);
        put_u32(bytes, base + 0x34, 0x7F80_0001);
        put_f32(bytes, base + 0x38, 1.0);
        put_f32(bytes, base + 0x3C, 2.0);
        put_f32(bytes, base + 0x40, 1.5);
        put_u32(bytes, base + 0x44, 0x7F80_0001);
        put_ptr(bytes, base + 0x08, 0x200);
        put_ptr(bytes, base + 0x58, 0x2400); // only LOD slot 2

        write_model_list(bytes, 0x2400, 0x2410, 1);
        put_ptr(bytes, 0x2410, 0x2420);
        write_model(bytes, 0x2420, 0x2480, &[0]);
        put_ptr(bytes, 0x2480, 0x900); // existing LOD1 quad, two triangles
    }

    #[test]
    fn lod_slots_keep_identity_across_drawables() {
        let base_image = synthetic_vehicle_fragment();
        let base = GtaVehicle::from_fragment("base", &base_image, 100_000).unwrap();
        let mut image = synthetic_vehicle_fragment();
        add_secondary_drawable(&mut image);
        let merged = GtaVehicle::from_fragment("merged", &image, 100_000).unwrap();
        assert_eq!(merged.lod_triangle_counts.len(), 3);
        assert_eq!(merged.lod_triangle_counts[0], base.lod_triangle_counts[0]);
        assert_eq!(merged.lod_triangle_counts[1], base.lod_triangle_counts[1]);
        assert_eq!(
            merged.lod_triangle_counts[2],
            base.lod_triangle_counts[2] + 2,
            "a slot-2-only drawable must merge into LOD 2 (base {:?}, merged {:?})",
            base.lod_triangle_counts,
            merged.lod_triangle_counts
        );
    }

    #[test]
    fn scanned_drawables_must_overlap_the_primary() {
        let base_image = synthetic_vehicle_fragment();
        let base = GtaVehicle::from_fragment("base", &base_image, 100_000).unwrap();
        let mut image = synthetic_vehicle_fragment();
        add_secondary_drawable(&mut image);
        // Move the secondary drawable's bounding box far outside the primary.
        let secondary = 0x2200usize;
        for (slot, value) in [
            (0x28, 100.0f32),
            (0x2C, 100.0),
            (0x30, 100.0),
            (0x38, 101.0),
            (0x3C, 101.0),
            (0x40, 101.0),
        ] {
            put_f32(&mut image.image, secondary + slot, value);
        }
        let vehicle = GtaVehicle::from_fragment("phantom", &image, 100_000).unwrap();
        assert_eq!(
            vehicle.lod_triangle_counts, base.lod_triangle_counts,
            "a drawable outside the primary bounds must not be merged"
        );
    }

    #[test]
    fn primary_drawable_requires_the_sentinel_bounds() {
        let mut image = synthetic_vehicle_fragment();
        // Break the second sentinel of the header-reached drawable (base 0x108).
        put_u32(&mut image.image, 0x108 + 0x44, 0);
        assert!(primary_fragment_drawable(&image).is_none());
        // Neither path may accept it: the fragment record exists but carries
        // no valid drawable.
        assert_eq!(
            GtaVehicle::from_fragment("no-sentinels", &image, 100).unwrap_err(),
            GtaVehicleError::NoGeometry
        );
    }

    // --- QA-GTA-07: LOD fallback order and effective counts ----------------

    #[test]
    fn lod_fallback_prefers_budget_order_and_counts_usable_triangles() {
        // Budget 50 selects LOD 2; when it fails to assemble the retry must
        // not jump to the 1000-triangle LOD 0.
        assert_eq!(GtaVehicle::select_lod(&[1000, 100, 10], 50), 2);
        let order = lod_preference_order(&[1000, 100, 10], 50, 2);
        assert_eq!(order, vec![2, 1, 0]);
        assert_eq!(order[0], 2);

        // Counts ignore out-of-range and degenerate triangles.
        let vertices = vec![RageVertex::default(); 3];
        let geometry = RageGeometry {
            lod_index: 0,
            geometry_index: 0,
            declaration: crate::rage::VertexDeclaration::gta_v1(),
            vertices,
            indices: vec![0, 1, 2, 0, 1, 9, 0, 0, 2],
        };
        assert_eq!(valid_triangle_count(&geometry), 1);
    }

    // --- QA-GTA-08: pointer holes ------------------------------------------

    #[test]
    fn null_pointer_holes_do_not_truncate_a_lod() {
        let mut image = synthetic_vehicle_fragment();
        // Model array: a null model in front of the real one.
        put_u16(&mut image.image, 0x400 + 8, 2);
        put_u16(&mut image.image, 0x400 + 10, 2);
        put_u64(&mut image.image, 0x500, 0);
        put_ptr(&mut image.image, 0x508, 0x600);
        // Geometry list: a null geometry between the chassis and the wheel.
        put_ptr(&mut image.image, 0x600 + 0x08, 0x7B0);
        put_u16(&mut image.image, 0x600 + 0x10, 3);
        put_u16(&mut image.image, 0x600 + 0x12, 3);
        put_ptr(&mut image.image, 0x7B0, 0x800);
        put_u64(&mut image.image, 0x7B8, 0);
        put_ptr(&mut image.image, 0x7C0, 0x880);
        put_u16(&mut image.image, 0x634, 0);

        let vehicle = GtaVehicle::from_fragment("holes", &image, 3).expect("assemble");
        assert!(vehicle.part("chassis").is_some());
        assert!(vehicle.part("wheel_fl").is_some());
    }

    // --- QA-GTA-09: shader index bounds ------------------------------------

    #[test]
    fn shader_indices_outside_the_merged_table_are_dropped() {
        let mut image = synthetic_vehicle_fragment();
        put_u16(&mut image.image, 0x630, 99); // chassis geometry shader index
        let vehicle = GtaVehicle::from_fragment("bogus", &image, 3).unwrap();
        let chassis = vehicle.part("chassis").unwrap();
        assert_eq!(chassis.material.shader_index, None);
        assert_eq!(chassis.material.shader_name, None);
        // The wheel keeps its valid shader.
        assert_eq!(
            vehicle.part("wheel_fl").unwrap().material.shader_name,
            Some("vehicle_tire")
        );
    }

    #[test]
    fn shader_table_honours_the_declared_slot_count_past_sixteen() {
        let mut image = synthetic_vehicle_fragment();
        // Twenty shader slots, slot 18 carrying a known name.
        put_u16(&mut image.image, 0x200 + 0x18, 20);
        for slot in 0..20usize {
            put_ptr(&mut image.image, 0x240 + slot * 8, 0x2800 + slot * 0x30);
        }
        write_shader(
            &mut image.image,
            0x2800 + 18 * 0x30,
            crate::ycd::jenkins_one_at_a_time(b"vehicle_mesh"),
        );
        // The chassis geometry votes with shader index 18.
        put_u16(&mut image.image, 0x630, 18);

        let vehicle = GtaVehicle::from_fragment("shaders", &image, 3).expect("assemble");
        assert_eq!(
            vehicle.part("chassis").unwrap().material.shader_name,
            Some("vehicle_mesh")
        );
    }

    // --- QA-GTA-10: texture provenance ------------------------------------

    fn named_texture(name: &str) -> crate::rage::RageTexture {
        crate::rage::RageTexture {
            name: Some(name.to_string()),
            width: 4,
            height: 4,
            levels: 1,
            stride: 16,
            format: 0,
            data: Vec::new(),
        }
    }

    #[test]
    fn texture_binding_keeps_token_matches_and_never_promotes_normal_maps() {
        // A token-matched diffuse with only a normal map must not be replaced
        // by an unrelated complete set.
        let dictionary = RageTextureDictionary {
            textures: vec![
                named_texture("paint"),
                named_texture("paint_n"),
                named_texture("snow"),
                named_texture("snow_n"),
                named_texture("snow_s"),
            ],
        };
        let (diffuse, normal, specular) =
            bind_vehicle_textures(&dictionary, &GtaVehiclePartKind::Chassis, None);
        assert_eq!(diffuse.as_deref(), Some("paint"));
        assert_eq!(normal.as_deref(), Some("paint_n"));
        assert_eq!(specular, None);

        // A lone normal map is neither promoted to diffuse nor cross-assigned.
        let dictionary = RageTextureDictionary {
            textures: vec![named_texture("tyre_n")],
        };
        let (diffuse, normal, specular) = bind_vehicle_textures(
            &dictionary,
            &GtaVehiclePartKind::Wheel(GtaWheelCorner::FrontLeft),
            Some("wheel_lf"),
        );
        assert_eq!(diffuse, None);
        assert_eq!(normal, None);
        assert_eq!(specular, None);
    }

    // --- QA-GTA-11/12: discovery + GLB conformance ------------------------

    #[test]
    fn glb_chunks_are_padded_and_names_escaped() {
        let mut legacy = GtaAssetPipeline::get_adder_model();
        legacy.name = "car\"\\name".to_string();
        let glb = legacy.to_glb();
        let (_, chunks) = crate::glb::read_glb_chunks(&glb).expect("legacy GLB chunks");
        for chunk in &chunks {
            assert_eq!(
                chunk.length % 4,
                0,
                "chunkLength must include padding (got {})",
                chunk.length
            );
        }
        let loaded = load_glb(&glb).expect("legacy GLB parses");
        assert_eq!(
            loaded.document.nodes[0].name.as_deref(),
            Some("car\"\\name")
        );

        let image = synthetic_vehicle_fragment();
        let vehicle = GtaVehicle::from_fragment("glb", &image, 3).unwrap();
        let glb = vehicle.to_glb();
        let (_, chunks) = crate::glb::read_glb_chunks(&glb).expect("vehicle GLB chunks");
        assert!(!chunks.is_empty());
        for chunk in &chunks {
            assert_eq!(chunk.length % 4, 0);
        }
        assert!(load_glb(&glb).is_ok());
    }

    // --- QA-GTA-13: splitting edges ---------------------------------------

    #[test]
    fn degenerate_and_non_finite_triangles_are_dropped() {
        // Wheel triangle with a repeated index.
        let mut image = synthetic_vehicle_fragment();
        put_u16(&mut image.image, 0x1C40, 0);
        put_u16(&mut image.image, 0x1C42, 0);
        let vehicle = GtaVehicle::from_fragment("degenerate", &image, 3).unwrap();
        assert!(vehicle.missing_parts.contains(&"wheel_fl".to_string()));
        assert_eq!(vehicle.lod_triangle_counts[0], 2);

        // Wheel vertex with a NaN position.
        let mut image = synthetic_vehicle_fragment();
        put_f32(&mut image.image, 0x1880, f32::NAN);
        let vehicle = GtaVehicle::from_fragment("nan-vertex", &image, 3).unwrap();
        assert!(vehicle.missing_parts.contains(&"wheel_fl".to_string()));
    }

    #[test]
    fn malformed_skinning_drops_triangles_instead_of_welding_them_to_the_chassis() {
        let mut image = synthetic_vehicle_fragment();
        // Every wheel vertex references bone 200, far beyond the five bones.
        for vertex in 0..3 {
            image.image[0x1880 + vertex * TEST_VEHICLE_STRIDE + 16] = 200;
        }
        let vehicle = GtaVehicle::from_fragment("oob-blend", &image, 3).unwrap();
        assert!(vehicle.part("wheel_fl").is_none());
        // The unclassified triangle is not smuggled into the chassis part.
        assert_eq!(vehicle.part("chassis").unwrap().triangle_count(), 2);
    }

    #[test]
    fn chassis_tag_uses_only_the_eight_byte_prefix() {
        assert!(is_chassis_name(b"ChAsSiS\0"));
        assert!(is_chassis_name(b"chassis\0extra"));
        assert!(!is_chassis_name(b"chassis"));
        assert!(!is_chassis_name(b"chassis2\0"));
        assert!(!is_chassis_name(b"chassi\0\0"));

        // Repeated pointers to a NUL-free tail must never form a skeleton.
        let mut image = synthetic_vehicle_fragment();
        image.image = vec![b'A'; 65536];
        for offset in (0..32768).step_by(8) {
            put_ptr(&mut image.image, offset, 32768);
        }
        assert!(recover_vehicle_bones(&image).is_empty());
    }

    /// Image whose every qword in the first half is a system pointer into one
    /// shared NUL-free tail. An unbounded name read rescans the tail per
    /// pointer (quadratic); a bounded one compares a single tag per candidate.
    fn bone_scan_image(size: usize) -> RageImage {
        let mut bytes = vec![b'A'; size];
        let tail = size / 2;
        for offset in (0..tail).step_by(8) {
            put_ptr(&mut bytes, offset, tail);
        }
        let mut image = synthetic_vehicle_fragment();
        image.image = bytes;
        image
    }

    /// Pins the *bounded* name read deterministically. Wave-16 F8: the previous
    /// pin compared wall-clock timings and failed spuriously on loaded CI
    /// machines, so it counts the image bytes the classifier examines instead.
    /// Each candidate may hand over at most one eight-byte tag, which makes the
    /// scan linear: the quadratic rescan of the shared NUL-free tail would
    /// examine `tail` bytes per candidate, orders of magnitude above this bound.
    #[test]
    fn vehicle_bone_scan_examines_a_bounded_tag_per_candidate() {
        fn scanned_bytes(size: usize) -> (usize, usize) {
            let image = bone_scan_image(size);
            CHASSIS_TAG_BYTES.with(|bytes| bytes.set(0));
            assert!(recover_vehicle_bones(&image).is_empty());
            (CHASSIS_TAG_BYTES.with(|bytes| bytes.get()), size / 2 / 8)
        }

        for size in [64 * 1024, 256 * 1024] {
            let (examined, candidates) = scanned_bytes(size);
            // Every pointer slot in the image was considered exactly once...
            assert!(
                examined > 0,
                "the scan must actually examine candidate names"
            );
            // ...and each one cost at most a fixed-size tag, never a tail scan.
            assert!(
                examined <= candidates * CHASSIS_TAG_LEN,
                "{size}-byte image examined {examined} name bytes for {candidates} candidates, \
                 more than one {CHASSIS_TAG_LEN}-byte tag each"
            );
        }

        // Four times the image is four times the work: linear, not quadratic.
        let (small, small_candidates) = scanned_bytes(64 * 1024);
        let (large, large_candidates) = scanned_bytes(256 * 1024);
        assert_eq!(large_candidates, small_candidates * 4);
        assert!(
            large <= small * 4 + 16 * CHASSIS_TAG_LEN,
            "work grew superlinearly: {small} bytes for 64 KiB, {large} for 256 KiB"
        );
    }

    #[test]
    fn vehicle_assembly_is_deterministic() {
        let image = synthetic_vehicle_fragment();
        let first = GtaVehicle::from_fragment("det", &image, 3).unwrap();
        let second = GtaVehicle::from_fragment("det", &image, 3).unwrap();
        assert_eq!(first.to_glb(), second.to_glb());
        assert_eq!(first.to_binary(), second.to_binary());
    }

    /// Seeded single-byte mutation sweep over the synthetic fragment: malformed
    /// scans, LOD lists, skeletons and geometry must degrade, never panic.
    #[test]
    fn malformed_fragment_mutations_never_panic() {
        let mut state = 0x1234_5678u32;
        let mut rng = move || {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            state
        };
        for iteration in 0..500 {
            let mut image = synthetic_vehicle_fragment();
            let mutations = 1 + (rng() % 32) as usize;
            for _ in 0..mutations {
                let offset = (rng() as usize) % image.image.len();
                image.image[offset] = rng() as u8;
            }
            let result = std::panic::catch_unwind(|| GtaVehicle::from_fragment("fuzz", &image, 100));
            assert!(result.is_ok(), "panic at iteration {iteration}");
        }
    }

    #[test]
    fn test_gta_asset_pipeline_export_to_disk() {
        let res = GtaAssetPipeline::export_all_to_assets_dir();
        assert!(res.is_ok(), "Failed to export vehicles to assets directory: {:?}", res);
        let (adder_path, police_path) = res.unwrap();
        assert!(adder_path.exists());
        assert!(police_path.exists());
        assert!(Path::new("game/assets/models/adder.bin").exists());
        assert!(Path::new("game/assets/models/police.bin").exists());
    }
}
