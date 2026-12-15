//! Automated GTA 5 Multi-Component Ped Assembler & Rigging Pipeline.
//!
//! Assembles modular GTA 5 Ped components (`head`, `decl`, `teef`, `uppr`,
//! `lowr`, `hand`, `feet`, `hair`, `accs`) into unified, anatomically complete
//! meshes. Ensures that characters never suffer from missing hands, amputated
//! feet, or hollow eye sockets.
//!
//! [`PedAssembler::assemble_complete`] walks the canonical component order,
//! remaps every part's UVs into its atlas sub-rectangle, records one
//! [`PedMaterialBinding`] per assembled slot, and substitutes a procedural
//! fallback for every missing *required* component. A `decl` part carries no
//! geometry of its own: when it is missing it is bound to the head material so
//! the face overlay still has a texture. Optional slots (`hair`, `accs`) are
//! simply skipped when absent.

use std::path::Path;

use crate::gta::GtaVertex;
use ow_math::{Vec2, Vec3, Vec4};

/// Minimum normalized triangle area below which a triangle is degenerate.
const DEGENERATE_TRIANGLE_EPSILON: f32 = 1.0e-6;

/// A modular ped component slot.
///
/// The order of [`PedComponentType::ALL`] is the canonical assembly order and
/// follows the anatomical hierarchy from head to feet.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum PedComponentType {
    Head,
    Decl,
    Teeth,
    Upper,
    Lower,
    Hands,
    Feet,
    Hair,
    Accessories,
}

impl PedComponentType {
    /// Every component slot, in canonical assembly order.
    pub const ALL: [PedComponentType; 9] = [
        PedComponentType::Head,
        PedComponentType::Decl,
        PedComponentType::Teeth,
        PedComponentType::Upper,
        PedComponentType::Lower,
        PedComponentType::Hands,
        PedComponentType::Feet,
        PedComponentType::Hair,
        PedComponentType::Accessories,
    ];

    /// Slots a complete ped must provide (directly or through a fallback).
    pub const REQUIRED: [PedComponentType; 7] = [
        PedComponentType::Head,
        PedComponentType::Decl,
        PedComponentType::Teeth,
        PedComponentType::Upper,
        PedComponentType::Lower,
        PedComponentType::Hands,
        PedComponentType::Feet,
    ];

    /// GTA component-folder name of the slot (`head`, `uppr`, ...).
    pub fn component_name(self) -> &'static str {
        match self {
            PedComponentType::Head => "head",
            PedComponentType::Decl => "decl",
            PedComponentType::Teeth => "teef",
            PedComponentType::Upper => "uppr",
            PedComponentType::Lower => "lowr",
            PedComponentType::Hands => "hand",
            PedComponentType::Feet => "feet",
            PedComponentType::Hair => "hair",
            PedComponentType::Accessories => "accs",
        }
    }

    /// Resolves a loose component name (case-insensitive) to a slot.
    ///
    /// Accepts the GTA folder names as well as common long forms
    /// (`teeth`, `hands`, `upper`, `lower`, `shoes`, `accessories`, ...).
    pub fn from_component_name(name: &str) -> Option<Self> {
        let normalized = name.trim().to_ascii_lowercase();
        match normalized.as_str() {
            "head" | "face" => Some(PedComponentType::Head),
            "decl" | "head_decl" | "face_decl" => Some(PedComponentType::Decl),
            "teef" | "teeth" => Some(PedComponentType::Teeth),
            "uppr" | "upper" | "torso" => Some(PedComponentType::Upper),
            "lowr" | "lower" | "legs" => Some(PedComponentType::Lower),
            "hand" | "hands" => Some(PedComponentType::Hands),
            "feet" | "foot" | "shoes" => Some(PedComponentType::Feet),
            "hair" => Some(PedComponentType::Hair),
            "accs" | "accessories" | "props" => Some(PedComponentType::Accessories),
            _ => None,
        }
    }

    /// True when a complete ped needs this slot.
    pub fn is_required(self) -> bool {
        Self::REQUIRED.contains(&self)
    }

    /// Texture used when a part provides no explicit material.
    pub fn default_texture(self) -> &'static str {
        match self {
            PedComponentType::Head => "ped_head_diffuse",
            PedComponentType::Decl => "ped_decl_diffuse",
            PedComponentType::Teeth => "ped_teef_diffuse",
            PedComponentType::Upper => "ped_uppr_diffuse",
            PedComponentType::Lower => "ped_lowr_diffuse",
            PedComponentType::Hands => "ped_hand_diffuse",
            PedComponentType::Feet => "ped_feet_diffuse",
            PedComponentType::Hair => "ped_hair_diffuse",
            PedComponentType::Accessories => "ped_accs_diffuse",
        }
    }

    /// Texture used by a procedural fallback for this slot.
    pub fn fallback_texture(self) -> &'static str {
        match self {
            PedComponentType::Head => "ped_head_fallback",
            PedComponentType::Decl => "ped_decl_fallback",
            PedComponentType::Teeth => "ped_teef_fallback",
            PedComponentType::Upper => "ped_uppr_fallback",
            PedComponentType::Lower => "ped_lowr_fallback",
            PedComponentType::Hands => "ped_hand_fallback",
            PedComponentType::Feet => "ped_feet_fallback",
            PedComponentType::Hair => "ped_hair_fallback",
            PedComponentType::Accessories => "ped_accs_fallback",
        }
    }
}

/// Material maps of a ped part.
///
/// `texture` is the diffuse name and stays the only required slot; the
/// tangent-space and auxiliary maps are optional so a diffuse-only part keeps
/// working exactly as before.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PedMaterial {
    /// Diffuse texture name in the ped's texture dictionary.
    pub texture: String,
    /// Tangent-space normal map name.
    pub normal: Option<String>,
    /// Specular (or packed surface) map name.
    pub specular: Option<String>,
    /// Detail-albedo map name.
    pub detail: Option<String>,
    /// Wrinkle-normal map name.
    pub wrinkle: Option<String>,
}

impl PedMaterial {
    /// Creates a material bound to `texture` (diffuse) with no other maps.
    pub fn new(texture: impl Into<String>) -> Self {
        Self {
            texture: texture.into(),
            ..Self::default()
        }
    }

    /// Binds a tangent-space normal map.
    pub fn with_normal(mut self, texture: impl Into<String>) -> Self {
        self.normal = Some(texture.into());
        self
    }

    /// Binds a specular (or packed surface) map.
    pub fn with_specular(mut self, texture: impl Into<String>) -> Self {
        self.specular = Some(texture.into());
        self
    }

    /// Binds a detail-albedo map.
    pub fn with_detail(mut self, texture: impl Into<String>) -> Self {
        self.detail = Some(texture.into());
        self
    }

    /// Binds a wrinkle-normal map.
    pub fn with_wrinkle(mut self, texture: impl Into<String>) -> Self {
        self.wrinkle = Some(texture.into());
        self
    }

    /// Texture name bound to `slot`, when the material declares one.
    ///
    /// The diffuse slot is absent when [`PedMaterial::texture`] is empty.
    pub fn map(&self, slot: PedTextureMap) -> Option<&str> {
        match slot {
            PedTextureMap::Diffuse => (!self.texture.is_empty()).then_some(self.texture.as_str()),
            PedTextureMap::Normal => self.normal.as_deref(),
            PedTextureMap::Specular => self.specular.as_deref(),
            PedTextureMap::Detail => self.detail.as_deref(),
            PedTextureMap::Wrinkle => self.wrinkle.as_deref(),
        }
    }

    /// Binds (`Some`) or clears (`None`) the texture of `slot`.
    pub fn set_map(&mut self, slot: PedTextureMap, texture: Option<String>) {
        match slot {
            PedTextureMap::Diffuse => self.texture = texture.unwrap_or_default(),
            PedTextureMap::Normal => self.normal = texture,
            PedTextureMap::Specular => self.specular = texture,
            PedTextureMap::Detail => self.detail = texture,
            PedTextureMap::Wrinkle => self.wrinkle = texture,
        }
    }
}

/// Material map slot of a ped part, in GPU binding order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PedTextureMap {
    Diffuse,
    Normal,
    Specular,
    Detail,
    Wrinkle,
}

impl PedTextureMap {
    /// Every map slot, in GPU binding order.
    pub const ALL: [PedTextureMap; 5] = [
        PedTextureMap::Diffuse,
        PedTextureMap::Normal,
        PedTextureMap::Specular,
        PedTextureMap::Detail,
        PedTextureMap::Wrinkle,
    ];

    /// Classifies a ped texture name into its material slot.
    ///
    /// Understands the GTA naming conventions: explicit wrinkle maps
    /// (`head_wrinkle_*`), detail sampler names (`*_detail*`, `DetailSampler`),
    /// and the `_n` / `_s` / `_d` suffixes with their long forms
    /// (`normal`, `bump`, `spec`, `diffuse`). Unknown names return `None` so a
    /// texture is never bound to the wrong slot.
    pub fn from_texture_name(name: &str) -> Option<Self> {
        let name = name.trim().to_ascii_lowercase();
        if name.is_empty() {
            return None;
        }
        // Wrinkle maps are named explicitly.
        if name.contains("wrinkle") {
            return Some(PedTextureMap::Wrinkle);
        }
        // Detail maps come from the detail sampler (`*_detail*`, `DetailSampler`).
        if name.contains("detail") {
            return Some(PedTextureMap::Detail);
        }
        let suffix = |tag: &str| name.rsplit('_').next() == Some(tag);
        if name.contains("normal") || name.contains("bump") || suffix("n") {
            return Some(PedTextureMap::Normal);
        }
        if name.contains("spec") || suffix("s") {
            return Some(PedTextureMap::Specular);
        }
        if name.contains("diffuse") || name.contains("diff") || suffix("d") {
            return Some(PedTextureMap::Diffuse);
        }
        None
    }
}

