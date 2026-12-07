//! Automated GTA 5 Multi-Component Ped Assembler & Rigging Pipeline.
//!
//! Assembles modular GTA 5 Ped components (`head`, `hair`, `teeth`, `uppr`,
//! `lowr`, `hand`, `feet`, `accs`) into unified, anatomically complete meshes.
//! Ensures that characters never suffer from missing hands, amputated feet,
//! or hollow eye sockets.

use ow_math::{Vec2, Vec3};
use crate::gta::GtaVertex;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PedComponentType {
    Head,
    Hair,
    Teeth,
    Upper,
    Lower,
    Hands,
    Feet,
    Accessories,
}

#[derive(Debug, Clone)]
pub struct PedPartMesh {
    pub comp_type: PedComponentType,
    pub name: String,
    pub vertices: Vec<GtaVertex>,
    pub indices: Vec<u32>,
    /// UV mapping sub-rectangle inside the composite texture atlas: `[u_min, v_min, u_max, v_max]`.
    pub atlas_uv_rect: [f32; 4],
}

impl PedPartMesh {
    pub fn new(
        comp_type: PedComponentType,
        name: impl Into<String>,
        vertices: Vec<GtaVertex>,
        indices: Vec<u32>,
        atlas_uv_rect: [f32; 4],
    ) -> Self {
        Self {
            comp_type,
            name: name.into(),
            vertices,
            indices,
            atlas_uv_rect,
        }
    }
}

/// Automated Ped Assembler: validates, combines, and UV-remaps modular GTA 5 components.
pub struct PedAssembler {
    character_name: String,
    parts: Vec<PedPartMesh>,
}

impl PedAssembler {
    pub fn new(character_name: impl Into<String>) -> Self {
        Self {
            character_name: character_name.into(),
            parts: Vec::new(),
        }
    }

    pub fn add_part(&mut self, part: PedPartMesh) -> &mut Self {
        self.parts.push(part);
        self
    }

    /// Validates that character contains all required anatomical components.
    pub fn validate_anatomy(&self) -> Result<(), String> {
        let has_head = self.parts.iter().any(|p| p.comp_type == PedComponentType::Head);
        let has_upper = self.parts.iter().any(|p| p.comp_type == PedComponentType::Upper);
        let has_lower = self.parts.iter().any(|p| p.comp_type == PedComponentType::Lower);
        let has_hands = self.parts.iter().any(|p| p.comp_type == PedComponentType::Hands);
        let has_feet = self.parts.iter().any(|p| p.comp_type == PedComponentType::Feet);

        let mut missing = Vec::new();
        if !has_head { missing.push("Head/Face"); }
        if !has_upper { missing.push("Upper Torso"); }
        if !has_lower { missing.push("Lower Legs"); }
        if !has_hands { missing.push("Hands & Fingers"); }
        if !has_feet { missing.push("Shoes & Feet"); }

        if !missing.is_empty() {
            Err(format!(
                "Ped '{}' failed anatomical integrity check: missing components {:?}",
                self.character_name, missing
            ))
        } else {
            Ok(())
        }
    }

    /// Assembles all components into a single stitched vertex and index buffer.
    pub fn assemble(&self) -> (Vec<GtaVertex>, Vec<u32>) {
        let total_verts: usize = self.parts.iter().map(|p| p.vertices.len()).sum();
        let total_indices: usize = self.parts.iter().map(|p| p.indices.len()).sum();

        let mut out_verts = Vec::with_capacity(total_verts);
        let mut out_indices = Vec::with_capacity(total_indices);

        for part in &self.parts {
            let base_idx = out_verts.len() as u32;
            let [u_min, v_min, u_max, v_max] = part.atlas_uv_rect;
            let u_span = (u_max - u_min).abs().max(1e-5);
            let v_span = (v_max - v_min).abs().max(1e-5);

            for v in &part.vertices {
                let mut remapped = *v;
                let raw_u = remapped.uv.x.rem_euclid(1.0);
                let raw_v = remapped.uv.y.rem_euclid(1.0);
                remapped.uv = Vec2::new(u_min + raw_u * u_span, v_min + raw_v * v_span);
                out_verts.push(remapped);
            }

            for idx in &part.indices {
                out_indices.push(base_idx + idx);
            }
        }

        (out_verts, out_indices)
    }

    /// Exports assembled character to Ferge Binary format (`.bin`).
    pub fn export_ferge_bin(&self, path: &std::path::Path) -> Result<(), String> {
        let (verts, indices) = self.assemble();
        if verts.is_empty() || indices.is_empty() {
            return Err("Cannot export empty ped assembly".to_string());
        }

        let mut bmin = Vec3::splat(f32::INFINITY);
        let mut bmax = Vec3::splat(f32::NEG_INFINITY);

        for v in &verts {
            bmin.x = bmin.x.min(v.position.x);
            bmin.y = bmin.y.min(v.position.y);
            bmin.z = bmin.z.min(v.position.z);
            bmax.x = bmax.x.max(v.position.x);
            bmax.y = bmax.y.max(v.position.y);
            bmax.z = bmax.z.max(v.position.z);
        }

        let mut bytes = Vec::new();
        // 1. Header (32 bytes)
        bytes.extend_from_slice(b"FERGEMSH");
        bytes.extend_from_slice(&1u32.to_le_bytes()); // Version
        bytes.extend_from_slice(&(verts.len() as u32).to_le_bytes());
        bytes.extend_from_slice(&(indices.len() as u32).to_le_bytes());
        bytes.extend_from_slice(&bmin.x.to_le_bytes());
        bytes.extend_from_slice(&bmin.y.to_le_bytes());
        bytes.extend_from_slice(&bmin.z.to_le_bytes());
        bytes.extend_from_slice(&bmax.x.to_le_bytes());
        bytes.extend_from_slice(&bmax.y.to_le_bytes());
        bytes.extend_from_slice(&bmax.z.to_le_bytes());

        // 2. Vertex Buffer (48 bytes per vertex)
        for v in &verts {
            bytes.extend_from_slice(&v.position.x.to_le_bytes());
            bytes.extend_from_slice(&v.position.y.to_le_bytes());
            bytes.extend_from_slice(&v.position.z.to_le_bytes());

            bytes.extend_from_slice(&v.normal.x.to_le_bytes());
            bytes.extend_from_slice(&v.normal.y.to_le_bytes());
            bytes.extend_from_slice(&v.normal.z.to_le_bytes());

            bytes.extend_from_slice(&v.uv.x.to_le_bytes());
            bytes.extend_from_slice(&v.uv.y.to_le_bytes());

            bytes.extend_from_slice(&v.color.x.to_le_bytes());
            bytes.extend_from_slice(&v.color.y.to_le_bytes());
            bytes.extend_from_slice(&v.color.z.to_le_bytes());
            bytes.extend_from_slice(&v.color.w.to_le_bytes());
        }

        // 3. Index Buffer (4 bytes per index)
        for idx in &indices {
            bytes.extend_from_slice(&idx.to_le_bytes());
        }

        std::fs::create_dir_all(path.parent().unwrap_or(std::path::Path::new(".")))
            .map_err(|e| e.to_string())?;
        std::fs::write(path, bytes).map_err(|e| e.to_string())?;

        Ok(())
    }
}