/// Where an assembled slot came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PedPartSource {
    /// The caller supplied the part.
    Provided,
    /// A procedural or material-only fallback was substituted.
    Fallback,
}

/// Material binding of one assembled component slot.
#[derive(Debug, Clone, PartialEq)]
pub struct PedMaterialBinding {
    /// Slot the binding belongs to.
    pub comp_type: PedComponentType,
    /// Drawable name the geometry came from.
    pub drawable: String,
    /// Diffuse texture name.
    pub texture: String,
    /// Normal map texture name, when the part declares one.
    pub normal: Option<String>,
    /// Specular (or packed surface) map texture name, when the part declares
    /// one.
    pub specular: Option<String>,
    /// Detail-albedo map texture name, when the part declares one.
    pub detail: Option<String>,
    /// Wrinkle-normal map texture name, when the part declares one.
    pub wrinkle: Option<String>,
    /// UV sub-rectangle of the part in the composite atlas.
    pub uv_rect: [f32; 4],
    /// First index written for this slot into the assembled index buffer.
    ///
    /// Material-only bindings have a zero `index_count` and share this offset
    /// with the next slot, so bindings partition the buffer but their
    /// `first_index` values are not strictly increasing.
    pub first_index: u32,
    /// Number of indices written for this slot.
    pub index_count: u32,
    /// Complete triangles dropped because they were degenerate or referenced
    /// missing vertices. Non-zero means the slot was only partially usable.
    pub dropped_triangles: u32,
    /// Whether the geometry was provided or generated.
    pub source: PedPartSource,
}

impl PedMaterialBinding {
    /// Texture name bound to `slot`, when the part declares one.
    pub fn map(&self, slot: PedTextureMap) -> Option<&str> {
        match slot {
            PedTextureMap::Diffuse => (!self.texture.is_empty()).then_some(self.texture.as_str()),
            PedTextureMap::Normal => self.normal.as_deref(),
            PedTextureMap::Specular => self.specular.as_deref(),
            PedTextureMap::Detail => self.detail.as_deref(),
            PedTextureMap::Wrinkle => self.wrinkle.as_deref(),
        }
    }
}

/// One loose ped component mesh.
#[derive(Debug, Clone)]
pub struct PedPartMesh {
    pub comp_type: PedComponentType,
    pub name: String,
    pub vertices: Vec<GtaVertex>,
    pub indices: Vec<u32>,
    /// UV mapping sub-rectangle inside the composite texture atlas: `[u_min, v_min, u_max, v_max]`.
    pub atlas_uv_rect: [f32; 4],
    /// Diffuse material, when the part declares one.
    pub material: Option<PedMaterial>,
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
            material: None,
        }
    }

    /// Creates a part from a loose component name (`head`, `uppr`, `teef`, ...).
    ///
    /// Returns `None` for an unknown component name.
    #[allow(clippy::too_many_arguments)]
    pub fn for_component(
        component_name: &str,
        drawable: impl Into<String>,
        vertices: Vec<GtaVertex>,
        indices: Vec<u32>,
        atlas_uv_rect: [f32; 4],
        texture: Option<String>,
    ) -> Option<Self> {
        let comp_type = PedComponentType::from_component_name(component_name)?;
        Some(Self {
            comp_type,
            name: drawable.into(),
            vertices,
            indices,
            atlas_uv_rect,
            material: texture.map(PedMaterial::new),
        })
    }

    /// Binds an explicit material to the part.
    pub fn with_material(mut self, material: PedMaterial) -> Self {
        self.material = Some(material);
        self
    }

    /// Binds an explicit diffuse texture to the part.
    pub fn with_texture(mut self, texture: impl Into<String>) -> Self {
        self.material = Some(PedMaterial::new(texture));
        self
    }

    /// Diffuse texture of the part, falling back to the slot default.
    pub fn texture(&self) -> &str {
        match &self.material {
            Some(material) => &material.texture,
            None => self.comp_type.default_texture(),
        }
    }

    /// True when the part has no renderable triangle.
    ///
    /// A part with vertices but with an incomplete triangle, or whose every
    /// triangle is degenerate or references a missing vertex, counts as empty
    /// so the assembly can fall back instead of reporting a slot that renders
    /// nothing.
    pub fn is_empty(&self) -> bool {
        self.vertices.is_empty() || !self.has_valid_triangle()
    }

    /// True when at least one complete triangle is renderable.
    ///
    /// A renderable triangle has three distinct in-range indices, finite
    /// positions and a non-zero area.
    pub fn has_valid_triangle(&self) -> bool {
        self.indices
            .as_chunks::<3>()
            .0
            .iter()
            .any(|triangle| self.triangle_is_usable(triangle))
    }

    /// True when one complete triangle is renderable.
    fn triangle_is_usable(&self, triangle: &[u32]) -> bool {
        let (Some(&i0), Some(&i1), Some(&i2)) =
            (triangle.first(), triangle.get(1), triangle.get(2))
        else {
            return false;
        };
        let (a, b, c) = (i0 as usize, i1 as usize, i2 as usize);
        if a == b || b == c || a == c {
            return false;
        }
        let (Some(va), Some(vb), Some(vc)) =
            (self.vertices.get(a), self.vertices.get(b), self.vertices.get(c))
        else {
            return false;
        };
        if !is_finite_vec3(va.position)
            || !is_finite_vec3(vb.position)
            || !is_finite_vec3(vc.position)
        {
            return false;
        }
        let edge1 = vb.position - va.position;
        let edge2 = vc.position - va.position;
        let scale = edge1.length().max(edge2.length()).max(1.0);
        edge1.cross(edge2).length() > DEGENERATE_TRIANGLE_EPSILON * scale * scale
    }

    /// Number of complete triangles in the part.
    pub fn triangle_count(&self) -> usize {
        self.indices.len() / 3
    }
}

/// Result of assembling a complete ped with fallbacks.
#[derive(Debug, Clone, PartialEq)]
pub struct AssembledPed {
    /// Character name the assembly was created for.
    pub name: String,
    /// Stitched vertex buffer.
    pub vertices: Vec<GtaVertex>,
    /// Stitched index buffer, relative to `vertices`.
    pub indices: Vec<u32>,
    /// One material binding per assembled slot, in canonical order.
    pub materials: Vec<PedMaterialBinding>,
    /// Required slots that had to be filled by a fallback.
    pub missing: Vec<PedComponentType>,
}

impl AssembledPed {
    /// True when every required slot was provided by the caller.
    pub fn is_complete(&self) -> bool {
        self.missing.is_empty()
    }

    /// Number of triangles in the assembled mesh.
    pub fn triangle_count(&self) -> usize {
        self.indices.len() / 3
    }

    /// Material binding of a slot, when the slot was assembled.
    pub fn material_for(&self, comp_type: PedComponentType) -> Option<&PedMaterialBinding> {
        self.materials
            .iter()
            .find(|binding| binding.comp_type == comp_type)
    }

    /// Axis-aligned bounds of the assembled vertices.
    ///
    /// Non-finite positions are skipped; `None` is returned when no vertex has
    /// a finite position.
    pub fn bounds(&self) -> Option<(Vec3, Vec3)> {
        let mut min = Vec3::splat(f32::INFINITY);
        let mut max = Vec3::splat(f32::NEG_INFINITY);
        let mut any = false;
        for vertex in &self.vertices {
            let position = vertex.position;
            if !position.x.is_finite() || !position.y.is_finite() || !position.z.is_finite() {
                continue;
            }
            any = true;
            min.x = min.x.min(position.x);
            min.y = min.y.min(position.y);
            min.z = min.z.min(position.z);
            max.x = max.x.max(position.x);
            max.y = max.y.max(position.y);
            max.z = max.z.max(position.z);
        }
        any.then_some((min, max))
    }

    /// Exports the assembled ped to the Ferge binary mesh format (`.bin`).
    pub fn export_ferge_bin(&self, path: &Path) -> Result<(), String> {
        write_ferge_mesh(path, &self.vertices, &self.indices)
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

    /// Creates an assembler from an iterator of loose components.
    pub fn from_components(
        character_name: impl Into<String>,
        parts: impl IntoIterator<Item = PedPartMesh>,
    ) -> Self {
        let mut assembler = Self::new(character_name);
        for part in parts {
            assembler.add_part(part);
        }
        assembler
    }

    pub fn add_part(&mut self, part: PedPartMesh) -> &mut Self {
        self.parts.push(part);
        self
    }

    /// All added parts, in insertion order.
    pub fn parts(&self) -> &[PedPartMesh] {
        &self.parts
    }

    /// Raw last part of a slot, including an empty override.
    ///
    /// Later parts override earlier ones even when they carry no geometry.
    /// See [`PedAssembler::effective_part`] for the last renderable part.
    pub fn part(&self, comp_type: PedComponentType) -> Option<&PedPartMesh> {
        self.parts
            .iter()
            .rev()
            .find(|part| part.comp_type == comp_type)
    }

    /// Last part of a slot that can contribute to the assembly.
    ///
    /// An empty part carries no geometry, so it never shadows a usable part of
    /// the same slot. `Decl` is the exception: it is a material-only overlay,
    /// so a provided decl part always counts even without geometry.
    pub fn effective_part(&self, comp_type: PedComponentType) -> Option<&PedPartMesh> {
        self.parts.iter().rev().find(|part| {
            part.comp_type == comp_type
                && (!part.is_empty() || comp_type == PedComponentType::Decl)
        })
    }

    /// Validates that character contains all required anatomical components.
    pub fn validate_anatomy(&self) -> Result<(), String> {
        let mut missing = Vec::new();
        for comp_type in PedComponentType::REQUIRED {
            if self.effective_part(comp_type).is_none() {
                missing.push(comp_type.component_name());
            }
        }

        if !missing.is_empty() {
            Err(format!(
                "Ped '{}' failed anatomical integrity check: missing components {:?}",
                self.character_name, missing
            ))
        } else {
            Ok(())
        }
    }

    /// Stitches every renderable added part into one vertex and index buffer,
    /// in insertion order and without fallbacks.
    ///
    /// Duplicate slots are all included and no fallback is generated. Use
    /// [`PedAssembler::assemble_complete`] for a coherent one-part-per-slot ped;
    /// this method is the low-level "concatenate what was added" path. Parts
    /// without a renderable triangle are skipped so no orphan vertices leak
    /// into the output.
    pub fn assemble(&self) -> (Vec<GtaVertex>, Vec<u32>) {
        let mut out_verts = Vec::new();
        let mut out_indices = Vec::new();
        for part in self.parts.iter().filter(|part| !part.is_empty()) {
            append_part(
                &mut out_verts,
                &mut out_indices,
                part,
                PedPartSource::Provided,
            );
        }
        (out_verts, out_indices)
    }

    /// Assembles a complete ped: one part per slot (last non-empty part wins),
    /// material bindings for every slot, and procedural fallbacks for missing
    /// required components.
    ///
    /// [`PedAssembler::part`] still returns the raw last part of a slot,
    /// including an empty override; this method uses
    /// [`PedAssembler::effective_part`].
    pub fn assemble_complete(&self) -> AssembledPed {
        let mut vertices = Vec::new();
        let mut indices = Vec::new();
        let mut materials = Vec::new();
        let mut missing = Vec::new();
        let mut head_texture: Option<String> = None;

        for comp_type in PedComponentType::ALL {
            if let Some(part) = self.effective_part(comp_type) {
                let binding = append_part(
                    &mut vertices,
                    &mut indices,
                    part,
                    PedPartSource::Provided,
                );
                if comp_type == PedComponentType::Head {
                    head_texture = Some(binding.texture.clone());
                }
                materials.push(binding);
                continue;
            }

            if !comp_type.is_required() {
                continue;
            }
            missing.push(comp_type);

            if comp_type == PedComponentType::Decl {
                // A decl has no geometry of its own; it overlays the head material.
                let texture = head_texture
                    .clone()
                    .unwrap_or_else(|| comp_type.fallback_texture().to_string());
                materials.push(PedMaterialBinding {
                    comp_type,
                    drawable: format!("{}_fallback", comp_type.component_name()),
                    texture,
                    normal: None,
                    specular: None,
                    detail: None,
                    wrinkle: None,
                    uv_rect: [0.0, 0.0, 1.0, 1.0],
                    first_index: u32::try_from(indices.len()).unwrap_or(u32::MAX),
                    index_count: 0,
                    dropped_triangles: 0,
                    source: PedPartSource::Fallback,
                });
                continue;
            }

            if let Some(fallback) = fallback_part(comp_type) {
                let binding = append_part(
                    &mut vertices,
                    &mut indices,
                    &fallback,
                    PedPartSource::Fallback,
                );
                if comp_type == PedComponentType::Head {
                    head_texture = Some(binding.texture.clone());
                }
                materials.push(binding);
            }
        }

        AssembledPed {
            name: self.character_name.clone(),
            vertices,
            indices,
            materials,
            missing,
        }
    }

    /// Exports the complete ped assembly to the Ferge binary format (`.bin`).
    ///
    /// This uses [`PedAssembler::assemble_complete`], so it always matches
    /// [`AssembledPed::export_ferge_bin`] for the same assembler.
    pub fn export_ferge_bin(&self, path: &Path) -> Result<(), String> {
        self.assemble_complete().export_ferge_bin(path)
    }
}

/// Wraps a tiling UV coordinate into `[0, 1]`, preserving the exact upper edge.
fn wrap_uv(value: f32) -> f32 {
    if value == 1.0 {
        1.0
    } else if value.is_finite() {
        value.rem_euclid(1.0)
    } else {
        0.0
    }
}

/// True when every component of a 2D vector is finite.
fn is_finite_vec2(v: Vec2) -> bool {
    v.x.is_finite() && v.y.is_finite()
}

/// True when every component of a 3D vector is finite.
fn is_finite_vec3(v: Vec3) -> bool {
    v.x.is_finite() && v.y.is_finite() && v.z.is_finite()
}

/// True when every component of a 4D vector is finite.
fn is_finite_vec4(v: Vec4) -> bool {
    v.x.is_finite() && v.y.is_finite() && v.z.is_finite() && v.w.is_finite()
}

/// Normalizes an atlas UV rectangle.
///
/// Each axis is handled independently: a non-finite corner expands that axis
/// to `[0, 1]` instead of discarding the valid axis, otherwise the corners are
/// ordered min/max and clamped to `[0, 1]`. An axis that ends up with zero
/// span (a rect entirely outside the unit square or a degenerate rect) is
/// expanded to `[0, 1]` too, so a malformed rect never collapses a part's
/// texture contribution to a point. The returned rectangle is what both the
/// remapped vertices and the material binding use.
fn sanitize_uv_rect(rect: [f32; 4]) -> [f32; 4] {
    fn axis(a: f32, b: f32) -> (f32, f32) {
        if !a.is_finite() || !b.is_finite() {
            return (0.0, 1.0);
        }
        let min = a.min(b).clamp(0.0, 1.0);
        let max = a.max(b).clamp(0.0, 1.0);
        if min == max {
            (0.0, 1.0)
        } else {
            (min, max)
        }
    }
    let (u_min, u_max) = axis(rect[0], rect[2]);
    let (v_min, v_max) = axis(rect[1], rect[3]);
    [u_min, v_min, u_max, v_max]
}

/// Appends the renderable geometry of one part and returns its material binding.
///
/// The atlas rectangle is sanitized first (see [`sanitize_uv_rect`]); UVs are
/// wrapped into `[0, 1)`, remapped into that rectangle and clamped to it.
/// Only usable triangles are kept and only the vertices they reference are
/// copied, so orphan vertices cannot poison bounds or the export. Degenerate
/// normals become [`Vec3::UP`] and non-finite colours become [`Vec4::ONE`].
fn append_part(
    out_verts: &mut Vec<GtaVertex>,
    out_indices: &mut Vec<u32>,
    part: &PedPartMesh,
    source: PedPartSource,
) -> PedMaterialBinding {
    let uv_rect = sanitize_uv_rect(part.atlas_uv_rect);
    let [u_min, v_min, u_max, v_max] = uv_rect;
    let u_span = u_max - u_min;
    let v_span = v_max - v_min;
    let first_index = u32::try_from(out_indices.len()).unwrap_or(u32::MAX);

    // Keep only usable triangles and remember which vertices they use.
    let mut used = vec![false; part.vertices.len()];
    let mut kept: Vec<[u32; 3]> = Vec::new();
    for triangle in part.indices.as_chunks::<3>().0 {
        if !part.triangle_is_usable(triangle) {
            continue;
        }
        for &index in triangle {
            used[index as usize] = true;
        }
        kept.push([triangle[0], triangle[1], triangle[2]]);
    }
    let dropped_triangles =
        u32::try_from(part.indices.len() / 3 - kept.len()).unwrap_or(u32::MAX);
    let material = part.material.as_ref();
    let binding = |index_count| PedMaterialBinding {
        comp_type: part.comp_type,
        drawable: part.name.clone(),
        texture: part.texture().to_string(),
        normal: material.and_then(|material| material.normal.clone()),
        specular: material.and_then(|material| material.specular.clone()),
        detail: material.and_then(|material| material.detail.clone()),
        wrinkle: material.and_then(|material| material.wrinkle.clone()),
        uv_rect,
        first_index,
        index_count,
        dropped_triangles,
        source,
    };
    if kept.is_empty() {
        return binding(0);
    }

    // Reserve the exact ranges first so a u32 overflow cannot leave a
    // half-written part behind.
    let used_count = used.iter().filter(|used| **used).count();
    let Some(vertex_end) = out_verts.len().checked_add(used_count) else {
        return binding(0);
    };
    let Some(kept_indices) = kept
        .len()
        .checked_mul(3)
        .and_then(|count| u32::try_from(count).ok())
    else {
        return binding(0);
    };
    let Some(_index_end) = u32::try_from(out_indices.len())
        .ok()
        .and_then(|start| start.checked_add(kept_indices))
    else {
        return binding(0);
    };
    if u32::try_from(vertex_end).is_err() {
        return binding(0);
    }

    let mut remap = vec![u32::MAX; part.vertices.len()];
    for (index, vertex) in part.vertices.iter().enumerate() {
        if !used[index] {
            continue;
        }
        let Ok(new_index) = u32::try_from(out_verts.len()) else {
            return binding(0);
        };
        remap[index] = new_index;

        let mut vertex = *vertex;
        vertex.normal = if is_finite_vec3(vertex.normal) && vertex.normal.length_squared() > 0.0 {
            vertex.normal
        } else {
            Vec3::UP
        };
        vertex.color = if is_finite_vec4(vertex.color) {
            vertex.color
        } else {
            Vec4::ONE
        };
        let raw_u = wrap_uv(vertex.uv.x);
        let raw_v = wrap_uv(vertex.uv.y);
        vertex.uv = Vec2::new(
            (u_min + raw_u * u_span).clamp(u_min, u_max),
            (v_min + raw_v * v_span).clamp(v_min, v_max),
        );
        out_verts.push(vertex);
    }

    for triangle in kept {
        out_indices.push(remap[triangle[0] as usize]);
        out_indices.push(remap[triangle[1] as usize]);
        out_indices.push(remap[triangle[2] as usize]);
    }

    binding(kept_indices)
}

/// Writes a Ferge binary mesh (`.bin`).
fn write_ferge_mesh(path: &Path, verts: &[GtaVertex], indices: &[u32]) -> Result<(), String> {
    if verts.is_empty() || indices.is_empty() {
        return Err("Cannot export empty ped assembly".to_string());
    }
    if !indices.len().is_multiple_of(3) {
        return Err("Cannot export ped assembly: index count is not a multiple of 3".to_string());
    }
    if indices.iter().any(|index| (*index as usize) >= verts.len()) {
        return Err("Cannot export ped assembly: index out of range".to_string());
    }
    let vertex_count = u32::try_from(verts.len())
        .map_err(|_| "Cannot export ped assembly: too many vertices".to_string())?;
    let index_count = u32::try_from(indices.len())
        .map_err(|_| "Cannot export ped assembly: too many indices".to_string())?;

    let mut bmin = Vec3::splat(f32::INFINITY);
    let mut bmax = Vec3::splat(f32::NEG_INFINITY);

    for v in verts {
        let position = v.position;
        if !is_finite_vec3(position) {
            return Err("Cannot export ped assembly: non-finite vertex position".to_string());
        }
        if !is_finite_vec3(v.normal) {
            return Err("Cannot export ped assembly: non-finite vertex normal".to_string());
        }
        if !is_finite_vec2(v.uv) {
            return Err("Cannot export ped assembly: non-finite vertex uv".to_string());
        }
        if !is_finite_vec4(v.color) {
            return Err("Cannot export ped assembly: non-finite vertex colour".to_string());
        }
        bmin.x = bmin.x.min(position.x);
        bmin.y = bmin.y.min(position.y);
        bmin.z = bmin.z.min(position.z);
        bmax.x = bmax.x.max(position.x);
        bmax.y = bmax.y.max(position.y);
        bmax.z = bmax.z.max(position.z);
    }
    if bmin.x > bmax.x || bmin.y > bmax.y || bmin.z > bmax.z {
        return Err("Cannot export ped assembly: degenerate bounds".to_string());
    }

    let mut bytes = Vec::new();
    // 1. Header (44 bytes)
    bytes.extend_from_slice(b"FERGEMSH");
    bytes.extend_from_slice(&1u32.to_le_bytes()); // Version
    bytes.extend_from_slice(&vertex_count.to_le_bytes());
    bytes.extend_from_slice(&index_count.to_le_bytes());
    bytes.extend_from_slice(&bmin.x.to_le_bytes());
    bytes.extend_from_slice(&bmin.y.to_le_bytes());
    bytes.extend_from_slice(&bmin.z.to_le_bytes());
    bytes.extend_from_slice(&bmax.x.to_le_bytes());
    bytes.extend_from_slice(&bmax.y.to_le_bytes());
    bytes.extend_from_slice(&bmax.z.to_le_bytes());

    // 2. Vertex Buffer (48 bytes per vertex)
    for v in verts {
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
    for idx in indices {
        bytes.extend_from_slice(&idx.to_le_bytes());
    }

    std::fs::create_dir_all(path.parent().unwrap_or(Path::new(".")))
        .map_err(|e| e.to_string())?;
    std::fs::write(path, bytes).map_err(|e| e.to_string())?;

    Ok(())
}

/// Builds a procedural fallback for a required slot.
///
/// `decl` is material-only (handled by the caller) and the optional slots
/// return `None`.
fn fallback_part(comp_type: PedComponentType) -> Option<PedPartMesh> {
    let mut vertices = Vec::new();
    let mut indices = Vec::new();

    match comp_type {
        PedComponentType::Head => {
            append_uv_sphere(
                &mut vertices,
                &mut indices,
                Vec3::new(0.0, 1.60, 0.0),
                Vec3::new(0.10, 0.12, 0.10),
                6,
                8,
            );
        }
        PedComponentType::Teeth => {
            append_cube(
                &mut vertices,
                &mut indices,
                Vec3::new(0.0, 1.565, 0.095),
                Vec3::new(0.045, 0.015, 0.012),
            );
        }
        PedComponentType::Upper => {
            append_cube(
                &mut vertices,
                &mut indices,
                Vec3::new(0.0, 1.25, 0.0),
                Vec3::new(0.18, 0.25, 0.10),
            );
        }
        PedComponentType::Lower => {
            append_cube(
                &mut vertices,
                &mut indices,
                Vec3::new(0.0, 0.98, 0.0),
                Vec3::new(0.17, 0.10, 0.11),
            );
            for side in [-1.0f32, 1.0] {
                append_cube(
                    &mut vertices,
                    &mut indices,
                    Vec3::new(side * 0.09, 0.55, 0.0),
                    Vec3::new(0.075, 0.35, 0.09),
                );
            }
        }
        PedComponentType::Hands => {
            for side in [-1.0f32, 1.0] {
                append_cube(
                    &mut vertices,
                    &mut indices,
                    Vec3::new(side * 0.26, 1.02, 0.0),
                    Vec3::new(0.05, 0.10, 0.06),
                );
            }
        }
        PedComponentType::Feet => {
            for side in [-1.0f32, 1.0] {
                append_cube(
                    &mut vertices,
                    &mut indices,
                    Vec3::new(side * 0.09, 0.05, 0.05),
                    Vec3::new(0.07, 0.05, 0.12),
                );
            }
        }
        PedComponentType::Decl | PedComponentType::Hair | PedComponentType::Accessories => {
            return None;
        }
    }

    Some(PedPartMesh {
        comp_type,
        name: format!("{}_fallback", comp_type.component_name()),
        vertices,
        indices,
        atlas_uv_rect: [0.0, 0.0, 1.0, 1.0],
        material: Some(PedMaterial::new(comp_type.fallback_texture())),
    })
}

/// Appends an axis-aligned box as six quads with per-face normals and UVs.
fn append_cube(
    vertices: &mut Vec<GtaVertex>,
    indices: &mut Vec<u32>,
    center: Vec3,
    half: Vec3,
) {
    let color = Vec4::new(0.8, 0.8, 0.8, 1.0);
    // (normal, u direction, v direction) with u x v == normal.
    let faces = [
        (Vec3::RIGHT, Vec3::UP, Vec3::FORWARD),
        (Vec3::LEFT, Vec3::UP, Vec3::BACKWARD),
        (Vec3::UP, Vec3::FORWARD, Vec3::RIGHT),
        (Vec3::DOWN, Vec3::BACKWARD, Vec3::RIGHT),
        (Vec3::FORWARD, Vec3::RIGHT, Vec3::UP),
        (Vec3::BACKWARD, Vec3::LEFT, Vec3::UP),
    ];

    for (normal, u_dir, v_dir) in faces {
        let half_normal = half_extent(half, normal);
        let half_u = half_extent(half, u_dir);
        let half_v = half_extent(half, v_dir);
        let face_center = center + normal * half_normal;
        let Ok(base) = u32::try_from(vertices.len()) else {
            return;
        };
        let Some(last) = base.checked_add(3) else {
            return;
        };
        let corners = [
            (face_center - u_dir * half_u - v_dir * half_v, Vec2::new(0.0, 0.0)),
            (face_center + u_dir * half_u - v_dir * half_v, Vec2::new(1.0, 0.0)),
            (face_center + u_dir * half_u + v_dir * half_v, Vec2::new(1.0, 1.0)),
            (face_center - u_dir * half_u + v_dir * half_v, Vec2::new(0.0, 1.0)),
        ];
        for (position, uv) in corners {
            vertices.push(GtaVertex::new(position, normal, uv, color));
        }
        indices.extend_from_slice(&[
            base,
            base + 1,
            last - 1,
            base,
            last - 1,
            last,
        ]);
    }
}

/// Extent of a box along an axis-aligned unit direction.
fn half_extent(half: Vec3, direction: Vec3) -> f32 {
    direction.x.abs() * half.x + direction.y.abs() * half.y + direction.z.abs() * half.z
}

/// Appends a UV sphere with outward-facing winding.
fn append_uv_sphere(
    vertices: &mut Vec<GtaVertex>,
    indices: &mut Vec<u32>,
    center: Vec3,
    radii: Vec3,
    rings: usize,
    segments: usize,
) {
    if rings < 2 || segments < 3 {
        return;
    }
    let stride = segments + 1;
    let Some(vertex_count) = rings
        .checked_add(1)
        .and_then(|count| count.checked_mul(stride))
    else {
        return;
    };
    let Ok(vertex_count) = u32::try_from(vertex_count) else {
        return;
    };
    let Ok(base) = u32::try_from(vertices.len()) else {
        return;
    };
    let Some(_vertex_end) = base.checked_add(vertex_count) else {
        return;
    };

    let color = Vec4::new(0.8, 0.8, 0.8, 1.0);
    for ring in 0..=rings {
        let v = ring as f32 / rings as f32;
        let theta = v * std::f32::consts::PI;
        let (sin_theta, cos_theta) = theta.sin_cos();
        for segment in 0..=segments {
            let u = segment as f32 / segments as f32;
            let phi = u * std::f32::consts::TAU;
            let (sin_phi, cos_phi) = phi.sin_cos();
            let normal = Vec3::new(sin_theta * cos_phi, cos_theta, sin_theta * sin_phi);
            let position = center
                + Vec3::new(
                    normal.x * radii.x,
                    normal.y * radii.y,
                    normal.z * radii.z,
                );
            vertices.push(GtaVertex::new(position, normal, Vec2::new(u, v), color));
        }
    }
    let Ok(stride_u32) = u32::try_from(stride) else {
        return;
    };
    for ring in 0..rings {
        for segment in 0..segments {
            let Some(local) = ring
                .checked_mul(stride)
                .and_then(|value| value.checked_add(segment))
                .and_then(|value| u32::try_from(value).ok())
            else {
                return;
            };
            let Some(a) = base.checked_add(local) else {
                return;
            };
            let Some(b) = a.checked_add(stride_u32) else {
                return;
            };
            let (Some(a_next), Some(b_next)) = (a.checked_add(1), b.checked_add(1)) else {
                return;
            };
            indices.extend_from_slice(&[a, b, a_next, a_next, b, b_next]);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vertex(u: f32, v: f32) -> GtaVertex {
        GtaVertex::new(
            Vec3::new(u, v, 0.0),
            Vec3::UP,
            Vec2::new(u, v),
            Vec4::new(1.0, 1.0, 1.0, 1.0),
        )
    }

    /// A four-vertex quad which uses the full `[0, 1]` UV range.
    fn quad_part(comp_type: PedComponentType, rect: [f32; 4]) -> PedPartMesh {
        PedPartMesh::new(
            comp_type,
            format!("{}-drawable", comp_type.component_name()),
            vec![
                vertex(0.0, 0.0),
                vertex(1.0, 0.0),
                vertex(1.0, 1.0),
                vertex(0.0, 1.0),
            ],
            vec![0, 1, 2, 0, 2, 3],
            rect,
        )
    }

    fn complete_assembler() -> PedAssembler {
        let mut assembler = PedAssembler::new("test_ped");
        for comp_type in PedComponentType::REQUIRED {
            assembler.add_part(quad_part(comp_type, [0.0, 0.0, 0.5, 0.5]));
        }
        assembler
    }

    #[test]
    fn component_names_round_trip() {
        for comp_type in PedComponentType::ALL {
            assert_eq!(
                PedComponentType::from_component_name(comp_type.component_name()),
                Some(comp_type)
            );
        }
    }

    #[test]
    fn component_name_aliases_are_accepted() {
        let cases = [
            ("UPPR", PedComponentType::Upper),
            ("torso", PedComponentType::Upper),
            ("teeth", PedComponentType::Teeth),
            ("hand", PedComponentType::Hands),
            ("hands", PedComponentType::Hands),
            ("shoes", PedComponentType::Feet),
            ("face_decl", PedComponentType::Decl),
            ("props", PedComponentType::Accessories),
            (" head ", PedComponentType::Head),
        ];
        for (name, expected) in cases {
            assert_eq!(PedComponentType::from_component_name(name), Some(expected), "{name}");
        }
        assert_eq!(PedComponentType::from_component_name("elbow"), None);
        assert_eq!(PedComponentType::from_component_name(""), None);
    }

    #[test]
    fn required_components_are_the_complete_ped_set() {
        assert_eq!(PedComponentType::REQUIRED.len(), 7);
        for comp_type in PedComponentType::REQUIRED {
            assert!(comp_type.is_required());
        }
        assert!(!PedComponentType::Hair.is_required());
        assert!(!PedComponentType::Accessories.is_required());
    }

    #[test]
    fn assemble_complete_uses_provided_parts() {
        let assembled = complete_assembler().assemble_complete();
        assert!(assembled.is_complete());
        assert!(assembled.missing.is_empty());
        assert_eq!(assembled.vertices.len(), 7 * 4);
        assert_eq!(assembled.indices.len(), 7 * 6);
        assert_eq!(assembled.triangle_count(), 14);
        assert_eq!(assembled.materials.len(), 7);
        for binding in &assembled.materials {
            assert_eq!(binding.source, PedPartSource::Provided);
            assert_eq!(binding.index_count, 6);
        }
    }

    #[test]
    fn assemble_complete_prefers_explicit_material_textures() {
        let mut assembler = complete_assembler();
        assembler.add_part(
            quad_part(PedComponentType::Upper, [0.0, 0.0, 0.5, 0.5])
                .with_texture("custom_uppr_texture"),
        );
        let assembled = assembler.assemble_complete();
        let binding = assembled.material_for(PedComponentType::Upper).unwrap();
        assert_eq!(binding.texture, "custom_uppr_texture");
    }

    #[test]
    fn ped_material_round_trips_every_map_slot() {
        let material = PedMaterial::new("head_diff")
            .with_normal("head_n")
            .with_specular("head_s")
            .with_detail("head_detail")
            .with_wrinkle("head_wrinkle_000");
        assert_eq!(material.texture, "head_diff");
        assert_eq!(material.normal.as_deref(), Some("head_n"));
        assert_eq!(material.specular.as_deref(), Some("head_s"));
        assert_eq!(material.detail.as_deref(), Some("head_detail"));
        assert_eq!(material.wrinkle.as_deref(), Some("head_wrinkle_000"));
        // Cloning preserves every slot.
        assert_eq!(material.clone(), material);

        // The binding exposes the same slots after assembly.
        let mut assembler = complete_assembler();
        assembler.add_part(
            quad_part(PedComponentType::Head, [0.0, 0.0, 1.0, 1.0]).with_material(material),
        );
        let assembled = assembler.assemble_complete();
        let binding = assembled.material_for(PedComponentType::Head).unwrap();
        assert_eq!(binding.texture, "head_diff");
        assert_eq!(binding.normal.as_deref(), Some("head_n"));
        assert_eq!(binding.specular.as_deref(), Some("head_s"));
        assert_eq!(binding.detail.as_deref(), Some("head_detail"));
        assert_eq!(binding.wrinkle.as_deref(), Some("head_wrinkle_000"));
    }

    #[test]
    fn ped_texture_names_classify_into_material_slots() {
        let cases = [
            ("head_wrinkle_000_a", Some(PedTextureMap::Wrinkle)),
            ("HEAD_WRINKLE_000", Some(PedTextureMap::Wrinkle)),
            ("head_n", Some(PedTextureMap::Normal)),
            ("uppr_normal_000", Some(PedTextureMap::Normal)),
            ("teef_bump", Some(PedTextureMap::Normal)),
            ("head_s", Some(PedTextureMap::Specular)),
            ("uppr_spec_000_a", Some(PedTextureMap::Specular)),
            ("head_detail", Some(PedTextureMap::Detail)),
            ("DetailSampler", Some(PedTextureMap::Detail)),
            ("head_diff_000_a", Some(PedTextureMap::Diffuse)),
            ("lowr_d", Some(PedTextureMap::Diffuse)),
            ("unknown_map", None),
            ("  ", None),
        ];
        for (name, expected) in cases {
            assert_eq!(PedTextureMap::from_texture_name(name), expected, "{name}");
        }
    }

    #[test]
    fn ped_material_maps_round_trip_through_the_slot_enum() {
        let mut material = PedMaterial::new("head_diff");
        for slot in PedTextureMap::ALL {
            assert_eq!(
                material.map(slot).is_some(),
                slot == PedTextureMap::Diffuse,
                "{slot:?} before"
            );
        }
        for (index, slot) in PedTextureMap::ALL.into_iter().enumerate() {
            let name = format!("map_{index}");
            material.set_map(slot, Some(name.clone()));
            assert_eq!(material.map(slot), Some(name.as_str()), "{slot:?}");
        }
        material.set_map(PedTextureMap::Wrinkle, None);
        assert_eq!(material.map(PedTextureMap::Wrinkle), None);
        // Diffuse is the required slot: clearing it empties the name.
        material.set_map(PedTextureMap::Diffuse, None);
        assert_eq!(material.texture, "");
        assert_eq!(material.map(PedTextureMap::Diffuse), None);
    }

    #[test]
    fn ped_material_defaults_to_diffuse_only() {
        let material = PedMaterial::new("only_diffuse");
        assert_eq!(material, PedMaterial {
            texture: "only_diffuse".to_string(),
            ..PedMaterial::default()
        });
        assert_eq!(material.normal, None);
        assert_eq!(material.specular, None);
        assert_eq!(material.detail, None);
        assert_eq!(material.wrinkle, None);

        // Fallback bindings carry no auxiliary maps.
        let assembled = complete_assembler().assemble_complete();
        let binding = assembled.material_for(PedComponentType::Head).unwrap();
        assert_eq!(binding.texture, PedComponentType::Head.default_texture());
        assert_eq!(binding.normal, None);
        assert_eq!(binding.specular, None);
        assert_eq!(binding.detail, None);
        assert_eq!(binding.wrinkle, None);
    }

    #[test]
    fn assemble_complete_fills_missing_slots_with_fallbacks() {
        let mut assembler = PedAssembler::new("partial_ped");
        assembler.add_part(quad_part(PedComponentType::Head, [0.0, 0.0, 1.0, 1.0]));

        let assembled = assembler.assemble_complete();
        assert!(!assembled.is_complete());
        assert_eq!(
            assembled.missing,
            vec![
                PedComponentType::Decl,
                PedComponentType::Teeth,
                PedComponentType::Upper,
                PedComponentType::Lower,
                PedComponentType::Hands,
                PedComponentType::Feet,
            ]
        );
        assert_eq!(assembled.materials.len(), 7);
        assert!(!assembled.vertices.is_empty());
        assert!(!assembled.indices.is_empty());

        for &comp_type in &assembled.missing {
            let binding = assembled.material_for(comp_type).unwrap();
            assert_eq!(binding.source, PedPartSource::Fallback);
        }

        // The decl is material-only; every other fallback has geometry.
        assert_eq!(
            assembled
                .material_for(PedComponentType::Decl)
                .unwrap()
                .index_count,
            0
        );
        for comp_type in PedComponentType::REQUIRED {
            if comp_type == PedComponentType::Decl {
                continue;
            }
            assert!(
                assembled.material_for(comp_type).unwrap().index_count > 0,
                "{comp_type:?} fallback has no geometry"
            );
        }
    }

    #[test]
    fn assemble_complete_binds_decl_to_the_head_texture() {
        let mut assembler = PedAssembler::new("decl_ped");
        assembler.add_part(
            quad_part(PedComponentType::Head, [0.0, 0.0, 1.0, 1.0])
                .with_texture("custom_head_face"),
        );
        let assembled = assembler.assemble_complete();
        assert_eq!(
            assembled.material_for(PedComponentType::Decl).unwrap().texture,
            "custom_head_face"
        );
    }

    #[test]
    fn assemble_complete_binds_decl_to_the_head_fallback_texture() {
        let assembled = PedAssembler::new("empty_ped").assemble_complete();
        assert_eq!(
            assembled.material_for(PedComponentType::Head).unwrap().texture,
            PedComponentType::Head.fallback_texture()
        );
        assert_eq!(
            assembled.material_for(PedComponentType::Decl).unwrap().texture,
            PedComponentType::Head.fallback_texture()
        );
    }

    #[test]
    fn assemble_complete_skips_absent_optional_slots() {
        let assembled = complete_assembler().assemble_complete();
        assert!(assembled.material_for(PedComponentType::Hair).is_none());
        assert!(assembled
            .material_for(PedComponentType::Accessories)
            .is_none());
    }

    #[test]
    fn assemble_complete_treats_empty_parts_as_missing() {
        let mut assembler = PedAssembler::new("empty_part_ped");
        assembler.add_part(PedPartMesh::new(
            PedComponentType::Head,
            "empty_head",
            Vec::new(),
            Vec::new(),
            [0.0, 0.0, 1.0, 1.0],
        ));
        let assembled = assembler.assemble_complete();
        assert!(assembled.missing.contains(&PedComponentType::Head));
        assert_eq!(
            assembled.material_for(PedComponentType::Head).unwrap().source,
            PedPartSource::Fallback
        );
    }

    #[test]
    fn assemble_complete_skips_empty_overrides() {
        let mut assembler = PedAssembler::new("override_ped");
        assembler.add_part(quad_part(PedComponentType::Head, [0.0, 0.0, 1.0, 1.0]));
        assembler.add_part(PedPartMesh::new(
            PedComponentType::Head,
            "empty_head",
            Vec::new(),
            Vec::new(),
            [0.0, 0.0, 1.0, 1.0],
        ));

        let assembled = assembler.assemble_complete();
        assert!(!assembled.missing.contains(&PedComponentType::Head));
        let binding = assembled.material_for(PedComponentType::Head).unwrap();
        assert_eq!(binding.source, PedPartSource::Provided);
        assert_eq!(binding.drawable, "head-drawable");

        // `part` still exposes the raw last override.
        assert_eq!(assembler.part(PedComponentType::Head).unwrap().name, "empty_head");
        assert!(assembler.effective_part(PedComponentType::Head).is_some());
    }

    #[test]
    fn assemble_complete_last_part_wins() {
        let mut assembler = complete_assembler();
        assembler.add_part(
            quad_part(PedComponentType::Upper, [0.0, 0.0, 0.5, 0.5]).with_texture("first"),
        );
        assembler.add_part(
            quad_part(PedComponentType::Upper, [0.0, 0.0, 0.5, 0.5]).with_texture("second"),
        );
        let assembled = assembler.assemble_complete();
        assert_eq!(
            assembled.material_for(PedComponentType::Upper).unwrap().texture,
            "second"
        );
        // Only one Upper part contributes geometry.
        assert_eq!(assembled.vertices.len(), 7 * 4);
    }

    #[test]
    fn assemble_complete_drops_out_of_range_triangles() {
        let mut assembler = complete_assembler();
        assembler.add_part(PedPartMesh::new(
            PedComponentType::Head,
            "bad_indices",
            vec![vertex(0.0, 0.0), vertex(1.0, 0.0), vertex(1.0, 1.0)],
            vec![0, 1, 2, 0, 1, 9],
            [0.0, 0.0, 1.0, 1.0],
        ));
        let assembled = assembler.assemble_complete();
        let binding = assembled.material_for(PedComponentType::Head).unwrap();
        assert_eq!(binding.index_count, 3);
        assert_eq!(binding.dropped_triangles, 1);
        // Head is assembled first; only its valid triangle is written.
        assert_eq!(&assembled.indices[..3], &[0, 1, 2]);
        assert_eq!(assembled.indices.len(), 3 + 6 * 6);
    }

    #[test]
    fn assemble_remaps_uvs_into_each_atlas_rect() {
        let rect = [0.25, 0.5, 0.75, 1.0];
        let mut assembler = PedAssembler::new("uv_ped");
        assembler.add_part(quad_part(PedComponentType::Head, rect));
        let (vertices, _) = assembler.assemble();
        for vertex in &vertices {
            assert!((rect[0]..=rect[2]).contains(&vertex.uv.x));
            assert!((rect[1]..=rect[3]).contains(&vertex.uv.y));
        }
        // (0,0) maps to the rect minimum and (1,1) to its maximum.
        assert_eq!(vertices[0].uv, Vec2::new(rect[0], rect[1]));
        assert_eq!(vertices[2].uv, Vec2::new(rect[2], rect[3]));
    }

    #[test]
    fn assemble_sanitizes_non_finite_uvs() {
        let mut assembler = PedAssembler::new("nan_ped");
        let nan_uv = Vec2::new(f32::NAN, f32::INFINITY);
        let vertices = vec![
            GtaVertex::new(Vec3::new(0.0, 0.0, 0.0), Vec3::UP, nan_uv, Vec4::ONE),
            GtaVertex::new(Vec3::new(1.0, 0.0, 0.0), Vec3::UP, nan_uv, Vec4::ONE),
            GtaVertex::new(Vec3::new(0.0, 1.0, 0.0), Vec3::UP, nan_uv, Vec4::ONE),
        ];
        assembler.add_part(PedPartMesh::new(
            PedComponentType::Head,
            "nan_uv",
            vertices,
            vec![0, 1, 2],
            [0.0, 0.0, 1.0, 1.0],
        ));
        let (vertices, indices) = assembler.assemble();
        assert_eq!(vertices.len(), 3);
        assert_eq!(indices.len(), 3);
        assert!(vertices.iter().all(|v| v.uv == Vec2::ZERO));
    }

    #[test]
    fn assemble_offsets_indices_per_part() {
        let mut assembler = PedAssembler::new("offset_ped");
        assembler.add_part(quad_part(PedComponentType::Head, [0.0, 0.0, 1.0, 1.0]));
        assembler.add_part(quad_part(PedComponentType::Upper, [0.0, 0.0, 1.0, 1.0]));
        let (vertices, indices) = assembler.assemble();
        assert_eq!(vertices.len(), 8);
        assert_eq!(indices.len(), 12);
        assert_eq!(&indices[6..], &[4, 5, 6, 4, 6, 7]);
    }

    #[test]
    fn validate_anatomy_reports_missing_components() {
        let empty = PedAssembler::new("nobody");
        let error = empty.validate_anatomy().unwrap_err();
        assert!(error.contains("nobody"));
        assert!(error.contains("head"));

        let mut partial = PedAssembler::new("partial");
        partial.add_part(quad_part(PedComponentType::Head, [0.0, 0.0, 1.0, 1.0]));
        assert!(partial.validate_anatomy().is_err());

        assert!(complete_assembler().validate_anatomy().is_ok());
    }

    #[test]
    fn validate_anatomy_treats_empty_parts_as_missing() {
        let mut assembler = PedAssembler::new("empty_parts");
        assembler.add_part(PedPartMesh::new(
            PedComponentType::Head,
            "empty_head",
            Vec::new(),
            Vec::new(),
            [0.0, 0.0, 1.0, 1.0],
        ));
        let error = assembler.validate_anatomy().unwrap_err();
        assert!(error.contains("head"));
    }

    #[test]
    fn fallback_geometry_is_well_formed() {
        for comp_type in PedComponentType::REQUIRED {
            if comp_type == PedComponentType::Decl {
                assert!(fallback_part(comp_type).is_none());
                continue;
            }
            let part = fallback_part(comp_type).expect("required fallback");
            assert!(!part.is_empty());
            assert!(part.indices.len().is_multiple_of(3));
            for index in &part.indices {
                assert!((*index as usize) < part.vertices.len());
            }
            for vertex in &part.vertices {
                assert!(vertex.position.x.is_finite());
                assert!(vertex.position.y.is_finite());
                assert!(vertex.position.z.is_finite());
                assert!(vertex.normal.length() > 0.9 && vertex.normal.length() < 1.1);
            }
        }
        assert!(fallback_part(PedComponentType::Hair).is_none());
        assert!(fallback_part(PedComponentType::Accessories).is_none());
    }

    #[test]
    fn assembled_bounds_cover_the_fallback_skeleton() {
        let assembled = PedAssembler::new("bounds_ped").assemble_complete();
        let (min, max) = assembled.bounds().unwrap();
        assert!(min.y >= -0.01, "min y {}", min.y);
        assert!(max.y > 1.6, "max y {}", max.y);
        assert!(max.x > 0.2, "max x {}", max.x);
        assert!(min.x < -0.2, "min x {}", min.x);
    }

    #[test]
    fn for_component_maps_names_and_textures() {
        let part = PedPartMesh::for_component(
            "uppr",
            "mp_m_uppr",
            vec![vertex(0.0, 0.0)],
            vec![0],
            [0.0, 0.0, 1.0, 1.0],
            Some("uppr_tex".to_string()),
        )
        .unwrap();
        assert_eq!(part.comp_type, PedComponentType::Upper);
        assert_eq!(part.texture(), "uppr_tex");

        assert!(PedPartMesh::for_component(
            "elbow",
            "nope",
            Vec::new(),
            Vec::new(),
            [0.0, 0.0, 1.0, 1.0],
            None,
        )
        .is_none());
    }

    #[test]
    fn from_components_collects_parts() {
        let assembler = PedAssembler::from_components(
            "collected",
            vec![
                quad_part(PedComponentType::Head, [0.0, 0.0, 1.0, 1.0]),
                quad_part(PedComponentType::Upper, [0.0, 0.0, 1.0, 1.0]),
            ],
        );
        assert_eq!(assembler.parts().len(), 2);
        assert_eq!(
            assembler.part(PedComponentType::Upper).unwrap().comp_type,
            PedComponentType::Upper
        );
        assert!(assembler.part(PedComponentType::Lower).is_none());
    }

    #[test]
    fn export_writes_a_ferge_mesh_header() {
        let path = std::env::temp_dir().join("ow_asset_ped_export_test.bin");
        let assembled = complete_assembler().assemble_complete();
        assembled.export_ferge_bin(&path).unwrap();

        let bytes = std::fs::read(&path).unwrap();
        assert_eq!(&bytes[..8], b"FERGEMSH");
        assert_eq!(u32::from_le_bytes(bytes[8..12].try_into().unwrap()), 1);
        assert_eq!(
            u32::from_le_bytes(bytes[12..16].try_into().unwrap()) as usize,
            assembled.vertices.len()
        );
        assert_eq!(
            u32::from_le_bytes(bytes[16..20].try_into().unwrap()) as usize,
            assembled.indices.len()
        );
        assert_eq!(bytes.len(), 44 + assembled.vertices.len() * 48 + assembled.indices.len() * 4);

        std::fs::remove_file(&path).ok();
    }

    #[test]
    fn export_rejects_an_empty_assembly() {
        let path = std::env::temp_dir().join("ow_asset_ped_export_empty.bin");
        let empty = AssembledPed {
            name: "empty".to_string(),
            vertices: Vec::new(),
            indices: Vec::new(),
            materials: Vec::new(),
            missing: Vec::new(),
        };
        let error = empty.export_ferge_bin(&path).unwrap_err();
        assert!(error.contains("empty"));
        assert!(!path.exists());

        // An assembler without parts now exports its fallback skeleton.
        PedAssembler::new("empty").export_ferge_bin(&path).unwrap();
        assert!(path.exists());
        std::fs::remove_file(&path).ok();
    }

    #[test]
    fn assemble_complete_treats_unrenderable_parts_as_missing() {
        for bad_indices in [vec![0], vec![0, 1], vec![9, 9, 9]] {
            let mut assembler = PedAssembler::new("partial_ped");
            for comp_type in PedComponentType::REQUIRED {
                if comp_type != PedComponentType::Head {
                    assembler.add_part(quad_part(comp_type, [0.0, 0.0, 0.5, 0.5]));
                }
            }
            assembler.add_part(PedPartMesh::new(
                PedComponentType::Head,
                "bad_head",
                vec![vertex(0.0, 0.0), vertex(1.0, 0.0), vertex(1.0, 1.0)],
                bad_indices.clone(),
                [0.0, 0.0, 1.0, 1.0],
            ));

            let assembled = assembler.assemble_complete();
            assert!(
                assembled.missing.contains(&PedComponentType::Head),
                "{bad_indices:?}"
            );
            let binding = assembled.material_for(PedComponentType::Head).unwrap();
            assert_eq!(binding.source, PedPartSource::Fallback, "{bad_indices:?}");
            assert!(binding.index_count > 0, "{bad_indices:?}");
        }
    }

    #[test]
    fn assemble_skips_parts_without_renderable_triangles() {
        let mut assembler = PedAssembler::new("orphan_ped");
        assembler.add_part(PedPartMesh::new(
            PedComponentType::Head,
            "only_vertices",
            vec![vertex(0.0, 0.0)],
            Vec::new(),
            [0.0, 0.0, 1.0, 1.0],
        ));
        assembler.add_part(PedPartMesh::new(
            PedComponentType::Upper,
            "incomplete_triangle",
            vec![vertex(0.0, 0.0), vertex(1.0, 0.0)],
            vec![0, 1],
            [0.0, 0.0, 1.0, 1.0],
        ));
        let (vertices, indices) = assembler.assemble();
        assert!(vertices.is_empty());
        assert!(indices.is_empty());
    }

    #[test]
    fn assemble_orders_and_clamps_inverted_atlas_rects() {
        let mut assembler = complete_assembler();
        assembler.add_part(quad_part(PedComponentType::Head, [0.75, 0.5, 0.25, 1.0]));

        let assembled = assembler.assemble_complete();
        let binding = assembled.material_for(PedComponentType::Head).unwrap();
        assert_eq!(binding.uv_rect, [0.25, 0.5, 0.75, 1.0]);
        for vertex in &assembled.vertices {
            assert!((0.0..=1.0).contains(&vertex.uv.x));
            assert!((0.0..=1.0).contains(&vertex.uv.y));
        }
        // The head is the first slot: its UVs stay inside the normalized rect.
        for vertex in &assembled.vertices[..4] {
            assert!((0.25..=0.75).contains(&vertex.uv.x));
            assert!((0.5..=1.0).contains(&vertex.uv.y));
        }
    }

    #[test]
    fn assemble_replaces_non_finite_atlas_rects() {
        let bad_rects = [
            ([f32::NAN, 0.0, 0.5, 0.5], [0.0, 0.0, 1.0, 0.5]),
            ([0.0, 0.0, f32::INFINITY, 0.5], [0.0, 0.0, 1.0, 0.5]),
            ([0.0, 0.0, 0.5, f32::NAN], [0.0, 0.0, 0.5, 1.0]),
        ];
        for (rect, expected) in bad_rects {
            let mut assembler = complete_assembler();
            assembler.add_part(quad_part(PedComponentType::Head, rect));
            let assembled = assembler.assemble_complete();
            assert_eq!(
                assembled.material_for(PedComponentType::Head).unwrap().uv_rect,
                expected,
                "{rect:?}"
            );
            assert!(assembled
                .vertices
                .iter()
                .all(|vertex| vertex.uv.x.is_finite() && vertex.uv.y.is_finite()));
        }
    }

    #[test]
    fn assemble_clamps_atlas_rects_to_the_unit_square() {
        let mut assembler = complete_assembler();
        assembler.add_part(quad_part(PedComponentType::Head, [-0.5, 0.25, 2.0, 0.75]));
        let assembled = assembler.assemble_complete();
        assert_eq!(
            assembled.material_for(PedComponentType::Head).unwrap().uv_rect,
            [0.0, 0.25, 1.0, 0.75]
        );
    }

    #[test]
    fn assemble_handles_degenerate_atlas_rects() {
        let mut assembler = complete_assembler();
        assembler.add_part(quad_part(PedComponentType::Head, [0.5, 0.5, 0.5, 0.5]));
        let assembled = assembler.assemble_complete();
        assert_eq!(
            assembled.material_for(PedComponentType::Head).unwrap().uv_rect,
            [0.0, 0.0, 1.0, 1.0]
        );
        // A degenerate rect is expanded rather than collapsed to a point.
        assert_eq!(assembled.vertices[0].uv, Vec2::new(0.0, 0.0));
        assert_eq!(assembled.vertices[2].uv, Vec2::new(1.0, 1.0));
    }

    #[test]
    fn assemble_expands_fully_outside_atlas_rects() {
        for rect in [[2.0, 2.0, 3.0, 3.0], [-2.0, -2.0, -1.0, -1.0]] {
            let mut assembler = complete_assembler();
            assembler.add_part(quad_part(PedComponentType::Head, rect));
            let assembled = assembler.assemble_complete();
            assert_eq!(
                assembled.material_for(PedComponentType::Head).unwrap().uv_rect,
                [0.0, 0.0, 1.0, 1.0],
                "{rect:?}"
            );
        }
    }

    #[test]
    fn assemble_preserves_the_finite_axis_of_a_partially_nan_rect() {
        let mut assembler = complete_assembler();
        assembler.add_part(quad_part(PedComponentType::Head, [f32::NAN, 0.25, 0.5, 0.75]));
        let assembled = assembler.assemble_complete();
        assert_eq!(
            assembled.material_for(PedComponentType::Head).unwrap().uv_rect,
            [0.0, 0.25, 1.0, 0.75]
        );
    }

    #[test]
    fn assemble_complete_rejects_degenerate_and_nan_heads() {
        let nan_vertex = GtaVertex::new(
            Vec3::new(f32::NAN, 0.0, 0.0),
            Vec3::UP,
            Vec2::ZERO,
            Vec4::ONE,
        );
        let cases: Vec<(Vec<GtaVertex>, Vec<u32>)> = vec![
            (
                vec![vertex(0.0, 0.0), vertex(0.0, 0.0), vertex(0.0, 0.0)],
                vec![0, 1, 2],
            ),
            // Collinear.
            (
                vec![vertex(0.0, 0.0), vertex(1.0, 0.0), vertex(2.0, 0.0)],
                vec![0, 1, 2],
            ),
            // Repeated index.
            (
                vec![vertex(0.0, 0.0), vertex(1.0, 0.0), vertex(0.0, 1.0)],
                vec![0, 0, 1],
            ),
            // NaN position.
            (
                vec![nan_vertex, vertex(1.0, 0.0), vertex(0.0, 1.0)],
                vec![0, 1, 2],
            ),
        ];

        for (vertices, indices) in cases {
            let mut assembler = PedAssembler::new("bad_head");
            for comp_type in PedComponentType::REQUIRED {
                if comp_type != PedComponentType::Head {
                    assembler.add_part(quad_part(comp_type, [0.0, 0.0, 0.5, 0.5]));
                }
            }
            assembler.add_part(PedPartMesh::new(
                PedComponentType::Head,
                "bad_head",
                vertices,
                indices.clone(),
                [0.0, 0.0, 1.0, 1.0],
            ));

            let assembled = assembler.assemble_complete();
            assert!(
                assembled.missing.contains(&PedComponentType::Head),
                "{indices:?}"
            );
            assert_eq!(
                assembled.material_for(PedComponentType::Head).unwrap().source,
                PedPartSource::Fallback,
                "{indices:?}"
            );
        }
    }

    #[test]
    fn assemble_compacts_orphan_vertices() {
        let orphan_nan = GtaVertex::new(
            Vec3::new(f32::NAN, f32::NAN, f32::NAN),
            Vec3::UP,
            Vec2::ZERO,
            Vec4::ONE,
        );
        let orphan_far = GtaVertex::new(
            Vec3::new(999.0, 999.0, 999.0),
            Vec3::UP,
            Vec2::ZERO,
            Vec4::ONE,
        );
        let mut assembler = PedAssembler::new("orphan_ped");
        assembler.add_part(PedPartMesh::new(
            PedComponentType::Head,
            "quad_with_orphans",
            vec![
                vertex(0.0, 0.0),
                vertex(1.0, 0.0),
                vertex(1.0, 1.0),
                vertex(0.0, 1.0),
                orphan_nan,
                orphan_far,
            ],
            vec![0, 1, 2, 0, 2, 3],
            [0.0, 0.0, 1.0, 1.0],
        ));

        let (vertices, indices) = assembler.assemble();
        assert_eq!(vertices.len(), 4);
        assert_eq!(indices, vec![0, 1, 2, 0, 2, 3]);
        assert!(vertices.iter().all(|vertex| vertex.position.x < 999.0));

        let assembled = AssembledPed {
            name: "orphan".to_string(),
            vertices,
            indices,
            materials: Vec::new(),
            missing: Vec::new(),
        };
        let (_, max) = assembled.bounds().unwrap();
        assert!(max.x <= 1.0);

        let path = std::env::temp_dir().join("ow_asset_ped_orphan_export.bin");
        assembled.export_ferge_bin(&path).unwrap();
        std::fs::remove_file(&path).ok();
    }

    #[test]
    fn assemble_sanitizes_normals_and_colours() {
        let mut assembler = PedAssembler::new("attr_ped");
        let bad_normal = GtaVertex::new(
            Vec3::ZERO,
            Vec3::new(f32::NAN, f32::INFINITY, 0.0),
            Vec2::ZERO,
            Vec4::new(f32::NAN, 0.0, 0.0, 1.0),
        );
        let zero_normal = GtaVertex::new(Vec3::new(1.0, 0.0, 0.0), Vec3::ZERO, Vec2::ZERO, Vec4::ONE);
        assembler.add_part(PedPartMesh::new(
            PedComponentType::Head,
            "attrs",
            vec![bad_normal, zero_normal, vertex(0.0, 1.0)],
            vec![0, 1, 2],
            [0.0, 0.0, 1.0, 1.0],
        ));

        let (vertices, _) = assembler.assemble();
        assert_eq!(vertices[0].normal, Vec3::UP);
        assert_eq!(vertices[0].color, Vec4::ONE);
        assert_eq!(vertices[1].normal, Vec3::UP);
    }

    #[test]
    fn export_rejects_non_finite_attributes() {
        let path = std::env::temp_dir().join("ow_asset_ped_export_attributes.bin");
        let base = [vertex(0.0, 0.0), vertex(1.0, 0.0), vertex(0.0, 1.0)];
        for corrupt in 0..3 {
            let mut vertices = base.to_vec();
            match corrupt {
                0 => vertices[0].normal = Vec3::new(f32::NAN, 0.0, 0.0),
                1 => vertices[0].uv = Vec2::new(f32::NAN, 0.0),
                _ => vertices[0].color = Vec4::new(f32::NAN, 0.0, 0.0, 1.0),
            }
            let assembled = AssembledPed {
                name: "attributes".to_string(),
                vertices,
                indices: vec![0, 1, 2],
                materials: Vec::new(),
                missing: Vec::new(),
            };
            let error = assembled.export_ferge_bin(&path).unwrap_err();
            assert!(error.contains("non-finite"), "{corrupt}: {error}");
            assert!(!path.exists());
        }
    }

    #[test]
    fn material_only_decl_satisfies_the_slot() {
        let mut assembler = complete_assembler();
        assembler.add_part(
            PedPartMesh::new(
                PedComponentType::Decl,
                "custom_decl",
                Vec::new(),
                Vec::new(),
                [0.0, 0.0, 1.0, 1.0],
            )
            .with_texture("custom_decl_tex"),
        );

        assert!(assembler.validate_anatomy().is_ok());
        let assembled = assembler.assemble_complete();
        assert!(assembled.is_complete());
        assert!(!assembled.missing.contains(&PedComponentType::Decl));

        let binding = assembled.material_for(PedComponentType::Decl).unwrap();
        assert_eq!(binding.source, PedPartSource::Provided);
        assert_eq!(binding.drawable, "custom_decl");
        assert_eq!(binding.texture, "custom_decl_tex");
        assert_eq!(binding.index_count, 0);
        assert_eq!(binding.dropped_triangles, 0);
    }

    #[test]
    fn bounds_skip_non_finite_positions() {
        let nan_vertex = GtaVertex::new(
            Vec3::new(f32::NAN, f32::NAN, f32::NAN),
            Vec3::UP,
            Vec2::ZERO,
            Vec4::ONE,
        );
        let finite = GtaVertex::new(
            Vec3::new(1.0, 2.0, 3.0),
            Vec3::UP,
            Vec2::ZERO,
            Vec4::ONE,
        );
        let mixed = AssembledPed {
            name: "mixed".to_string(),
            vertices: vec![nan_vertex, finite],
            indices: Vec::new(),
            materials: Vec::new(),
            missing: Vec::new(),
        };
        assert_eq!(mixed.bounds(), Some((finite.position, finite.position)));

        let all_nan = AssembledPed {
            name: "nan".to_string(),
            vertices: vec![nan_vertex],
            indices: Vec::new(),
            materials: Vec::new(),
            missing: Vec::new(),
        };
        assert_eq!(all_nan.bounds(), None);
    }

    #[test]
    fn export_rejects_non_finite_positions() {
        let path = std::env::temp_dir().join("ow_asset_ped_export_nan.bin");
        let nan_vertex = GtaVertex::new(
            Vec3::new(f32::NAN, 0.0, 0.0),
            Vec3::UP,
            Vec2::ZERO,
            Vec4::ONE,
        );
        let assembled = AssembledPed {
            name: "nan".to_string(),
            vertices: vec![nan_vertex, nan_vertex, nan_vertex],
            indices: vec![0, 1, 2],
            materials: Vec::new(),
            missing: Vec::new(),
        };
        let error = assembled.export_ferge_bin(&path).unwrap_err();
        assert!(error.contains("non-finite"));
        assert!(!path.exists());
    }

    #[test]
    fn export_rejects_malformed_index_buffers() {
        let path = std::env::temp_dir().join("ow_asset_ped_export_bad_indices.bin");
        for bad_indices in [vec![0, 1], vec![0, 1, 9]] {
            let assembled = AssembledPed {
                name: "bad".to_string(),
                vertices: vec![vertex(0.0, 0.0), vertex(1.0, 0.0), vertex(1.0, 1.0)],
                indices: bad_indices.clone(),
                materials: Vec::new(),
                missing: Vec::new(),
            };
            let error = assembled.export_ferge_bin(&path).unwrap_err();
            assert!(error.contains("index"), "{bad_indices:?}: {error}");
            assert!(!path.exists());
        }
    }

    #[test]
    fn decl_fallback_shares_the_next_slot_offset_and_uses_consistent_naming() {
        let assembled = PedAssembler::new("decl_ped").assemble_complete();
        let decl = assembled.material_for(PedComponentType::Decl).unwrap();
        let teeth = assembled.material_for(PedComponentType::Teeth).unwrap();
        assert_eq!(decl.drawable, "decl_fallback");
        assert_eq!(decl.index_count, 0);
        assert_eq!(decl.first_index, teeth.first_index);

        // Zero-count bindings partition the index buffer even though their
        // first_index values are not strictly increasing.
        for pair in assembled.materials.windows(2) {
            assert!(pair[0].first_index + pair[0].index_count <= pair[1].first_index);
        }
    }

    #[test]
    fn assembler_export_matches_complete_export() {
        let dir = std::env::temp_dir();
        let assembler_path = dir.join("ow_asset_ped_export_assembler.bin");
        let complete_path = dir.join("ow_asset_ped_export_complete.bin");
        let mut assembler = complete_assembler();
        assembler.add_part(quad_part(PedComponentType::Head, [0.0, 0.0, 1.0, 1.0]));

        assembler.export_ferge_bin(&assembler_path).unwrap();
        assembler
            .assemble_complete()
            .export_ferge_bin(&complete_path)
            .unwrap();
        assert_eq!(
            std::fs::read(&assembler_path).unwrap(),
            std::fs::read(&complete_path).unwrap()
        );

        // The legacy path still stitches every renderable part (32 vertices),
        // while the complete path keeps one part per slot (28).
        let (all_vertices, _) = assembler.assemble();
        assert_eq!(all_vertices.len(), 8 * 4);
        assert_eq!(assembler.assemble_complete().vertices.len(), 7 * 4);

        std::fs::remove_file(&assembler_path).ok();
        std::fs::remove_file(&complete_path).ok();
    }
}
