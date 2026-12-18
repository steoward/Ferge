//! Skeletal character animation for the Prologue.
//!
//! The GLB animation assets shipped with the local GTA V pool contain a
//! skinned humanoid, a Mixamo skeleton and one animation clip each. This module
//! converts such a document into the engine's own animation types
//! (`ow_animation::Skeleton`, `AnimationClip`, `Skin`), samples the clip every
//! frame, computes skinning matrices and appends the deformed mesh to a
//! [`MeshBuf`], so the existing Prologue renderer draws it without a new GPU
//! path.
//!
//! Everything degrades gracefully: when no GLB is present the actors keep the
//! procedural blocky pose.

use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;

use ow_animation::{
    apply_skinning_normals, apply_skinning_positions, blend::BlendMask, clip::WrapMode, cross_fade,
    decompose_matrix, local_to_model, retarget_pose,
    state_machine::{
        AnimState as MachineState, Condition, ParameterSet, StateMachine, Transition,
    },
    AnimationClip, Bone, BoneMapping, Interpolation as AnimInterpolation, Keyframe, Pose,
    QuaternionTrack, Skeleton, Skin, TransformTrack, VectorTrack, VertexInfluences, NO_PARENT,
};
use ow_asset::loader::LoadedModel;
use ow_asset::model::{GltfNode, TargetPath};
use ow_asset::rage::RageGeometry;
use ow_asset::load_glb;
use ow_math::{Mat4, Quat, Transform, Vec2, Vec3, Vec4};
use ow_render::mesh::Vertex;

use crate::actors::{Actor, ActorState};
use crate::geom::MeshBuf;
use crate::gta_rig::transform_is_finite;
use crate::input::PlayerInput;
use crate::render::{MaterialTextures, RangeSkin, TexturedBatch};

/// Per-bone weights in `0..=1`. Used to confine a layer to part of the body.
#[derive(Debug, Clone, PartialEq)]
pub struct BoneMask {
    pub weights: Vec<f32>,
}

impl BoneMask {
    pub fn new(bone_count: usize) -> Self {
        Self {
            weights: vec![0.0; bone_count],
        }
    }

    /// Matches `predicate` and every descendant of a matching bone.
    pub fn from_skeleton(skeleton: &Skeleton, predicate: impl Fn(&str) -> bool) -> Self {
        let mut mask = Self::new(skeleton.len());
        let mut stack: Vec<usize> = Vec::new();
        for (index, bone) in skeleton.bones.iter().enumerate() {
            if predicate(&bone.name) {
                stack.push(index);
            }
        }
        while let Some(index) = stack.pop() {
            // The seam bone is half weighted so the split is not a hard crease.
            mask.weights[index] = mask.weights[index].max(0.5);
            for child in skeleton.children(index) {
                if mask.weights[child] < 1.0 {
                    mask.weights[child] = 1.0;
                    stack.push(child);
                }
            }
        }
        mask
    }

    /// Everything from the spine upward (spine, neck, head, arms, hands).
    ///
    /// The spine is found by name, matching both Mixamo (`mixamorig:Spine`)
    /// and GTA (`SKEL_Spine0`) conventions.
    pub fn upper_body(skeleton: &Skeleton) -> Self {
        let mut mask = Self::new(skeleton.len());
        let Some(spine) = skeleton
            .bones
            .iter()
            .position(|b| b.name.to_ascii_lowercase().contains("spine"))
        else {
            return mask;
        };
        // Half weight on the seam bone, full weight on everything above it.
        mask.weights[spine] = 0.5;
        // A visited set, not a weight check: `bones` is public, so the walk can
        // meet a cycle (or a bone parented to itself) and must still terminate.
        let mut visited = vec![false; skeleton.len()];
        visited[spine] = true;
        let mut stack: Vec<usize> = skeleton
            .children(spine)
            .into_iter()
            .filter(|child| !visited[*child])
            .collect();
        while let Some(index) = stack.pop() {
            if visited[index] {
                continue;
            }
            visited[index] = true;
            mask.weights[index] = 1.0;
            stack.extend(
                skeleton
                    .children(index)
                    .into_iter()
                    .filter(|child| !visited[*child]),
            );
        }
        mask
    }

    pub fn lower_body(skeleton: &Skeleton) -> Self {
        let upper = Self::upper_body(skeleton);
        Self {
            weights: upper.weights.iter().map(|w| 1.0 - w).collect(),
        }
    }

    pub fn len(&self) -> usize {
        self.weights.len()
    }

    pub fn is_empty(&self) -> bool {
        self.weights.is_empty()
    }

    pub fn weight(&self, bone: usize) -> f32 {
        self.weights.get(bone).copied().unwrap_or(0.0)
    }

    pub fn set_weight(&mut self, bone: usize, weight: f32) {
        if let Some(slot) = self.weights.get_mut(bone) {
            *slot = weight.clamp(0.0, 1.0);
        }
    }
}

/// One frame of layered animation.
#[derive(Debug, Clone, Copy)]
pub struct LayeredPose<'a> {
    /// Full-body base clips, e.g. locomotion.
    pub base: &'a [(&'a str, f32)],
    /// Clips that replace the upper body only.
    pub upper: &'a [(&'a str, f32)],
    /// Weight of the upper-body override.
    pub upper_weight: f32,
    /// Additive aim overlay: clip name and weight.
    pub additive: Option<(&'a str, f32)>,
}

impl<'a> Default for LayeredPose<'a> {
    fn default() -> Self {
        Self {
            base: &[],
            upper: &[],
            upper_weight: 0.0,
            additive: None,
        }
    }
}

/// One skinned character with a set of named clips, ready to render.
pub struct SkinnedModel {
    pub name: String,
    pub skeleton: Skeleton,
    pub clips: HashMap<String, AnimationClip>,
    pub skin: Skin,
    pub base_positions: Vec<Vec3>,
    pub base_normals: Vec<Vec3>,
    /// Per-vertex material colour from the source asset (white for GLB).
    pub base_colors: Vec<Vec4>,
    /// Per-vertex texture coordinates.
    pub base_uvs: Vec<Vec2>,
    /// Per-vertex tangent and bitangent, for normal mapping.
    pub base_tangents: Vec<Vec3>,
    pub base_bitangents: Vec<Vec3>,
    /// Material slot of each vertex.
    pub vertex_materials: Vec<u16>,
    /// Contiguous index ranges grouped by material: (material, start, count).
    pub material_ranges: Vec<(u16, u32, u32)>,
    pub indices: Vec<u32>,
    pub bounds_min: Vec3,
    pub bounds_max: Vec3,
    /// Weights confining a layer to the upper body.
    upper_mask: BoneMask,
    /// Extra model-space orientation applied before the actor yaw (for example
    /// GTA's Z-up ped space to the engine's Y-up world).
    model_rotation: Quat,
    /// Uniform scale applied to the skinned result.
    model_scale: f32,
    /// Model-space translation applied before `model_rotation`.
    model_offset: Vec3,
    /// Keeps the lowest skinned vertex on the ground plane (GTA ped poses
    /// deviate from the bind pose, so a fixed offset is not enough).
    ground_clamp: bool,
    scratch_model: Vec<Transform>,
    scratch_matrices: Vec<Mat4>,
    scratch_positions: Vec<Vec3>,
    scratch_normals: Vec<Vec3>,
    scratch_locals: Vec<Transform>,
    scratch_weights: Vec<f32>,
    scratch_mesh: MeshBuf,
}

impl std::fmt::Debug for SkinnedModel {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SkinnedModel")
            .field("name", &self.name)
            .field("bones", &self.skeleton.len())
            .field("vertices", &self.base_positions.len())
            .field("clips", &self.clips.len())
            .finish()
    }
}

impl SkinnedModel {
    /// Parses a GLB, choosing the densest skinned primitive and the skin bound
    /// to its mesh node.
    pub fn from_glb(name: &str, clip_name: &str, bytes: &[u8]) -> Result<Self, String> {
        let loaded = load_glb(bytes).map_err(|e| e.to_string())?;
        let document = &loaded.document;

        // Densest skinned primitive across the document.
        let mut best: Option<(usize, usize, usize)> = None;
        for (mesh_index, mesh) in document.meshes.iter().enumerate() {
            for (prim_index, prim) in mesh.primitives.iter().enumerate() {
                if prim.joints().is_none() || prim.weights().is_none() {
                    continue;
                }
                let count = prim
                    .positions()
                    .and_then(|a| document.accessors.get(a))
                    .map(|a| a.count)
                    .unwrap_or(0);
                if best.is_none_or(|(_, _, c)| count > c) {
                    best = Some((mesh_index, prim_index, count));
                }
            }
        }
        let (mesh_index, prim_index, _) = best.ok_or("GLB has no skinned primitive")?;
        let prim = &document.meshes[mesh_index].primitives[prim_index];

        let mesh_node = document
            .nodes
            .iter()
            .position(|n| n.mesh == Some(mesh_index))
            .ok_or("GLB has no node for the skinned mesh")?;
        let skin_index = document.nodes[mesh_node]
            .skin
            .ok_or("skinned mesh node has no skin")?;
        let skin_def = document
            .skins
            .get(skin_index)
            .ok_or("GLB skin index is out of range")?;

        // Geometry.
        let positions_raw = loaded
            .accessor_f32(prim.positions().ok_or("missing POSITION")?)
            .ok_or("cannot read POSITION")?;
        if positions_raw.len() % 3 != 0 {
            return Err("POSITION is not vec3".into());
        }
        let vertex_count = positions_raw.len() / 3;
        let base_positions: Vec<Vec3> = positions_raw
            .as_chunks::<3>()
            .0
            .iter()
            .map(|c| Vec3::new(c[0], c[1], c[2]))
            .collect();

        let normals_raw = prim
            .normals()
            .and_then(|a| loaded.accessor_f32(a))
            .unwrap_or_default();
        let base_normals: Vec<Vec3> = if normals_raw.len() == positions_raw.len() {
            normals_raw
                .as_chunks::<3>()
                .0
                .iter()
                .map(|c| Vec3::new(c[0], c[1], c[2]).normalize())
                .collect()
        } else {
            vec![Vec3::UP; vertex_count]
        };
        let uvs_raw = prim
            .uvs()
            .and_then(|a| loaded.accessor_f32(a))
            .unwrap_or_default();
        let base_uvs: Vec<Vec2> = if uvs_raw.len() >= vertex_count * 2 {
            uvs_raw
                .as_chunks::<2>()
                .0
                .iter()
                .map(|c| Vec2::new(c[0], c[1]))
                .collect()
        } else {
            vec![Vec2::ZERO; vertex_count]
        };
        let tangents_raw = prim
            .tangents()
            .and_then(|a| loaded.accessor_f32(a))
            .unwrap_or_default();
        let base_tangents: Vec<Vec3> = if tangents_raw.len() >= vertex_count * 4 {
            tangents_raw
                .as_chunks::<4>()
                .0
                .iter()
                .map(|c| Vec3::new(c[0], c[1], c[2]))
                .collect()
        } else {
            vec![Vec3::RIGHT; vertex_count]
        };
        let base_bitangents: Vec<Vec3> = (0..vertex_count)
            .map(|i| base_normals[i].cross(base_tangents[i]))
            .collect();

        let joints_raw = loaded
            .accessor_joints(prim.joints().ok_or("missing JOINTS_0")?)
            .ok_or("cannot read JOINTS_0")?;
        let weights_raw = loaded
            .accessor_f32(prim.weights().ok_or("missing WEIGHTS_0")?)
            .ok_or("cannot read WEIGHTS_0")?;
        if joints_raw.len() < vertex_count * 4 || weights_raw.len() < vertex_count * 4 {
            return Err("skin attributes are not vec4".into());
        }

        let indices = prim
            .indices
            .and_then(|a| loaded.accessor_u32(a))
            .unwrap_or_else(|| (0..vertex_count as u32).collect());
        if indices.iter().any(|index| *index as usize >= vertex_count) {
            return Err("GLB index references a missing vertex".into());
        }

        // -- Skeleton ------------------------------------------------------
        // A joint index addresses `document.nodes`; a hostile container can
        // name one past the array.
        if skin_def
            .joints
            .iter()
            .any(|joint| *joint >= document.nodes.len())
        {
            return Err("GLB skin joint index is out of range".into());
        }
        let mut parent_of = vec![None; document.nodes.len()];
        for (i, node) in document.nodes.iter().enumerate() {
            for child in &node.children {
                if *child < parent_of.len() {
                    parent_of[*child] = Some(i);
                }
            }
        }
        let depth = |mut node: usize| {
            let mut d = 0;
            while let Some(parent) = parent_of[node] {
                node = parent;
                d += 1;
            }
            d
        };

        let joints = &skin_def.joints;
        let mut needed: Vec<usize> = Vec::new();
        for &joint in joints {
            let mut current = Some(joint);
            while let Some(node) = current {
                if !needed.contains(&node) {
                    needed.push(node);
                }
                current = parent_of[node];
            }
        }
        // Parents before children.
        needed.sort_by_key(|n| (depth(*n), *n));
        // Bone indices are 16-bit in the skin and the GPU palette.
        if needed.len() > u16::MAX as usize {
            return Err("GLB skeleton exceeds the 16-bit bone index".into());
        }

        let mut node_to_bone: HashMap<usize, usize> = HashMap::new();
        let mut skeleton = Skeleton::new();
        for &node in &needed {
            // Nearest ancestor already in the skeleton.
            let mut parent = parent_of[node];
            let parent_bone = loop {
                match parent {
                    Some(p) => {
                        if let Some(&bone) = node_to_bone.get(&p) {
                            break bone as u16;
                        }
                        parent = parent_of[p];
                    }
                    None => break NO_PARENT,
                }
            };
            let local = node_transform(&document.nodes[node]);
            // A zero or non-finite rotation has no direction, and the
            // skeleton's bind rule replaces it with the identity. `bind_local`
            // needs that fallback too: it seeds the clip and is
            // finiteness-checked below, not just consumed by the bind matrices.
            let local = Transform::new(
                local.position,
                finite_rotation(local.rotation),
                local.scale,
            );
            let bone_index = skeleton.bones.len();
            let mut bone = Bone::new(
                document.nodes[node]
                    .name
                    .clone()
                    .unwrap_or_else(|| format!("node_{node}")),
                parent_bone,
            );
            bone.bind_local = local;
            skeleton.bones.push(bone);
            node_to_bone.insert(node, bone_index);
        }
        // Build the bind matrices through the skeleton's rigid pass: a finite
        // bind rotation is normalised (a non-unit one would scale
        // `inverse_bind` by `|q|^2`) and a zero or non-finite one falls back to
        // the identity, so one malformed node rotation cannot poison the pose.
        skeleton.recompute_bind_pose();
        if skeleton.len() < 4 || !skeleton.is_valid() {
            return Err("recovered skeleton is degenerate".into());
        }
        if !skeleton.bones.iter().all(|bone| {
            transform_is_finite(&bone.bind_local)
                && transform_is_finite(&bone.bind_model)
                && transform_is_finite(&bone.inverse_bind)
        }) {
            return Err("recovered skeleton has non-finite bind transforms".into());
        }
        let upper_mask = BoneMask::upper_body(&skeleton);

        // Explicit inverse bind matrices from the skin accessor.
        if let Some(accessor) = skin_def.inverse_bind_matrices {
            if let Some(matrices) = loaded.accessor_f32(accessor) {
                for (ordinal, &joint) in joints.iter().enumerate() {
                    let Some(&bone_index) = node_to_bone.get(&joint) else {
                        continue;
                    };
                    let start = ordinal * 16;
                    if start + 16 > matrices.len() {
                        break;
                    }
                    let mut m = [0.0f32; 16];
                    m.copy_from_slice(&matrices[start..start + 16]);
                    let (translation, rotation, scale) = decompose_matrix(&Mat4 { m });
                    skeleton.bones[bone_index].inverse_bind =
                        Transform::new(translation, rotation, scale);
                }
            }
        }

        // -- Skin ----------------------------------------------------------
        let mut skin = Skin::new(Vec::with_capacity(vertex_count));
        for vertex in 0..vertex_count {
            let mut influence = VertexInfluences::default();
            for k in 0..4 {
                let weight = weights_raw[vertex * 4 + k];
                if weight <= 0.0 {
                    continue;
                }
                let joint_ordinal = joints_raw[vertex * 4 + k] as usize;
                if joint_ordinal >= joints.len() {
                    continue;
                }
                if let Some(&bone) = node_to_bone.get(&joints[joint_ordinal]) {
                    influence.push(bone as u16, weight);
                }
            }
            influence.normalize();
            skin.influences.push(influence);
        }

        // -- Animation clip ------------------------------------------------
        let animation = document
            .animations
            .first()
            .ok_or("GLB has no animation")?;
        let clip = build_clip(&skeleton, &node_to_bone, animation, &loaded, clip_name)?;
        let mut clips = HashMap::new();
        clips.insert(clip_name.to_string(), clip);

        // -- Bounds --------------------------------------------------------
        let mut bounds_min = Vec3::splat(f32::MAX);
        let mut bounds_max = Vec3::splat(f32::MIN);
        for p in &base_positions {
            bounds_min = Vec3::new(
                bounds_min.x.min(p.x),
                bounds_min.y.min(p.y),
                bounds_min.z.min(p.z),
            );
            bounds_max = Vec3::new(
                bounds_max.x.max(p.x),
                bounds_max.y.max(p.y),
                bounds_max.z.max(p.z),
            );
        }

        let bones = skeleton.len();
        Ok(Self {
            name: name.to_string(),
            skeleton,
            clips,
            skin,
            base_positions: base_positions.clone(),
            base_normals,
            base_colors: vec![Vec4::ONE; vertex_count],
            base_uvs,
            base_tangents,
            base_bitangents,
            vertex_materials: vec![0; vertex_count],
            material_ranges: Vec::new(),
            indices,
            bounds_min,
            bounds_max,
            upper_mask,
            model_rotation: Quat::IDENTITY,
            model_scale: 1.0,
            model_offset: Vec3::ZERO,
            ground_clamp: false,
            scratch_model: Vec::with_capacity(bones),
            scratch_matrices: Vec::with_capacity(bones),
            scratch_positions: vec![Vec3::ZERO; vertex_count],
            scratch_normals: vec![Vec3::ZERO; vertex_count],
            scratch_locals: vec![Transform::identity(); bones],
            scratch_weights: vec![0.0; bones],
            scratch_mesh: MeshBuf::new(),
        })
    }

    /// Builds a renderable character from real GTA ped geometries bound to a
    /// recovered GTA skeleton.
    ///
    /// Ped models are authored Z-up with the origin near the waist, so the
    /// model transform converts them to the engine's Y-up world and lifts the
    /// feet onto the ground plane.
    pub fn from_rage(
        name: &str,
        geometries: &[(RageGeometry, u16)],
        skeleton: Skeleton,
    ) -> Result<Self, String> {
        if geometries.is_empty() {
            return Err("no ped geometries".into());
        }
        let bone_count = skeleton.len();
        let mut base_positions = Vec::new();
        let mut base_normals = Vec::new();
        let mut base_colors = Vec::new();
        let mut base_uvs = Vec::new();
        let mut base_tangents = Vec::new();
        let mut base_bitangents = Vec::new();
        let mut vertex_materials = Vec::new();
        let mut influences = Vec::new();
        let mut indices = Vec::new();
        for (geometry, material) in geometries {
            let base = base_positions.len() as u32;
            for vertex in &geometry.vertices {
                base_positions.push(vertex.position);
                base_normals.push(vertex.normal);
                base_colors.push(Vec4::new(
                    vertex.color[0],
                    vertex.color[1],
                    vertex.color[2],
                    vertex.color[3],
                ));
                vertex_materials.push(*material);
                base_uvs.push(vertex.uv0);
                let tangent = Vec3::new(vertex.tangent.x, vertex.tangent.y, vertex.tangent.z);
                base_tangents.push(tangent);
                base_bitangents.push(vertex.normal.cross(tangent) * vertex.tangent.w);
                let mut influence = VertexInfluences::default();
                for slot in 0..4 {
                    let weight = vertex.blend_weights[slot];
                    // Components can reference a bone just past a partially
                    // recovered skeleton; drop it and renormalise instead of
                    // indexing out of bounds.
                    if weight > 0.0 && (vertex.blend_indices[slot] as usize) < bone_count {
                        influence.push(vertex.blend_indices[slot] as u16, weight);
                    }
                }
                influence.normalize();
                influences.push(influence);
            }
            // Only indices that address this geometry's own vertices, and only
            // when the merged offset cannot overflow: a hostile index is
            // dropped, never wrapped into another geometry's range.
            indices.extend(geometry.indices.iter().filter_map(|index| {
                if (*index as usize) < geometry.vertices.len() {
                    base.checked_add(*index)
                } else {
                    None
                }
            }));
        }
        if base_positions.is_empty() {
            return Err("ped geometries had no vertices".into());
        }

        let mut bounds_min = Vec3::splat(f32::MAX);
        let mut bounds_max = Vec3::splat(f32::MIN);
        for p in &base_positions {
            bounds_min = Vec3::new(
                bounds_min.x.min(p.x),
                bounds_min.y.min(p.y),
                bounds_min.z.min(p.z),
            );
            bounds_max = Vec3::new(
                bounds_max.x.max(p.x),
                bounds_max.y.max(p.y),
                bounds_max.z.max(p.z),
            );
        }

        let bones = skeleton.len();
        let vertex_count = base_positions.len();
        let material_ranges = group_material_ranges(&vertex_materials, &indices);
        let upper_mask = BoneMask::upper_body(&skeleton);
        let ground_offset = -bounds_min.z;
        Ok(Self {
            name: name.to_string(),
            skeleton,
            clips: HashMap::new(),
            skin: Skin::new(influences),
            base_positions,
            base_normals,
            base_colors,
            base_uvs,
            base_tangents,
            base_bitangents,
            vertex_materials,
            material_ranges,
            indices,
            bounds_min,
            bounds_max,
            upper_mask,
            model_rotation: Quat::from_axis_angle(Vec3::RIGHT, -std::f32::consts::FRAC_PI_2),
            model_scale: 1.0,
            model_offset: Vec3::new(0.0, 0.0, ground_offset),
            ground_clamp: true,
            scratch_model: Vec::with_capacity(bones),
            scratch_matrices: Vec::with_capacity(bones),
            scratch_positions: vec![Vec3::ZERO; vertex_count],
            scratch_normals: vec![Vec3::ZERO; vertex_count],
            scratch_locals: vec![Transform::identity(); bones],
            scratch_weights: vec![0.0; bones],
            scratch_mesh: MeshBuf::new(),
        })
    }

    pub fn duration(&self) -> f32 {
        self.clips
            .values()
            .map(|clip| clip.duration)
            .fold(0.0, f32::max)
    }

    pub fn duration_of(&self, clip: &str) -> Option<f32> {
        self.clips.get(clip).map(|c| c.duration)
    }

    pub fn clip_names(&self) -> Vec<&str> {
        let mut names: Vec<&str> = self.clips.keys().map(String::as_str).collect();
        names.sort_unstable();
        names
    }

    pub fn has_clip(&self, clip: &str) -> bool {
        self.clips.contains_key(clip)
    }

    pub fn vertex_count(&self) -> usize {
        self.base_positions.len()
    }

    pub fn bone_count(&self) -> usize {
        self.skeleton.len()
    }

    /// Skinning matrices (`model * inverse_bind`) computed by the most recent
    /// pose evaluation, in skeleton bone order. This is the palette the GPU
    /// skinning path uploads to the G-buffer vertex shader.
    pub fn last_skinning_matrices(&self) -> &[Mat4] {
        &self.scratch_matrices
    }

    /// Adds another GLB's animation to this character, mapping its nodes to
    /// our bones by name. The mesh/skeleton are unchanged.
    pub fn add_clip_from_glb(&mut self, clip_name: &str, bytes: &[u8]) -> Result<(), String> {
        let loaded = load_glb(bytes).map_err(|e| e.to_string())?;
        let animation = loaded
            .document
            .animations
            .first()
            .ok_or("GLB has no animation")?;
        let mut node_to_bone = HashMap::new();
        for (index, node) in loaded.document.nodes.iter().enumerate() {
            if let Some(node_name) = &node.name {
                if let Some(bone) = self.skeleton.bone_index(node_name) {
                    node_to_bone.insert(index, bone);
                }
            }
        }
        let clip = build_clip(&self.skeleton, &node_to_bone, animation, &loaded, clip_name)?;
        self.clips.insert(clip_name.to_string(), clip);
        Ok(())
    }

    /// Blends the bone-local poses of `weights` (clip name, weight), skins the
    /// result once and appends it to `out`. Returns `false` when no named clip
    /// exists.
    pub fn append_blended(
        &mut self,
        out: &mut MeshBuf,
        feet: Vec3,
        yaw: f32,
        tint: Vec4,
        time: f32,
        weights: &[(&str, f32)],
    ) -> bool {
        let total = blend_clip_weights(
            &self.clips,
            weights,
            time,
            &mut self.scratch_locals,
            &mut self.scratch_weights,
        );
        if total <= 0.0 {
            return false;
        }
        self.append_from_locals(out, feet, yaw, tint);
        true
    }

    /// Single-clip convenience wrapper.
    pub fn append_animated(
        &mut self,
        out: &mut MeshBuf,
        feet: Vec3,
        yaw: f32,
        tint: Vec4,
        time: f32,
        clip: &str,
    ) -> bool {
        self.append_blended(out, feet, yaw, tint, time, &[(clip, 1.0)])
    }

    pub fn upper_body_mask(&self) -> &BoneMask {
        &self.upper_mask
    }

    /// Evaluates a layered pose: a full-body base, an optional upper-body
    /// override confined by the bone mask, and an optional additive aim
    /// overlay (also masked to the upper body), then skins once.
    pub fn append_layered(
        &mut self,
        out: &mut MeshBuf,
        feet: Vec3,
        yaw: f32,
        tint: Vec4,
        time: f32,
        pose: &LayeredPose,
    ) -> bool {
        let bones = self.skeleton.len();
        let mut base = vec![Transform::identity(); bones];
        let mut accumulator = vec![0.0f32; bones];
        if blend_clip_weights(&self.clips, pose.base, time, &mut base, &mut accumulator) <= 0.0 {
            return false;
        }

        // Upper-body override: replace part of the base pose.
        // A non-finite layer weight times a zero mask weight is `0 * inf = NaN`,
        // so it is sanitised before the product; NaN means "no override" and
        // infinities clamp like any other weight.
        let upper_weight = if pose.upper_weight.is_nan() {
            0.0
        } else {
            pose.upper_weight.clamp(0.0, 1.0)
        };
        if upper_weight > 0.0 && !pose.upper.is_empty() {
            let mut upper = vec![Transform::identity(); bones];
            let mut upper_acc = vec![0.0f32; bones];
            if blend_clip_weights(&self.clips, pose.upper, time, &mut upper, &mut upper_acc) > 0.0 {
                for (bone, slot) in base.iter_mut().enumerate() {
                    let w = (self.upper_mask.weight(bone) * upper_weight).clamp(0.0, 1.0);
                    if w <= 0.0 {
                        continue;
                    }
                    let target = upper[bone];
                    *slot = Transform::new(
                        slot.position.lerp(&target.position, w),
                        slot.rotation.slerp(&target.rotation, w),
                        slot.scale.lerp(&target.scale, w),
                    );
                }
            }
        }

        // Additive aim overlay: bind-relative offset added on masked bones.
        if let Some((clip_name, weight)) = pose.additive {
            let weight = weight.clamp(0.0, 1.0);
            if weight > 0.0 {
                if let Some(clip) = self.clips.get(clip_name) {
                    let sample = clip.sample(time, bones);
                    for (bone, slot) in base.iter_mut().enumerate() {
                        let w = (self.upper_mask.weight(bone) * weight).clamp(0.0, 1.0);
                        if w <= 0.0 {
                            continue;
                        }
                        let reference = self.skeleton.bones[bone].bind_local;
                        let target = sample.locals[bone];

                        let position_offset = target.position - reference.position;
                        let rotation_offset = target.rotation * reference.rotation.conjugate();
                        let scale_offset = Vec3::new(
                            target.scale.x / reference.scale.x.max(1.0e-6),
                            target.scale.y / reference.scale.y.max(1.0e-6),
                            target.scale.z / reference.scale.z.max(1.0e-6),
                        );

                        slot.position += position_offset * w;
                        let rotation = Quat::IDENTITY.slerp(&rotation_offset, w);
                        slot.rotation = (slot.rotation * rotation).normalize();
                        slot.scale = Vec3::new(
                            slot.scale.x * (1.0 + (scale_offset.x - 1.0) * w),
                            slot.scale.y * (1.0 + (scale_offset.y - 1.0) * w),
                            slot.scale.z * (1.0 + (scale_offset.z - 1.0) * w),
                        );
                    }
                }
            }
        }

        self.scratch_locals.copy_from_slice(&base);
        self.append_from_locals(out, feet, yaw, tint);
        true
    }

    /// Skins this model with a pose retargeted from another skeleton's clips.
    ///
    /// `source` supplies the clips and bind pose (for example the Mixamo
    /// character), `mapping` matches its bones to this model's skeleton, and
    /// `source_weights` selects/blends the clips.
    #[allow(clippy::too_many_arguments)]
    pub fn append_retargeted(
        &mut self,
        out: &mut MeshBuf,
        feet: Vec3,
        yaw: f32,
        tint: Vec4,
        time: f32,
        source: &SkinnedModel,
        source_weights: &[(&str, f32)],
        mapping: &BoneMapping,
    ) -> bool {
        if !self.retarget_locals(time, source, source_weights, mapping) {
            return false;
        }
        self.append_from_locals(out, feet, yaw, tint);
        true
    }

    /// Computes and stores the retargeted local pose of this model.
    fn retarget_locals(
        &mut self,
        time: f32,
        source: &SkinnedModel,
        source_weights: &[(&str, f32)],
        mapping: &BoneMapping,
    ) -> bool {
        // `retarget_pose` walks both hierarchies; a public malformed skeleton
        // would index a parent that does not precede its child.
        if !self.skeleton.is_valid() || !source.skeleton.is_valid() {
            return false;
        }
        let mut source_locals = vec![Transform::identity(); source.skeleton.len()];
        let mut accumulator = vec![0.0f32; source.skeleton.len()];
        if blend_clip_weights(
            &source.clips,
            source_weights,
            time,
            &mut source_locals,
            &mut accumulator,
        ) <= 0.0
        {
            return false;
        }
        let locals = retarget_pose(
            &source.skeleton,
            &source_locals,
            &self.skeleton,
            mapping,
            1.0,
        );
        if locals.len() != self.scratch_locals.len() {
            return false;
        }
        self.scratch_locals.copy_from_slice(&locals);
        true
    }

    /// Textured variant for the GTA ped path: appends one vertex array and
    /// emits the material index ranges with the caller's texture ids.
    ///
    /// With `out.gpu_skinning` set the vertices stay in bind pose (carrying
    /// bone weights/indices) and the palette is recorded on the batch, so the
    /// G-buffer vertex shader deforms them; otherwise they are skinned on the
    /// CPU as before.
    #[allow(clippy::too_many_arguments)]
    pub fn append_retargeted_textured(
        &mut self,
        out: &mut TexturedBatch,
        feet: Vec3,
        yaw: f32,
        tint: Vec4,
        time: f32,
        source: &SkinnedModel,
        source_weights: &[(&str, f32)],
        mapping: &BoneMapping,
        material_textures: &[MaterialTextures],
    ) -> bool {
        if !self.retarget_locals(time, source, source_weights, mapping) {
            return false;
        }
        self.append_local_textured(out, feet, yaw, tint, material_textures);
        true
    }

    /// Appends a state-machine pose retargeted from `source` onto this rig.
    ///
    /// `pose` is expected on the source skeleton (as produced by
    /// [`PedAnimator::update`]); it is retargeted through `mapping` and then
    /// skinned exactly like [`Self::append_retargeted_textured`], so the
    /// GPU-skinning path and the CPU fallback both stay intact.
    #[allow(clippy::too_many_arguments)]
    pub fn append_pose_retargeted_textured(
        &mut self,
        out: &mut TexturedBatch,
        feet: Vec3,
        yaw: f32,
        tint: Vec4,
        source: &SkinnedModel,
        pose: &Pose,
        mapping: &BoneMapping,
        material_textures: &[MaterialTextures],
    ) -> bool {
        if pose.locals.len() != source.skeleton.len() {
            return false;
        }
        // Same forest precondition as `retarget_locals`: reject malformed
        // hierarchies before `retarget_pose` indexes their parents.
        if !self.skeleton.is_valid() || !source.skeleton.is_valid() {
            return false;
        }
        let locals = retarget_pose(&source.skeleton, &pose.locals, &self.skeleton, mapping, 1.0);
        if locals.len() != self.scratch_locals.len() {
            return false;
        }
        self.scratch_locals.copy_from_slice(&locals);
        self.append_local_textured(out, feet, yaw, tint, material_textures);
        true
    }

    /// Runs `animator` for one frame and appends its pose retargeted from
    /// `source`.
    ///
    /// The animator must have been built from `source`'s skeleton; a
    /// mismatch returns `false` without consuming an animator step.
    #[allow(clippy::too_many_arguments)]
    pub fn append_state_machine_textured(
        &mut self,
        out: &mut TexturedBatch,
        feet: Vec3,
        yaw: f32,
        tint: Vec4,
        source: &SkinnedModel,
        mapping: &BoneMapping,
        animator: &mut PedAnimator,
        dt: f32,
        params: &ParameterSet,
        material_textures: &[MaterialTextures],
    ) -> bool {
        if animator.bone_count() != source.skeleton.len() {
            return false;
        }
        let pose = animator.update(dt, params);
        self.append_pose_retargeted_textured(
            out,
            feet,
            yaw,
            tint,
            source,
            &pose,
            mapping,
            material_textures,
        )
    }

    /// Appends this character skinned with an already-evaluated `pose` (CPU
    /// path, for callers that do not need the textured batch).
    pub fn append_pose(
        &mut self,
        out: &mut MeshBuf,
        feet: Vec3,
        yaw: f32,
        tint: Vec4,
        pose: &Pose,
    ) -> bool {
        if pose.locals.len() != self.scratch_locals.len() {
            return false;
        }
        self.scratch_locals.copy_from_slice(&pose.locals);
        self.append_from_locals(out, feet, yaw, tint);
        true
    }

    /// Runs `animator` for one frame and appends the resulting pose.
    ///
    /// The animator must have been built on this model's skeleton; a mismatch
    /// returns `false` without consuming an animator step.
    #[allow(clippy::too_many_arguments)]
    pub fn append_state_machine(
        &mut self,
        out: &mut MeshBuf,
        feet: Vec3,
        yaw: f32,
        tint: Vec4,
        animator: &mut PedAnimator,
        dt: f32,
        params: &ParameterSet,
    ) -> bool {
        if animator.bone_count() != self.skeleton.len() {
            return false;
        }
        let pose = animator.update(dt, params);
        self.append_pose(out, feet, yaw, tint, &pose)
    }

    /// Shared tail of the textured append paths: either emits bind-pose
    /// vertices with a bone palette (GPU skinning, which the deferred history
    /// needs to reproject a pose change) or deforms on the CPU (the forward
    /// fallback, whose shader has no bone inputs).
    fn append_local_textured(
        &mut self,
        out: &mut TexturedBatch,
        feet: Vec3,
        yaw: f32,
        tint: Vec4,
        material_textures: &[MaterialTextures],
    ) {
        if out.gpu_skinning {
            self.append_skinned_textured(out, feet, yaw, tint, material_textures);
            return;
        }
        let mut mesh = std::mem::take(&mut self.scratch_mesh);
        mesh.clear();
        self.append_from_locals(&mut mesh, feet, yaw, tint);

        let vertex_base = out.verts.len() as u32;
        let index_base = out.indices.len() as u32;
        out.verts.extend_from_slice(&mesh.verts);
        out.indices
            .extend(mesh.indices.iter().map(|index| vertex_base + index));
        let entity_id = out.entity_id;
        for (material, start, count) in &self.material_ranges {
            let textures = material_textures
                .get(*material as usize)
                .copied()
                .unwrap_or_default();
            out.ranges.push((textures, index_base + start, *count));
            out.range_skins.push(RangeSkin {
                entity_id,
                ..RangeSkin::default()
            });
        }

        self.scratch_mesh = mesh;
    }

    /// GPU-skinning variant of the textured append: emits bind-pose vertices
    /// with bone attributes, records the bone palette, and stores the world
    /// transform (including the ground clamp) per material range.
    fn append_skinned_textured(
        &mut self,
        out: &mut TexturedBatch,
        feet: Vec3,
        yaw: f32,
        tint: Vec4,
        material_textures: &[MaterialTextures],
    ) {
        self.compute_pose();
        let world = self.world_matrix(feet, yaw);
        // The CPU path clamps the lowest skinned vertex onto the ground plane
        // after the world transform; fold the same shift into the model matrix.
        let ground_shift = if self.ground_clamp {
            let mut min_y = f32::MAX;
            for position in &self.scratch_positions {
                min_y = min_y.min(world.transform_point(*position).y);
            }
            if min_y < 0.0 {
                -min_y
            } else {
                0.0
            }
        } else {
            0.0
        };
        let model = Mat4::translation(Vec3::new(0.0, ground_shift, 0.0)) * world;

        let bone_start = out.bone_palettes.len() as u32;
        let bone_count = self.scratch_matrices.len() as u32;
        out.bone_palettes.extend_from_slice(&self.scratch_matrices);

        let vertex_base = out.verts.len() as u32;
        let index_base = out.indices.len() as u32;
        out.verts.reserve(self.base_positions.len());
        for i in 0..self.base_positions.len() {
            let base_color = self.base_colors.get(i).copied().unwrap_or(Vec4::ONE);
            let color = Vec4::new(
                base_color.x * tint.x,
                base_color.y * tint.y,
                base_color.z * tint.z,
                base_color.w * tint.w,
            );
            let mut rendered = Vertex::new(self.base_positions[i])
                .with_normal(self.base_normals[i])
                .with_uv(self.base_uvs.get(i).copied().unwrap_or(Vec2::ZERO))
                .with_color(color);
            rendered.tangent = self.base_tangents.get(i).copied().unwrap_or(Vec3::RIGHT);
            rendered.bitangent = self
                .base_bitangents
                .get(i)
                .copied()
                .unwrap_or(Vec3::FORWARD);
            if let Some(influence) = self.skin.influences.get(i) {
                let mut weights = [0.0f32; 4];
                let mut indices = [0u32; 4];
                for (slot, influence) in influence.weights.iter().enumerate() {
                    weights[slot] = influence.weight;
                    indices[slot] = influence.bone_index as u32;
                }
                rendered.bone_weights = Vec4::new(weights[0], weights[1], weights[2], weights[3]);
                rendered.bone_indices = indices;
            }
            out.verts.push(rendered);
        }
        out.indices
            .extend(self.indices.iter().map(|index| vertex_base + index));
        let entity_id = out.entity_id;
        for (material, start, count) in &self.material_ranges {
            let textures = material_textures
                .get(*material as usize)
                .copied()
                .unwrap_or_default();
            out.ranges.push((textures, index_base + start, *count));
            out.range_skins.push(RangeSkin {
                bone_start,
                bone_count,
                model,
                entity_id,
            });
        }
    }

    /// Actor world transform: feet, yaw, source orientation and model offset.
    fn world_matrix(&self, feet: Vec3, yaw: f32) -> Mat4 {
        Mat4::identity()
            .translate(feet)
            .rotate(Quat::from_axis_angle(Vec3::UP, yaw))
            .rotate(self.model_rotation)
            .scale(Vec3::splat(self.model_scale))
            .translate(self.model_offset)
    }

    /// Evaluates the current local pose into skinning matrices and skinned
    /// positions/normals (model space).
    fn compute_pose(&mut self) {
        if self.skeleton.is_valid() {
            self.scratch_model = local_to_model(&self.skeleton, &self.scratch_locals);
        } else {
            // A malformed hierarchy (`bones` is public) has no forward-
            // kinematics solution; hold the bind pose instead of tripping
            // `local_to_model`'s forest precondition.
            self.scratch_model = self
                .skeleton
                .bones
                .iter()
                .map(|bone| bone.bind_model)
                .collect();
        }

        self.scratch_matrices.clear();
        for (model, bone) in self.scratch_model.iter().zip(self.skeleton.bones.iter()) {
            self.scratch_matrices
                .push(model.to_mat4() * bone.inverse_bind.to_mat4());
        }

        apply_skinning_positions(
            &self.skin,
            &self.base_positions,
            &self.scratch_matrices,
            &mut self.scratch_positions,
        );
        apply_skinning_normals(
            &self.skin,
            &self.base_normals,
            &self.scratch_matrices,
            &mut self.scratch_normals,
        );
    }

    fn append_from_locals(&mut self, out: &mut MeshBuf, feet: Vec3, yaw: f32, tint: Vec4) {
        self.compute_pose();

        let world = self.world_matrix(feet, yaw);
        let base = out.verts.len() as u32;
        out.verts.reserve(self.base_positions.len());
        for i in 0..self.base_positions.len() {
            let position = world.transform_point(self.scratch_positions[i]);
            let normal = world.transform_vector(self.scratch_normals[i]).normalize();
            let base_color = self.base_colors.get(i).copied().unwrap_or(Vec4::ONE);
            let color = Vec4::new(
                base_color.x * tint.x,
                base_color.y * tint.y,
                base_color.z * tint.z,
                base_color.w * tint.w,
            );
            let mut rendered = Vertex::new(position)
                .with_normal(normal)
                .with_uv(self.base_uvs.get(i).copied().unwrap_or(Vec2::ZERO))
                .with_color(color);
            rendered.tangent = self
                .base_tangents
                .get(i)
                .copied()
                .unwrap_or(Vec3::RIGHT);
            rendered.bitangent = self
                .base_bitangents
                .get(i)
                .copied()
                .unwrap_or(Vec3::FORWARD);
            out.verts.push(rendered);
        }
        out.indices.reserve(self.indices.len());
        out.indices
            .extend(self.indices.iter().map(|index| base + index));

        if self.ground_clamp {
            let start = base as usize;
            let mut min_y = f32::MAX;
            for vertex in &out.verts[start..] {
                min_y = min_y.min(vertex.position.y);
            }
            if min_y < 0.0 {
                for vertex in &mut out.verts[start..] {
                    vertex.position.y -= min_y;
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Player ped state machine
// ---------------------------------------------------------------------------

/// Speed (m/s) above which the locomotion layer leaves `idle`.
pub const WALK_SPEED_THRESHOLD: f32 = 0.2;
/// Speed (m/s) below which `walk` returns to `idle` (hysteresis).
pub const WALK_EXIT_SPEED: f32 = 0.1;
/// Speed (m/s) above which the locomotion layer switches to `run`.
pub const RUN_SPEED_THRESHOLD: f32 = 4.5;
/// Speed (m/s) below which `run` drops back to `walk` (hysteresis).
pub const RUN_EXIT_SPEED: f32 = 4.0;

/// Preferred name of the locomotion idle clip.
pub const PED_CLIP_IDLE: &str = "michael_idle";
/// Preferred name of the locomotion walk clip.
pub const PED_CLIP_WALK: &str = "michael_walk";
/// Preferred name of the locomotion run clip.
pub const PED_CLIP_RUN: &str = "michael_sprint";
/// Preferred name of the upper-body aim clip.
pub const PED_CLIP_AIM: &str = "trooper_stance";
/// Preferred name of the upper-body fire clip.
pub const PED_CLIP_FIRE: &str = "trevor_combat";

/// Longest step the animator advances in one update; a hitch must not skip a
/// whole cross-fade.
const MAX_FRAME_DT: f32 = 0.1;
/// Minimum time a layer stays in one state before another switch is accepted,
/// so a speed oscillating across every threshold cannot restart it forever.
const MIN_STATE_DWELL: f32 = 0.08;
/// Rate (1/s) at which the upper-body aim layer eases in and out.
const AIM_BLEND_RATE: f32 = 10.0;
/// Default cross-fade when one layer switches state.
const LAYER_FADE: f32 = 0.12;
/// Samples averaged into the neutral idle stance when the bank has no idle
/// clip.
const IDLE_POSE_SAMPLES: usize = 16;

/// Builds the parameters shared by both ped layers from movement and combat
/// state.
///
/// `speed` is sanitised (NaN and negatives read as zero, `+∞` as a huge
/// finite speed), and `shooting` is the raw trigger: callers that know the
/// weapon state should pass whether a shot actually fired.
pub fn ped_parameters(speed: f32, aiming: bool, shooting: bool) -> ParameterSet {
    let mut params = ParameterSet::new();
    params.set("speed", sanitize_speed(speed));
    params.set_flag("aiming", aiming);
    params.set_flag("shooting", shooting);
    params
}

/// [`ped_parameters`] straight from the shared player input: the aim and fire
/// buttons plus the ped's planar speed.
pub fn ped_parameters_from_input(input: &PlayerInput, speed: f32) -> ParameterSet {
    ped_parameters(speed, input.aim, input.shoot)
}

/// Keeps a speed parameter finite and non-negative; `+∞` becomes a huge
/// finite value so it still selects the run state.
fn sanitize_speed(speed: f32) -> f32 {
    if speed.is_nan() || speed <= 0.0 {
        0.0
    } else if speed == f32::INFINITY {
        f32::MAX
    } else if speed.is_finite() {
        speed
    } else {
        0.0
    }
}

/// A flag reads as on only for a finite non-zero value: a NaN parameter must
/// not silently enable a transition.
fn sanitize_flag(params: &ParameterSet, name: &str) -> bool {
    let value = params.get(name);
    value.is_finite() && value != 0.0
}

/// Rebuilds the three parameters the ped machine reads, sanitised, so a raw
/// [`ParameterSet`] from a caller cannot poison state selection.
fn sanitize_params(params: &ParameterSet) -> ParameterSet {
    let mut out = ParameterSet::new();
    out.set("speed", sanitize_speed(params.get("speed")));
    out.set_flag("aiming", sanitize_flag(params, "aiming"));
    out.set_flag("shooting", sanitize_flag(params, "shooting"));
    out
}

/// Clip slots the ped machine resolves by name, falling back when a clip is
/// missing from the bank.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct PedClipSet {
    idle: usize,
    walk: usize,
    run: usize,
    aim: usize,
    fire: usize,
    /// True when no idle clip exists, so `idle` reuses the walk clip and must
    /// be held at a neutral stance instead of marching.
    idle_falls_back_to_walk: bool,
}

impl PedClipSet {
    /// Resolves the slots from a clip bank.
    ///
    /// Fallback chains (first present wins):
    /// - `idle`: [`PED_CLIP_IDLE`] -> [`PED_CLIP_WALK`]
    /// - `walk`: [`PED_CLIP_WALK`] -> [`PED_CLIP_IDLE`] -> first clip
    /// - `run`: [`PED_CLIP_RUN`] -> `walk`
    /// - `aim`: [`PED_CLIP_AIM`] -> [`PED_CLIP_FIRE`] -> `walk`
    /// - `fire`: [`PED_CLIP_FIRE`] -> `aim`
    fn resolve(clips: &[AnimationClip]) -> Self {
        let find = |name: &str| clips.iter().position(|clip| clip.name == name);
        let Some(first) = (!clips.is_empty()).then_some(0) else {
            return Self {
                idle: 0,
                walk: 0,
                run: 0,
                aim: 0,
                fire: 0,
                idle_falls_back_to_walk: true,
            };
        };
        let idle_clip = find(PED_CLIP_IDLE);
        let walk_clip = find(PED_CLIP_WALK);
        let idle = idle_clip.or(walk_clip).unwrap_or(first);
        let walk = walk_clip.or(idle_clip).unwrap_or(first);
        let run = find(PED_CLIP_RUN).unwrap_or(walk);
        let aim = find(PED_CLIP_AIM)
            .or_else(|| find(PED_CLIP_FIRE))
            .unwrap_or(walk);
        let fire = find(PED_CLIP_FIRE).unwrap_or(aim);
        Self {
            idle,
            walk,
            run,
            aim,
            fire,
            idle_falls_back_to_walk: idle_clip.is_none(),
        }
    }
}

/// Names of the locomotion states, indexed by machine state.
const LOCOMOTION_STATES: [&str; 3] = ["idle", "walk", "run"];
/// Machine state the locomotion layer starts in (`configure_locomotion` adds
/// idle first).
const LOCOMOTION_IDLE_STATE: usize = 0;
/// Names of the upper-body states, indexed by machine state.
const AIM_STATES: [&str; 2] = ["aim", "fire"];

/// Per-layer playback persisted between frames.
#[derive(Debug, Clone, Default)]
struct LayerPlayback {
    state: usize,
    /// Seconds fed to the layer since it entered `state`, wrapped to one loop.
    time: f32,
    /// Event flags already reported for this state entry. Each layer is
    /// replayed in place every frame, so its own flags cannot persist; these
    /// do.
    fired: Vec<bool>,
    /// Pose the layer showed when it last switched states.
    fade_from: Option<Pose>,
    fade_progress: f32,
    last_pose: Option<Pose>,
}

/// One animation event emitted by a ped layer.
#[derive(Debug, Clone, PartialEq)]
pub struct PedEvent {
    /// Layer that emitted it: `"locomotion"` or `"aim"`.
    pub layer: &'static str,
    /// State that declared the event.
    pub state: String,
    /// Event name.
    pub event: String,
}

/// Which components of a bone a clip really keys away from its bind pose.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct Authored {
    translation: bool,
    rotation: bool,
    scale: bool,
}

/// The result of stepping one layer.
struct LayerStep {
    pose: Pose,
    /// State that produced `pose` (the source state on a switch frame).
    source_state: usize,
    /// Whether the layer switched to a new state this update.
    switched: bool,
}

/// Persistent driver for the player ped's two-layer animation state machine.
///
/// The layers are locomotion (idle/walk/run, driven by `speed`) as the base,
/// and an upper-body aim layer (aim/fire, driven by `aiming`/`shooting`)
/// composited through a [`BlendMask`] over the bones above the spine.
///
/// The clip bank is shared (`Arc`), so each layer's [`StateMachine`] owns a
/// handle to it and can live next to [`Self::clips`] without borrowing this
/// struct's field. The machines are built once and kept across updates; each
/// update replays a layer in place from its persisted playback position.
/// Everything the replay resets lives in [`LayerPlayback`]: per-layer clocks
/// (wrapped to one loop), per-layer cross-fades, event "already fired" flags,
/// and the aim weight. Cost is O(bones) per update, fine for one player ped.
#[derive(Debug, Clone)]
pub struct PedAnimator {
    clips: Arc<[AnimationClip]>,
    clip_set: PedClipSet,
    bone_count: usize,
    upper_mask: BlendMask,
    locomotion_machine: StateMachine<'static>,
    upper_machine: StateMachine<'static>,
    /// Per-component authorship of each upper-body state's clip, indexed like
    /// [`AIM_STATES`]. A layer only overrides components its clip really keys,
    /// because production clips carry bind-pose tracks for every bone.
    authored: [Vec<Authored>; 2],
    /// Neutral stance held by the idle state when the bank has no idle clip
    /// and idle reuses the walk clip. `None` when a real idle clip exists.
    idle_pose: Option<Pose>,
    locomotion: LayerPlayback,
    upper: LayerPlayback,
    aim_weight: f32,
    fade_duration: f32,
    pending_events: Vec<PedEvent>,
    last_pose: Option<Pose>,
}

impl PedAnimator {
    /// Builds an animator playing `clips` on the rig described by `skeleton`.
    ///
    /// Clips are matched by exact name: [`PED_CLIP_IDLE`], [`PED_CLIP_WALK`],
    /// [`PED_CLIP_RUN`], [`PED_CLIP_AIM`] and [`PED_CLIP_FIRE`]. Missing clips
    /// fall back along the chains listed on [`Self::clip_name_for_state`] and
    /// [`Self::missing_required_clips`] reports them; the aim layer is
    /// confined to [`BoneMask::upper_body`] by default. Without an idle clip,
    /// idle replays the walk clip at speed zero and holds the walk loop's
    /// average stance rather than an arbitrary first frame.
    pub fn from_clips(clips: Vec<AnimationClip>, skeleton: &Skeleton) -> Self {
        let bone_count = skeleton.len();
        let clip_set = PedClipSet::resolve(&clips);
        let authored = [
            authored_bones(&clips, clip_set.aim, skeleton),
            authored_bones(&clips, clip_set.fire, skeleton),
        ];
        // With no idle clip the idle state replays the walk clip at speed
        // zero; hold the loop-average stance rather than an arbitrary frame.
        let idle_pose = if clip_set.idle_falls_back_to_walk {
            clips
                .get(clip_set.idle)
                .map(|clip| neutral_pose(clip, bone_count))
        } else {
            None
        };
        let clips: Arc<[AnimationClip]> = clips.into();
        // The shared bank lets these machines outlive the borrow of `clips`
        // and be stored in the same struct as the bank itself.
        let locomotion_machine = configure_locomotion(
            StateMachine::from_shared(Arc::clone(&clips), bone_count),
            &clip_set,
        );
        let upper_machine =
            configure_upper(StateMachine::from_shared(Arc::clone(&clips), bone_count), &clip_set);
        Self {
            clips,
            clip_set,
            bone_count,
            upper_mask: blend_mask_of(&BoneMask::upper_body(skeleton)),
            locomotion_machine,
            upper_machine,
            authored,
            idle_pose,
            locomotion: LayerPlayback::default(),
            upper: LayerPlayback::default(),
            aim_weight: 0.0,
            fade_duration: LAYER_FADE,
            pending_events: Vec::new(),
            last_pose: None,
        }
    }

    /// Clones `model`'s clip bank and builds the animator on its skeleton.
    pub fn from_model(model: &SkinnedModel) -> Self {
        let mut clips: Vec<AnimationClip> = model.clips.values().cloned().collect();
        clips.sort_by(|a, b| a.name.cmp(&b.name));
        Self::from_clips(clips, &model.skeleton)
    }

    /// Replaces the aim layer's bone mask, normalised to the rig's bone count
    /// (bones past the mask's stored weights read the mask's own default, so
    /// pass a mask sized to the rig).
    pub fn with_upper_mask(mut self, mask: BlendMask) -> Self {
        let mut normalized = BlendMask::filled(self.bone_count, 0.0);
        for bone in 0..self.bone_count {
            normalized.set_weight(bone, mask.weight(bone));
        }
        self.upper_mask = normalized;
        self
    }

    /// Sets the per-layer cross-fade length (seconds).
    pub fn with_fade_duration(mut self, seconds: f32) -> Self {
        if seconds.is_finite() && seconds >= 0.0 {
            self.fade_duration = seconds;
        }
        self
    }

    /// Steps both layers by `dt` with the shared `params` and returns the
    /// composited pose.
    ///
    /// `dt` is clamped to [`MAX_FRAME_DT`], the parameters are sanitised, and
    /// every layer keeps its own clock, so locomotion and aim phase are
    /// independent.
    pub fn update(&mut self, dt: f32, params: &ParameterSet) -> Pose {
        let dt = if dt.is_finite() && dt > 0.0 {
            dt.min(MAX_FRAME_DT)
        } else {
            0.0
        };
        let params = sanitize_params(params);

        // The layer machines are owned and kept across frames, so replaying
        // them in place only touches disjoint fields here.
        let pose = step_layers(
            &self.clips,
            &self.upper_mask,
            &self.authored,
            &mut self.locomotion_machine,
            &mut self.upper_machine,
            &mut self.locomotion,
            &mut self.upper,
            &mut self.aim_weight,
            self.fade_duration,
            dt,
            &params,
            &mut self.pending_events,
            self.idle_pose.as_ref(),
        );

        self.last_pose = Some(pose.clone());
        pose
    }

    pub fn bone_count(&self) -> usize {
        self.bone_count
    }

    /// Number of clips in the owned bank.
    pub fn clip_count(&self) -> usize {
        self.clips.len()
    }

    pub fn is_empty(&self) -> bool {
        self.clips.is_empty()
    }

    /// Current eased weight of the upper-body aim layer in `0..=1`.
    pub fn aim_weight(&self) -> f32 {
        self.aim_weight
    }

    /// Name of the locomotion layer's active state.
    pub fn locomotion_state(&self) -> &'static str {
        LOCOMOTION_STATES
            .get(self.locomotion.state)
            .copied()
            .unwrap_or("idle")
    }

    /// Name of the aim layer's active state.
    pub fn upper_state(&self) -> &'static str {
        AIM_STATES.get(self.upper.state).copied().unwrap_or("aim")
    }

    /// Drains the animation events reported since the last call.
    ///
    /// Each declared event is reported at most once per state entry, even
    /// though the machines are rebuilt every frame.
    pub fn take_events(&mut self) -> Vec<PedEvent> {
        std::mem::take(&mut self.pending_events)
    }

    /// The most recent composited pose.
    pub fn last_pose(&self) -> Option<&Pose> {
        self.last_pose.as_ref()
    }

    /// The clip a named state plays after fallback resolution.
    pub fn clip_name_for_state(&self, state: &str) -> Option<&str> {
        let index = match state {
            "idle" => self.clip_set.idle,
            "walk" => self.clip_set.walk,
            "run" => self.clip_set.run,
            "aim" => self.clip_set.aim,
            "fire" => self.clip_set.fire,
            _ => return None,
        };
        self.clips.get(index).map(|clip| clip.name.as_str())
    }

    /// Preferred clips absent from the bank, for a wiring-time audit.
    pub fn missing_required_clips(&self) -> Vec<&'static str> {
        [PED_CLIP_IDLE, PED_CLIP_WALK, PED_CLIP_RUN, PED_CLIP_AIM, PED_CLIP_FIRE]
            .into_iter()
            .filter(|name| !self.clips.iter().any(|clip| clip.name == *name))
            .collect()
    }
}

/// Averages `clip` over one loop into a neutral stance.
///
/// The production bank has no idle clip, so the idle state would otherwise
/// hold whatever frame the walk clip happens to start on (a contact pose with
/// the legs split). The loop average cancels the stride: translations and
/// scales average linearly and rotations average as hemisphere-aligned
/// quaternions, which is stable for a symmetric gait.
fn neutral_pose(clip: &AnimationClip, bone_count: usize) -> Pose {
    let mut pose = Pose::identity(bone_count);
    if bone_count == 0 {
        return pose;
    }
    let duration = if clip.duration.is_finite() && clip.duration > 0.0 {
        clip.duration
    } else {
        0.0
    };
    let count = IDLE_POSE_SAMPLES;
    let mut positions = vec![Vec3::ZERO; bone_count];
    let mut scales = vec![Vec3::ZERO; bone_count];
    let mut rotations = vec![[0.0f32; 4]; bone_count];
    let mut morphs: Vec<(String, f32)> = Vec::new();
    for sample_index in 0..count {
        let time = duration * sample_index as f32 / count as f32;
        let sample = clip.sample(time, bone_count);
        for bone in 0..bone_count {
            let local = sample.locals[bone];
            positions[bone] += local.position;
            scales[bone] += local.scale;
            let q = local.rotation;
            let acc = &mut rotations[bone];
            // Keep every sample in one hemisphere, or a half turn averages
            // to zero instead of to the rotation between the keys.
            let sign = if acc[0] * q.x + acc[1] * q.y + acc[2] * q.z + acc[3] * q.w < 0.0 {
                -1.0
            } else {
                1.0
            };
            acc[0] += q.x * sign;
            acc[1] += q.y * sign;
            acc[2] += q.z * sign;
            acc[3] += q.w * sign;
        }
        for (name, weight) in sample.morphs.iter() {
            match morphs.iter_mut().find(|(existing, _)| existing.as_str() == name) {
                Some((_, sum)) => *sum += weight,
                None => morphs.push((name.to_string(), weight)),
            }
        }
    }
    let inverse = 1.0 / count as f32;
    for bone in 0..bone_count {
        let [x, y, z, w] = rotations[bone];
        let length = (x * x + y * y + z * z + w * w).sqrt();
        let rotation = if length > 1.0e-6 {
            Quat::new(x / length, y / length, z / length, w / length)
        } else {
            Quat::IDENTITY
        };
        pose.locals[bone] = Transform::new(
            positions[bone] * inverse,
            rotation,
            scales[bone] * inverse,
        );
    }
    for (name, weight) in morphs {
        pose.morphs.set(&name, weight * inverse);
    }
    pose
}

/// Converts the renderer's bone mask into the animation blend mask.
fn blend_mask_of(mask: &BoneMask) -> BlendMask {
    let mut out = BlendMask::filled(mask.len(), 0.0);
    for (bone, weight) in mask.weights.iter().enumerate() {
        out.set_weight(bone, *weight);
    }
    out
}

/// Bakes a machine [`Pose`] into a constant [`AnimationClip`] named `name`.
///
/// The layered ped machine produces a composited [`Pose`], while the shipped
/// retarget path consumes weighted clip names; a constant clip carrying the
/// pose lets the two meet without flattening the machine's mask, per-component
/// authorship or fades. Sampling the clip at any time returns exactly
/// `pose.locals`.
pub fn pose_as_clip(name: &str, pose: &Pose) -> AnimationClip {
    let mut clip = AnimationClip::new(name);
    clip.wrap_mode = WrapMode::Once;
    for (bone, local) in pose.locals.iter().enumerate() {
        let mut track = TransformTrack::new(AnimInterpolation::Step);
        track.translation = VectorTrack::constant(local.position);
        track.rotation = QuaternionTrack::constant(local.rotation);
        track.scale = VectorTrack::constant(local.scale);
        clip.add_channel(bone, track);
    }
    clip
}

/// Tolerance used when deciding whether a keyframe differs from the bind pose.
const AUTHORED_EPSILON: f32 = 1.0e-4;

fn vec_differs(a: Vec3, b: Vec3) -> bool {
    (a - b).length() > AUTHORED_EPSILON
}

fn quat_differs(a: Quat, b: Quat) -> bool {
    let dot = a.x * b.x + a.y * b.y + a.z * b.z + a.w * b.w;
    (1.0 - dot.abs()) > AUTHORED_EPSILON
}

/// Which components of `track` really leave `bind`. Per component, because a
/// GLB may key only translation while rotation stays at the bind constant.
fn authored_components(track: &TransformTrack, bind: Transform) -> Authored {
    Authored {
        translation: track
            .translation
            .keys
            .iter()
            .any(|key| vec_differs(key.value, bind.position)),
        rotation: track
            .rotation
            .keys
            .iter()
            .any(|key| quat_differs(key.value, bind.rotation)),
        scale: track
            .scale
            .keys
            .iter()
            .any(|key| vec_differs(key.value, bind.scale)),
    }
}

/// Per-bone, per-component authorship of `clip` against the skeleton's bind
/// pose.
///
/// Production GLB clips carry a bind-pose track for every bone, so a channel
/// existing is not evidence that the clip animates it: a keyframe that never
/// leaves the bind pose counts as unauthored.
fn authored_bones(clips: &[AnimationClip], clip: usize, skeleton: &Skeleton) -> Vec<Authored> {
    let mut authored = vec![Authored::default(); skeleton.len()];
    if let Some(clip) = clips.get(clip) {
        for channel in &clip.channels {
            let (Some(slot), Some(bone)) = (
                authored.get_mut(channel.bone),
                skeleton.bones.get(channel.bone),
            ) else {
                continue;
            };
            let components = authored_components(&channel.track, bone.bind_local);
            slot.translation |= components.translation;
            slot.rotation |= components.rotation;
            slot.scale |= components.scale;
        }
    }
    authored
}

/// Replays one layer from its persisted state to `time + dt`, records the new
/// playback position and applies that layer's own cross-fade.
///
/// The machine is replayed in place every frame, so it is reset to the state
/// reached last frame and fast-forwarded by the elapsed time. When a
/// transition fires the returned pose is still the source pose at the switch
/// (the machine starts its fade at progress zero), and the target state
/// restarts its clock. A switch before [`MIN_STATE_DWELL`] is ignored so a
/// wildly oscillating parameter cannot restart the state forever.
#[allow(clippy::too_many_arguments)]
fn advance_layer(
    layer_name: &'static str,
    machine: &mut StateMachine<'_>,
    clips: &[AnimationClip],
    playback: &mut LayerPlayback,
    fade_duration: f32,
    dt: f32,
    params: &ParameterSet,
    events: &mut Vec<PedEvent>,
) -> LayerStep {
    advance_layer_with_idle(
        layer_name,
        machine,
        clips,
        playback,
        fade_duration,
        dt,
        params,
        events,
        None,
    )
}

/// [`advance_layer`] with an optional pose overriding the sample while the
/// layer sits in `state` (used to hold a neutral stance when the bank has no
/// idle clip).
#[allow(clippy::too_many_arguments)]
fn advance_layer_with_idle(
    layer_name: &'static str,
    machine: &mut StateMachine<'_>,
    clips: &[AnimationClip],
    playback: &mut LayerPlayback,
    fade_duration: f32,
    dt: f32,
    params: &ParameterSet,
    events: &mut Vec<PedEvent>,
    idle_override: Option<(usize, &Pose)>,
) -> LayerStep {
    let previous = playback.state;
    // The persisted clock is hostile input on the next frame: a huge or
    // non-finite accumulated time would otherwise reach `rem_euclid` as NaN
    // The persisted clock is hostile input on the next frame: a huge or
    // non-finite accumulated time would otherwise reach `rem_euclid` as NaN
    // and freeze every later sample. Negative steps do not rewind.
    let elapsed = playback.time + dt;
    let replay = if elapsed.is_finite() {
        elapsed.max(0.0)
    } else {
        0.0
    };
    let update = machine.replay(previous, replay, params);

    let mut state = machine.current_state().unwrap_or(previous);
    let mut switched = state != previous;
    if switched && playback.time < MIN_STATE_DWELL {
        state = previous;
        switched = false;
    }

    // Report each declared event at most once per state entry. The machine's
    // own flags are reset by `enter` every frame, so they are mirrored here.
    if let Some(active) = machine.state(previous) {
        if playback.fired.len() != active.events.len() {
            playback.fired = vec![false; active.events.len()];
        }
        for event in &update.events {
            for (index, def) in active.events.iter().enumerate() {
                if playback.fired.get(index).copied().unwrap_or(false) {
                    continue;
                }
                if def.name == event.event
                    && (def.normalized_time - event.normalized_time).abs() <= f32::EPSILON
                {
                    if let Some(slot) = playback.fired.get_mut(index) {
                        *slot = true;
                    }
                    events.push(PedEvent {
                        layer: layer_name,
                        state: event.state.clone(),
                        event: event.event.clone(),
                    });
                    break;
                }
            }
        }
    }

    if switched {
        playback.state = state;
        playback.time = 0.0;
        playback.fired.clear();
        playback.fade_from = playback.last_pose.clone();
        playback.fade_progress = 0.0;
    } else {
        playback.time = replay;
        // Keep the clock bounded so hours in one state cannot lose loop
        // phase to f32 precision.
        if let Some(period) = loop_period(machine, clips, previous) {
            playback.time = playback.time.rem_euclid(period);
        }
    }

    let mut pose = update.pose;
    if let Some((idle_state, idle_pose)) = idle_override {
        if !switched && previous == idle_state {
            // No idle clip: hold the loop-average stance instead of the
            // walk clip's arbitrary first frame. The fade below still eases
            // between the walk sample and this stance.
            pose = idle_pose.clone();
        }
    }
    if let Some(from) = playback.fade_from.take() {
        if switched {
            // On a switch frame the machine still returns the pose of the
            // state we just left, so fading toward it would first step back
            // into the abandoned state. Hold the pose already shown for this
            // frame and start the fade from it on the next one.
            pose = from;
            playback.fade_progress = 0.0;
            playback.fade_from = Some(pose.clone());
        } else {
            playback.fade_progress =
                (playback.fade_progress + dt / fade_duration.max(1.0e-3)).min(1.0);
            pose = cross_fade(&from, &pose, playback.fade_progress);
            if playback.fade_progress < 1.0 {
                playback.fade_from = Some(from);
            }
        }
    }
    playback.last_pose = Some(pose.clone());

    LayerStep {
        pose,
        source_state: previous,
        switched,
    }
}

/// Steps both ped layers and composites the aim layer over locomotion.
///
/// The machines are passed in rather than built here, so a caller can persist
/// them across frames (`PedAnimator`) while a regression harness feeds freshly
/// rebuilt ones: with identical clips, playbacks and parameters both paths run
/// exactly this code and must produce identical poses and events.
#[allow(clippy::too_many_arguments)]
fn step_layers(
    clips: &[AnimationClip],
    upper_mask: &BlendMask,
    authored: &[Vec<Authored>; 2],
    locomotion_machine: &mut StateMachine<'_>,
    upper_machine: &mut StateMachine<'_>,
    locomotion: &mut LayerPlayback,
    upper: &mut LayerPlayback,
    aim_weight: &mut f32,
    fade_duration: f32,
    dt: f32,
    params: &ParameterSet,
    pending_events: &mut Vec<PedEvent>,
    idle_pose: Option<&Pose>,
) -> Pose {
    // Each layer keeps its own clock, so drive the machines individually
    // instead of `LayeredStateMachine::update` (which shares one dt).
    let locomotion = advance_layer_with_idle(
        "locomotion",
        locomotion_machine,
        clips,
        locomotion,
        fade_duration,
        dt,
        params,
        pending_events,
        idle_pose.map(|pose| (LOCOMOTION_IDLE_STATE, pose)),
    );
    let upper = advance_layer(
        "aim",
        upper_machine,
        clips,
        upper,
        fade_duration,
        dt,
        params,
        pending_events,
    );

    // Aim eases in for both ADS and hip fire, matching the legacy Aim|Shoot
    // union; `1 - exp` keeps the ease frame-rate independent.
    let aim_target = if params.flag("aiming") || params.flag("shooting") {
        1.0
    } else {
        0.0
    };
    let ease = 1.0 - (-AIM_BLEND_RATE * dt).exp();
    *aim_weight += (aim_target - *aim_weight) * ease;

    // Composite the aim layer over locomotion, one component at a time: the
    // mask confines the bone, authorship confines the component.
    let mut pose = locomotion.pose;
    if *aim_weight > 0.0 {
        let authored = &authored[upper.source_state.min(authored.len() - 1)];
        for (bone, (base, aim)) in pose
            .locals
            .iter_mut()
            .zip(upper.pose.locals.iter())
            .enumerate()
        {
            let Some(authored) = authored.get(bone) else {
                continue;
            };
            let mask_weight = upper_mask.weight(bone);
            let weight = (mask_weight * *aim_weight).clamp(0.0, 1.0);
            if weight <= 0.0 {
                continue;
            }
            if authored.translation {
                base.position = base.position.lerp(&aim.position, weight);
            }
            if authored.rotation {
                base.rotation = base.rotation.slerp(&aim.rotation, weight);
            }
            if authored.scale {
                base.scale = base.scale.lerp(&aim.scale, weight);
            }
        }
    }
    pose
}

/// Loop period of a state's clip in layer-input seconds, or `None` for
/// non-looping or zero-duration clips. Used to keep playback clocks bounded.
fn loop_period(machine: &StateMachine<'_>, clips: &[AnimationClip], state: usize) -> Option<f32> {
    let state = machine.state(state)?;
    let clip = clips.get(state.clip)?;
    if state.wrap_mode.unwrap_or(clip.wrap_mode) != WrapMode::Loop || clip.duration <= 0.0 {
        return None;
    }
    let speed = (state.speed * clip.speed).abs();
    let period = if speed > 1.0e-6 {
        clip.duration / speed
    } else {
        clip.duration
    };
    // An infinite speed or duration makes the period zero/NaN/infinite;
    // wrapping by it would turn the clock into NaN instead of bounding it.
    (period.is_finite() && period > 0.0).then_some(period)
}

/// Locomotion layer: idle/walk/run selected by the `speed` parameter with
/// hysteresis around each threshold.
///
/// When the bank has no idle clip the idle state replays the walk clip with
/// speed zero and holds its loop-average stance: a stationary ped stands
/// instead of marching in place.
#[cfg(test)]
fn locomotion_machine<'a>(
    clips: &'a [AnimationClip],
    set: &PedClipSet,
    bone_count: usize,
) -> StateMachine<'a> {
    configure_locomotion(StateMachine::new(clips, bone_count), set)
}

/// Adds the locomotion states and transitions to `machine`.
fn configure_locomotion<'a>(
    mut machine: StateMachine<'a>,
    set: &PedClipSet,
) -> StateMachine<'a> {
    let idle_state = if set.idle_falls_back_to_walk {
        MachineState::new("idle", set.idle).with_speed(0.0)
    } else {
        MachineState::new("idle", set.idle)
    };
    let idle = machine.add_state(idle_state);
    let walk = machine.add_state(MachineState::new("walk", set.walk));
    let run = machine.add_state(MachineState::new("run", set.run));
    machine = machine.with_initial_state(idle);

    machine.add_transition(
        Transition::new(idle, walk)
            .with_duration(LAYER_FADE)
            .with_condition(Condition::greater("speed", WALK_SPEED_THRESHOLD)),
    );
    machine.add_transition(
        Transition::new(walk, idle)
            .with_duration(LAYER_FADE)
            .with_condition(Condition::less("speed", WALK_EXIT_SPEED)),
    );
    machine.add_transition(
        Transition::new(walk, run)
            .with_duration(LAYER_FADE)
            .with_condition(Condition::greater("speed", RUN_SPEED_THRESHOLD)),
    );
    machine.add_transition(
        Transition::new(run, walk)
            .with_duration(LAYER_FADE)
            .with_condition(Condition::less("speed", RUN_EXIT_SPEED)),
    );
    // A jump straight past walk, or a hard stop, resolves in one update.
    machine.add_transition(
        Transition::new(idle, run)
            .with_duration(LAYER_FADE)
            .with_priority(1)
            .with_condition(Condition::greater("speed", RUN_SPEED_THRESHOLD)),
    );
    machine.add_transition(
        Transition::new(run, idle)
            .with_duration(LAYER_FADE)
            .with_priority(1)
            .with_condition(Condition::less("speed", WALK_EXIT_SPEED)),
    );
    machine
}

/// Upper-body layer: `aim`, or `fire` while the trigger is held.
#[cfg(test)]
fn upper_machine<'a>(
    clips: &'a [AnimationClip],
    set: &PedClipSet,
    bone_count: usize,
) -> StateMachine<'a> {
    configure_upper(StateMachine::new(clips, bone_count), set)
}

/// Adds the upper-body states and transitions to `machine`.
fn configure_upper<'a>(mut machine: StateMachine<'a>, set: &PedClipSet) -> StateMachine<'a> {
    let aim = machine.add_state(MachineState::new("aim", set.aim));
    let fire = machine.add_state(MachineState::new("fire", set.fire).with_speed(1.35));
    machine = machine.with_initial_state(aim);

    machine.add_transition(
        Transition::new(aim, fire)
            .with_duration(0.06)
            .with_condition(Condition::flag("shooting")),
    );
    machine.add_transition(
        Transition::new(fire, aim)
            .with_duration(0.10)
            .with_condition(Condition::not_flag("shooting")),
    );
    machine
}

/// Chooses the skinned clip for an actor, or `None` when the actor has no
/// matching asset. The player ped's layered machine ([`PedAnimator`]) replaces
/// this ad-hoc selection for the GTA ped path; the other actors keep it.
pub fn clip_for_actor(actor: &Actor) -> Option<&'static str> {
    let moving = actor.speed() > WALK_SPEED_THRESHOLD;
    let aiming = matches!(actor.state, ActorState::Aim | ActorState::Shoot);
    match actor.model {
        "michael" => {
            if aiming {
                Some("trooper_stance")
            } else if moving && actor.speed() > RUN_SPEED_THRESHOLD {
                Some("michael_sprint")
            } else {
                Some("michael_walk")
            }
        }
        "trevor" => Some("trevor_combat"),
        "brad" => Some("brad_march"),
        "police_trooper" => Some("trooper_stance"),
        "hostage" | "guard" => Some("guard_react"),
        _ => {
            if aiming {
                Some("trooper_stance")
            } else {
                None
            }
        }
    }
}

/// Weighted blend of clip poses into `out`, normalising incrementally so the
/// order of the weights does not matter. Returns the total weight of the clips
/// that actually existed.
fn group_material_ranges(materials: &[u16], indices: &[u32]) -> Vec<(u16, u32, u32)> {
    let mut ranges = Vec::new();
    if indices.is_empty() || materials.is_empty() {
        return ranges;
    }
    let material_of = |index: u32| materials.get(index as usize).copied().unwrap_or(0);
    let mut current = material_of(indices[0]);
    let mut start = 0u32;
    let (triangles, _trailing) = indices.as_chunks::<3>();
    for (triangle, triangle_indices) in triangles.iter().enumerate() {
        let material = material_of(triangle_indices[0]);
        if material != current {
            ranges.push((current, start, triangle as u32 * 3 - start));
            current = material;
            start = triangle as u32 * 3;
        }
    }
    ranges.push((current, start, indices.len() as u32 - start));
    ranges
}

fn blend_clip_weights(
    clips: &HashMap<String, AnimationClip>,
    weights: &[(&str, f32)],
    time: f32,
    out: &mut [Transform],
    accumulator: &mut [f32],
) -> f32 {
    out.fill(Transform::identity());
    accumulator.fill(0.0);
    // Weights are relative shares, so rescale by the largest usable one: raw
    // shares near `f32::MAX` overflow the running denominator to infinity,
    // which turns the blend factor into NaN (`inf / inf`) and poisons the
    // pose. Non-finite shares have no meaning and are dropped, like
    // non-finite skinning weights.
    let largest = weights
        .iter()
        .filter(|(name, weight)| weight.is_finite() && *weight > 0.0 && clips.contains_key(*name))
        .map(|(_, weight)| *weight)
        .fold(0.0f32, f32::max);
    if largest <= 0.0 {
        return 0.0;
    }
    let mut total = 0.0;
    for (clip_name, weight) in weights {
        if !weight.is_finite() || *weight <= 0.0 {
            continue;
        }
        let Some(clip) = clips.get(*clip_name) else {
            continue;
        };
        let weight = *weight / largest;
        total += weight;
        let sample = clip.sample(time, out.len());
        for bone in 0..out.len() {
            let incoming = sample.locals[bone];
            let accumulated = accumulator[bone];
            let denominator = accumulated + weight;
            let t = if denominator > 0.0 {
                weight / denominator
            } else {
                0.0
            };
            let current = out[bone];
            out[bone] = Transform::new(
                current.position.lerp(&incoming.position, t),
                current.rotation.slerp(&incoming.rotation, t),
                current.scale.lerp(&incoming.scale, t),
            );
            accumulator[bone] = denominator;
        }
    }
    total
}

fn build_clip(
    skeleton: &Skeleton,
    node_to_bone: &HashMap<usize, usize>,
    animation: &ow_asset::model::GltfAnimation,
    loaded: &LoadedModel,
    name: &str,
) -> Result<AnimationClip, String> {
    let mut clip = AnimationClip::new(name);
    clip.wrap_mode = ow_animation::clip::WrapMode::Loop;

    for (bone_index, bone) in skeleton.bones.iter().enumerate() {
        let bind = bone.bind_local;
        let mut track = TransformTrack::new(AnimInterpolation::Linear);
        track.translation = VectorTrack::constant(bind.position);
        track.rotation = QuaternionTrack::constant(bind.rotation);
        track.scale = VectorTrack::constant(bind.scale);

        for channel in &animation.channels {
            let Some(target) = channel.target_node else {
                continue;
            };
            if node_to_bone.get(&target) != Some(&bone_index) {
                continue;
            }
            let Some(sampler) = animation.samplers.get(channel.sampler) else {
                continue;
            };
            let Some(times) = loaded.accessor_f32(sampler.input) else {
                continue;
            };
            let Some(values) = loaded.accessor_f32(sampler.output) else {
                continue;
            };
            let cubic = matches!(
                sampler.interpolation,
                ow_asset::model::Interpolation::CubicSpline
            );
            let interpolation = match sampler.interpolation {
                ow_asset::model::Interpolation::Step => AnimInterpolation::Step,
                _ => AnimInterpolation::Linear,
            };

            match channel.target_path {
                TargetPath::Translation => {
                    let mut keys = Vec::with_capacity(times.len());
                    for (k, time) in times.iter().enumerate() {
                        let base = key_offset(k, cubic, 3);
                        if base + 3 > values.len() {
                            break;
                        }
                        keys.push(Keyframe::new(
                            *time,
                            Vec3::new(values[base], values[base + 1], values[base + 2]),
                        ));
                    }
                    track.translation = VectorTrack::new(interpolation).with_keys(keys);
                }
                TargetPath::Rotation => {
                    let mut keys = Vec::with_capacity(times.len());
                    for (k, time) in times.iter().enumerate() {
                        let base = key_offset(k, cubic, 4);
                        if base + 4 > values.len() {
                            break;
                        }
                        keys.push(Keyframe::new(
                            *time,
                            Quat::new(
                                values[base],
                                values[base + 1],
                                values[base + 2],
                                values[base + 3],
                            )
                            .normalize(),
                        ));
                    }
                    track.rotation = QuaternionTrack::new(interpolation).with_keys(keys);
                }
                TargetPath::Scale => {
                    let mut keys = Vec::with_capacity(times.len());
                    for (k, time) in times.iter().enumerate() {
                        let base = key_offset(k, cubic, 3);
                        if base + 3 > values.len() {
                            break;
                        }
                        keys.push(Keyframe::new(
                            *time,
                            Vec3::new(values[base], values[base + 1], values[base + 2]),
                        ));
                    }
                    track.scale = VectorTrack::new(interpolation).with_keys(keys);
                }
                TargetPath::Weights => {}
            }
        }
        clip.add_channel(bone_index, track);
    }
    if clip.duration <= 0.0 {
        return Err("animation clip has zero duration".into());
    }
    Ok(clip)
}

/// Cross-fade state between two clips, owned by one actor.
#[derive(Debug, Clone)]
pub struct AnimState {
    from: &'static str,
    to: &'static str,
    blend: f32,
    duration: f32,
}

impl Default for AnimState {
    fn default() -> Self {
        Self {
            from: "",
            to: "",
            blend: 1.0,
            duration: 0.25,
        }
    }
}

impl AnimState {
    pub fn new(clip: &'static str) -> Self {
        Self {
            from: clip,
            to: clip,
            blend: 1.0,
            duration: 0.25,
        }
    }

    /// Starts a cross-fade toward `clip`; asking for the current target is a
    /// no-op so held states do not restart the fade.
    pub fn set_target(&mut self, clip: &'static str) {
        if clip == self.to {
            return;
        }
        self.from = if self.to.is_empty() { clip } else { self.to };
        self.to = clip;
        self.blend = 0.0;
    }

    pub fn update(&mut self, dt: f32) {
        if self.blend < 1.0 {
            self.blend = (self.blend + dt / self.duration.max(1.0e-3)).min(1.0);
        }
    }

    /// `(from, 1 - smoothstep)`, `(to, smoothstep)`.
    pub fn weights(&self) -> [(&'static str, f32); 2] {
        let t = smoothstep(self.blend);
        [(self.from, 1.0 - t), (self.to, t)]
    }

    pub fn target(&self) -> &'static str {
        self.to
    }

    pub fn blend(&self) -> f32 {
        self.blend
    }

    pub fn is_fading(&self) -> bool {
        self.blend < 1.0
    }
}

fn smoothstep(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

fn key_offset(key: usize, cubic: bool, components: usize) -> usize {
    if cubic {
        (key * 3 + 1) * components
    } else {
        key * components
    }
}

fn node_transform(node: &GltfNode) -> Transform {
    if let Some(m) = node.matrix {
        let (translation, rotation, scale) = decompose_matrix(&Mat4 { m });
        Transform::new(translation, rotation, scale)
    } else {
        Transform::new(
            Vec3::new(
                node.trs.translation[0],
                node.trs.translation[1],
                node.trs.translation[2],
            ),
            Quat::new(
                node.trs.rotation[0],
                node.trs.rotation[1],
                node.trs.rotation[2],
                node.trs.rotation[3],
            )
            .normalize(),
            Vec3::new(node.trs.scale[0], node.trs.scale[1], node.trs.scale[2]),
        )
    }
}

/// The fallback half of the skeleton's bind rule: a zero or non-finite
/// rotation has no direction and becomes the identity. A finite rotation is
/// returned untouched for [`Skeleton::recompute_bind_pose`] to normalise.
fn finite_rotation(rotation: Quat) -> Quat {
    let finite = rotation.x.is_finite()
        && rotation.y.is_finite()
        && rotation.z.is_finite()
        && rotation.w.is_finite();
    if finite && rotation.length() > 0.0 {
        rotation
    } else {
        Quat::IDENTITY
    }
}

/// Default search locations for the animation GLBs.
pub fn animation_dirs(local: &Path, legacy: &Path) -> Vec<std::path::PathBuf> {
    vec![local.join("animations"), legacy.join("animations")]
}

/// A one-bone, one-vertex model for skinning tests in this module and in
/// [`crate::render`]'s history pins.
#[cfg(test)]
pub(crate) fn tiny_test_model() -> SkinnedModel {
    let mut skeleton = Skeleton::new();
    skeleton.add_root("root");
    let mut influence = VertexInfluences::default();
    influence.push(0, 1.0);
    SkinnedModel {
        name: "tiny".into(),
        skeleton,
        clips: HashMap::new(),
        skin: Skin::new(vec![influence]),
        base_positions: vec![Vec3::new(1.0, 0.0, 0.0)],
        base_normals: vec![Vec3::UP],
        base_colors: vec![Vec4::ONE],
        base_uvs: vec![Vec2::ZERO],
        base_tangents: vec![Vec3::RIGHT],
        base_bitangents: vec![Vec3::FORWARD],
        vertex_materials: vec![0],
        material_ranges: vec![(0, 0, 1)],
        indices: vec![0],
        bounds_min: Vec3::ZERO,
        bounds_max: Vec3::ZERO,
        upper_mask: BoneMask::new(1),
        model_rotation: Quat::IDENTITY,
        model_scale: 1.0,
        model_offset: Vec3::ZERO,
        ground_clamp: false,
        scratch_model: Vec::new(),
        scratch_matrices: Vec::new(),
        scratch_positions: vec![Vec3::ZERO; 1],
        scratch_normals: vec![Vec3::ZERO; 1],
        scratch_locals: vec![Transform::identity()],
        scratch_weights: vec![0.0; 1],
        scratch_mesh: MeshBuf::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ow_asset::rage::RageVertex;

    fn find_animation(file: &str) -> Option<std::path::PathBuf> {
        [
            format!("game/assets/animations/{file}"),
            format!("../game/assets/animations/{file}"),
            format!("../../game/assets/animations/{file}"),
        ]
        .iter()
        .map(Path::new)
        .find(|p| p.exists())
        .map(Path::to_path_buf)
    }

    fn load_local() -> Option<SkinnedModel> {
        let path = find_animation("michael_walk_mixamo.glb")?;
        let bytes = std::fs::read(path).unwrap();
        Some(SkinnedModel::from_glb("humanoid", "michael_walk", &bytes).expect("GLB loads"))
    }

    fn with_sprint(mut model: SkinnedModel) -> SkinnedModel {
        if let Some(path) = find_animation("michael_snow_sprint.glb") {
            let bytes = std::fs::read(path).unwrap();
            model
                .add_clip_from_glb("michael_sprint", &bytes)
                .expect("sprint clip loads");
        }
        model
    }

    #[test]
    fn skinned_glb_recovers_skeleton_skin_and_clip() {
        let Some(model) = load_local() else { return };
        assert!(model.bone_count() >= 60, "bones {}", model.bone_count());
        assert!(model.vertex_count() > 1_000, "verts {}", model.vertex_count());
        assert!(model.duration() > 0.5, "duration {}", model.duration());
        assert!(!model.indices.is_empty());
        assert!(model.has_clip("michael_walk"));
    }

    #[test]
    fn skinned_pose_stays_upright_and_moves() {
        let Some(mut model) = load_local() else { return };
        let half = model.duration() * 0.5;
        let sample = |model: &mut SkinnedModel, time: f32| {
            let mut out = MeshBuf::new();
            assert!(model.append_animated(
                &mut out,
                Vec3::ZERO,
                0.0,
                Vec4::ONE,
                time,
                "michael_walk"
            ));
            assert_eq!(out.verts.len(), model.vertex_count());
            let mut min = Vec3::splat(f32::MAX);
            let mut max = Vec3::splat(f32::MIN);
            for v in &out.verts {
                assert!(v.position.x.is_finite() && v.position.y.is_finite() && v.position.z.is_finite());
                min = Vec3::new(min.x.min(v.position.x), min.y.min(v.position.y), min.z.min(v.position.z));
                max = Vec3::new(max.x.max(v.position.x), max.y.max(v.position.y), max.z.max(v.position.z));
            }
            (out, min, max)
        };

        let (a, min, max) = sample(&mut model, 0.0);
        assert!(
            max.y - min.y > 1.0,
            "character should stay upright: y {}..{}",
            min.y,
            max.y
        );
        let (b, _, _) = sample(&mut model, half);
        let moved = a
            .verts
            .iter()
            .zip(b.verts.iter())
            .filter(|(a, b)| (a.position - b.position).length() > 0.01)
            .count();
        assert!(moved > 100, "animation should move vertices, moved {moved}");
    }

    #[test]
    fn gpu_weighted_bone_sum_matches_cpu_skinning_reference() {
        // Fixed pose: four distinct bone transforms.
        let matrices = [
            Mat4::IDENTITY,
            Mat4::translation(Vec3::new(0.5, -1.0, 2.0)),
            Mat4::IDENTITY.rotate(Quat::from_axis_angle(Vec3::UP, 0.7)),
            Mat4::IDENTITY
                .translate(Vec3::new(-1.0, 0.25, 0.5))
                .rotate(Quat::from_axis_angle(Vec3::RIGHT, -0.4))
                .scale(Vec3::new(1.5, 1.5, 1.5)),
        ];
        let base = Vec3::new(0.25, 1.5, -0.75);

        let mut influence = VertexInfluences::default();
        influence.push(1, 0.4);
        influence.push(3, 0.35);
        influence.push(2, 0.25);
        let skin = Skin::new(vec![influence]);

        // CPU reference used by the existing Prologue path.
        let mut cpu = [Vec3::ZERO];
        apply_skinning_positions(&skin, &[base], &matrices, &mut cpu);

        // Mirrors GEOMETRY_VERTEX: accumulate the weighted matrix, then
        // transform the position once.
        let mut blended = Mat4 { m: [0.0; 16] };
        for weight in &skin.influences[0].weights {
            if weight.weight == 0.0 {
                continue;
            }
            let matrix = &matrices[weight.bone_index as usize];
            for (dst, src) in blended.m.iter_mut().zip(matrix.m.iter()) {
                *dst += src * weight.weight;
            }
        }
        let gpu = blended.transform_point(base);

        assert!(
            (cpu[0] - gpu).length() < 1.0e-5,
            "GPU weighted sum {gpu:?} must match CPU skinning {:?}",
            cpu[0]
        );
    }

    #[test]
    fn recorded_palette_reproduces_cpu_skinned_positions() {
        let Some(mut model) = load_local() else { return };
        let mut out = MeshBuf::new();
        assert!(model.append_animated(
            &mut out,
            Vec3::ZERO,
            0.6,
            Vec4::ONE,
            0.35,
            "michael_walk"
        ));
        let matrices = model.last_skinning_matrices().to_vec();
        assert!(!matrices.is_empty());

        let mut checked = 0;
        for (vertex, influence) in model.skin.influences.iter().enumerate() {
            if influence.influence_count() == 0 {
                continue;
            }
            // Mirrors GEOMETRY_VERTEX: weighted matrix, then one transform.
            let mut blended = Mat4 { m: [0.0; 16] };
            for weight in &influence.weights {
                if weight.weight == 0.0 {
                    continue;
                }
                let matrix = &matrices[weight.bone_index as usize];
                for (dst, src) in blended.m.iter_mut().zip(matrix.m.iter()) {
                    *dst += src * weight.weight;
                }
            }
            let gpu = blended.transform_point(model.base_positions[vertex]);
            let cpu = model.scratch_positions[vertex];
            assert!(
                (gpu - cpu).length() < 1.0e-4,
                "vertex {vertex}: gpu {gpu:?} cpu {cpu:?}"
            );
            checked += 1;
            if checked >= 500 {
                break;
            }
        }
        assert!(checked > 0);
    }

    #[test]
    fn cross_fade_weights_move_from_source_to_target() {
        let mut state = AnimState::new("walk");
        state.set_target("sprint");
        let start = state.weights();
        assert_eq!(start[0], ("walk", 1.0));
        assert_eq!(start[1], ("sprint", 0.0));
        assert!(state.is_fading());

        state.update(0.125); // half of the default 0.25 s fade
        let middle = state.weights();
        assert!((middle[0].1 - 0.5).abs() < 1.0e-3, "{middle:?}");
        assert!((middle[1].1 - 0.5).abs() < 1.0e-3, "{middle:?}");

        state.update(1.0);
        let end = state.weights();
        assert_eq!(end[0], ("walk", 0.0));
        assert_eq!(end[1], ("sprint", 1.0));
        assert!(!state.is_fading());
        assert_eq!(state.target(), "sprint");
    }

    #[test]
    fn blended_pose_sits_between_two_clips() {
        let Some(model) = load_local() else { return };
        let mut model = with_sprint(model);
        if !model.has_clip("michael_sprint") {
            return;
        }
        let mut sampled = |weights: &[(&str, f32)]| {
            let mut out = MeshBuf::new();
            assert!(model.append_blended(&mut out, Vec3::ZERO, 0.0, Vec4::ONE, 0.5, weights));
            out
        };
        let walk = sampled(&[("michael_walk", 1.0)]);
        let sprint = sampled(&[("michael_sprint", 1.0)]);
        let blend = sampled(&[("michael_walk", 0.5), ("michael_sprint", 0.5)]);

        let differ = |a: &MeshBuf, b: &MeshBuf| {
            a.verts
                .iter()
                .zip(b.verts.iter())
                .filter(|(a, b)| (a.position - b.position).length() > 0.005)
                .count()
        };
        assert!(differ(&walk, &sprint) > 100, "clips must differ");
        assert!(differ(&walk, &blend) > 100, "blend must differ from walk");
        assert!(differ(&sprint, &blend) > 100, "blend must differ from sprint");

        let mean_distance = |a: &MeshBuf, b: &MeshBuf| {
            a.verts
                .iter()
                .zip(b.verts.iter())
                .map(|(a, b)| (a.position - b.position).length())
                .sum::<f32>()
                / a.verts.len() as f32
        };
        let extremes = mean_distance(&walk, &sprint);
        assert!(mean_distance(&walk, &blend) < extremes);
        assert!(mean_distance(&sprint, &blend) < extremes);
    }

    #[test]
    fn unknown_clip_returns_false() {
        let Some(mut model) = load_local() else { return };
        let mut out = MeshBuf::new();
        assert!(!model.append_blended(
            &mut out,
            Vec3::ZERO,
            0.0,
            Vec4::ONE,
            0.0,
            &[("does_not_exist", 1.0)]
        ));
        assert!(out.verts.is_empty());
    }

    // -- Layered blending --------------------------------------------------

    fn bone_named(model: &SkinnedModel, needle: &str) -> usize {
        let needle = needle.to_ascii_lowercase();
        model
            .skeleton
            .bones
            .iter()
            .position(|b| b.name.to_ascii_lowercase().contains(&needle))
            .unwrap_or_else(|| panic!("no bone matching {needle}"))
    }

    fn quat_close(a: Quat, b: Quat, tolerance: f32) -> bool {
        let dot = a.x * b.x + a.y * b.y + a.z * b.z + a.w * b.w;
        dot.abs() > 1.0 - tolerance
    }

    fn transform_close(a: &Transform, b: &Transform, tolerance: f32) -> bool {
        (a.position - b.position).length() < tolerance
            && (a.scale - b.scale).length() < tolerance
            && quat_close(a.rotation, b.rotation, tolerance)
    }

    fn quat_angle(a: Quat, b: Quat) -> f32 {
        let dot = (a.x * b.x + a.y * b.y + a.z * b.z + a.w * b.w).abs().min(1.0);
        2.0 * dot.acos()
    }

    fn pose_locals(
        model: &mut SkinnedModel,
        weights: &[(&str, f32)],
        time: f32,
    ) -> Vec<Transform> {
        let mut out = MeshBuf::new();
        assert!(model.append_blended(
            &mut out,
            Vec3::ZERO,
            0.0,
            Vec4::ONE,
            time,
            weights
        ));
        model.scratch_locals.clone()
    }

    #[test]
    fn bone_mask_splits_upper_from_lower() {
        let Some(model) = load_local() else { return };
        let upper = BoneMask::upper_body(&model.skeleton);
        let lower = BoneMask::lower_body(&model.skeleton);
        let spine = bone_named(&model, ":spine");
        let foot = bone_named(&model, "foot");
        assert!(upper.weight(spine) >= 0.5);
        assert_eq!(upper.weight(foot), 0.0);
        assert!(lower.weight(foot) >= 0.5);
        for i in 0..model.skeleton.len() {
            assert!((upper.weight(i) + lower.weight(i) - 1.0).abs() < 1.0e-5);
        }
    }

    #[test]
    fn upper_override_keeps_lower_body_from_base() {
        let Some(model) = load_local() else { return };
        let mut model = with_sprint(model);
        if !model.has_clip("michael_sprint") {
            return;
        }
        let time = 0.5;
        let base = pose_locals(&mut model, &[("michael_walk", 1.0)], time);
        let upper = pose_locals(&mut model, &[("michael_sprint", 1.0)], time);

        let mut out = MeshBuf::new();
        assert!(model.append_layered(
            &mut out,
            Vec3::ZERO,
            0.0,
            Vec4::ONE,
            time,
            &LayeredPose {
                base: &[("michael_walk", 1.0)],
                upper: &[("michael_sprint", 1.0)],
                upper_weight: 1.0,
                additive: None,
            }
        ));
        let layered = model.scratch_locals.clone();

        let foot = bone_named(&model, "foot");
        let spine1 = bone_named(&model, ":spine1");
        assert!(
            transform_close(&layered[foot], &base[foot], 1.0e-5),
            "lower body must stay on the base layer"
        );
        assert!(
            transform_close(&layered[spine1], &upper[spine1], 1.0e-3),
            "upper body must take the override layer"
        );
    }

    #[test]
    fn additive_aim_is_masked_and_scales_with_weight() {
        let Some(model) = load_local() else { return };
        let mut model = with_sprint(model);
        if !model.has_clip("michael_sprint") {
            return;
        }
        let time = 0.7;
        let base = pose_locals(&mut model, &[("michael_walk", 1.0)], time);
        let sample = |model: &mut SkinnedModel, weight: f32| {
            let mut out = MeshBuf::new();
            assert!(model.append_layered(
                &mut out,
                Vec3::ZERO,
                0.0,
                Vec4::ONE,
                time,
                &LayeredPose {
                    base: &[("michael_walk", 1.0)],
                    upper: &[],
                    upper_weight: 0.0,
                    additive: Some(("michael_sprint", weight)),
                }
            ));
            model.scratch_locals.clone()
        };
        let zero = sample(&mut model, 0.0);
        let half = sample(&mut model, 0.5);
        let full = sample(&mut model, 1.0);

        for i in 0..base.len() {
            assert!(transform_close(&zero[i], &base[i], 1.0e-5));
        }
        for i in 0..base.len() {
            if model.upper_body_mask().weight(i) == 0.0 {
                assert!(
                    transform_close(&full[i], &base[i], 1.0e-5),
                    "bone {i} is outside the upper-body mask"
                );
            }
        }

        let spine1 = bone_named(&model, ":spine1");
        let half_delta = quat_angle(half[spine1].rotation, base[spine1].rotation);
        let full_delta = quat_angle(full[spine1].rotation, base[spine1].rotation);
        assert!(half_delta > 1.0e-3, "half weight should move the spine");
        assert!(full_delta > half_delta, "full weight should move it more");
    }

    #[test]
    fn mixamo_clip_retargets_onto_the_gta_skeleton() {
        use ow_animation::{retarget_pose, BoneMapping};

        let Some(model) = load_local() else { return };
        let roots = crate::assets::AssetRoots::resolve(None);
        let real = crate::gta_rig::load_gta_skeleton(&roots.legacy);
        let gta = real
            .clone()
            .unwrap_or_else(crate::gta_rig::gta_humanoid_skeleton);
        if real.is_some() {
            assert!(gta.len() > 300, "real GTA skeleton should be large");
        }
        let mapping = BoneMapping::humanoid(&model.skeleton, &gta);
        assert!(mapping.len() >= 15, "only {} bones matched", mapping.len());

        let clip = model.clips.get("michael_walk").expect("walk clip");
        let sample = clip.sample(0.6, model.skeleton.len());
        let locals = retarget_pose(&model.skeleton, &sample.locals, &gta, &mapping, 1.0);
        let global = local_to_model(&gta, &locals);

        let index = |name: &str| {
            gta.bones
                .iter()
                .position(|b| b.name == name)
                .unwrap_or_else(|| panic!("missing {name}"))
        };
        let arm = index("SKEL_L_UpperArm");
        let moved = quat_angle(global[arm].rotation, gta.bones[arm].bind_model.rotation);
        assert!(moved > 0.01, "arm should move, angle {moved}");

        // Fingers are not part of the humanoid identity, so they stay bound.
        let finger = index("SKEL_L_Finger00");
        assert!(transform_close(&locals[finger], &gta.bones[finger].bind_local, 1.0e-6));

        for transform in &global {
            assert!(transform.position.x.is_finite());
            assert!(transform.position.y.is_finite());
            assert!(transform.position.z.is_finite());
            assert!(transform.rotation.w.is_finite());
        }
    }

    #[test]
    fn gpu_skinning_submits_the_full_ped_palette() {
        let roots = crate::assets::AssetRoots::resolve(None);
        let mut library = crate::assets::AssetLibrary::load(roots);
        if !library.gta_character_loaded() {
            return;
        }
        let mut out = crate::render::TexturedBatch {
            gpu_skinning: true,
            ..Default::default()
        };
        assert!(library.retarget_actor(
            &mut out,
            Vec3::ZERO,
            0.0,
            Vec4::ONE,
            0.0,
            &[("michael_walk", 1.0)],
        ));
        let skin = *out.range_skins.first().expect("one skin per material range");
        println!("ped palette bones: {}", skin.bone_count);
        assert!(
            skin.bone_count as usize > ow_render::gpu_deferred::MAX_GPU_BONES,
            "ped palette {} should exceed the uniform-array limit",
            skin.bone_count
        );
        assert!(
            skin.bone_count as usize <= ow_render::gpu_deferred::MAX_TEXTURE_BONES,
            "ped palette {} should fit the bone texture",
            skin.bone_count
        );
        let end = skin.bone_start as usize + skin.bone_count as usize;
        assert!(end <= out.bone_palettes.len(), "palette was truncated");
    }

    #[test]
    fn gta_ped_mesh_renders_with_retargeted_mixamo_clips() {
        let roots = crate::assets::AssetRoots::resolve(None);
        let mut library = crate::assets::AssetLibrary::load(roots);
        if !library.gta_character_loaded() {
            return;
        }
        println!("gta components: {}", library.gta_components);
        assert!(library.gta_components >= 3);
        let (diffuse, normal, specular) = library.gta_material_map_counts();
        println!("gta material maps: diffuse={diffuse} normal={normal} specular={specular}");
        assert!(diffuse > 0);
        assert!(normal > 0, "embedded normal maps should be loaded");
        assert!(specular > 0, "embedded specular maps should be loaded");

        let mut out = crate::render::TexturedBatch::default();
        assert!(library.retarget_actor(
            &mut out,
            Vec3::ZERO,
            0.0,
            Vec4::ONE,
            0.0,
            &[("michael_walk", 1.0)],
        ));
        assert!(!out.verts.is_empty());
        assert!(
            out.ranges.len() >= 3,
            "expected one index range per material, got {}",
            out.ranges.len()
        );
        for (_, start, count) in &out.ranges {
            assert!((*start + *count) as usize <= out.indices.len());
        }

        let mut min = Vec3::splat(f32::MAX);
        let mut max = Vec3::splat(f32::MIN);
        for vertex in &out.verts {
            let p = vertex.position;
            assert!(p.x.is_finite() && p.y.is_finite() && p.z.is_finite());
            min = Vec3::new(min.x.min(p.x), min.y.min(p.y), min.z.min(p.z));
            max = Vec3::new(max.x.max(p.x), max.y.max(p.y), max.z.max(p.z));
        }
        assert!(
            max.y - min.y > 1.2,
            "ped should stand upright after the Z-up fix: y {}..{}",
            min.y,
            max.y
        );
        assert!(
            min.y > -0.5,
            "feet should stay near the ground, got {}",
            min.y
        );

        // Original per-vertex material colours must reach the renderer.
        let distinct: std::collections::BTreeSet<[u8; 4]> = out
            .verts
            .iter()
            .map(|v| {
                [
                    (v.color.x * 255.0) as u8,
                    (v.color.y * 255.0) as u8,
                    (v.color.z * 255.0) as u8,
                    (v.color.w * 255.0) as u8,
                ]
            })
            .collect();
        assert!(
            distinct.len() > 10,
            "expected per-material colours, got {} distinct",
            distinct.len()
        );

        let mut later = crate::render::TexturedBatch::default();
        assert!(library.retarget_actor(
            &mut later,
            Vec3::ZERO,
            0.0,
            Vec4::ONE,
            0.5,
            &[("michael_walk", 1.0)],
        ));
        let moved = out
            .verts
            .iter()
            .zip(later.verts.iter())
            .filter(|(a, b)| (a.position - b.position).length() > 0.01)
            .count();
        assert!(
            moved > 100,
            "retargeted animation should move vertices, moved {moved}"
        );
    }

    // -- Ped state machine -------------------------------------------------

    /// Mixamo-named rig: 0 hips, 1 spine, 2 spine1, 3 arm, 4 leg, 5 foot.
    fn humanoid_skeleton() -> Skeleton {
        let mut skeleton = Skeleton::new();
        let hips = skeleton.add_root("mixamorig:Hips");
        let spine = skeleton.add_child("mixamorig:Spine", hips);
        let spine1 = skeleton.add_child("mixamorig:Spine1", spine);
        skeleton.add_child("mixamorig:LeftArm", spine1);
        let leg = skeleton.add_child("mixamorig:LeftUpLeg", hips);
        skeleton.add_child("mixamorig:LeftFoot", leg);
        skeleton
    }

    fn constant_clip(name: &str, bones: &[(usize, Vec3)]) -> AnimationClip {
        let mut clip = AnimationClip::new(name);
        for (bone, position) in bones {
            clip.add_channel(
                *bone,
                TransformTrack::new(AnimInterpolation::Step).with_translation_keys(vec![
                    Keyframe::new(0.0, *position),
                    Keyframe::new(1.0, *position),
                ]),
            );
        }
        clip
    }

    /// A one-second linear clip moving `bone` from zero to `end`.
    fn ramp_clip(name: &str, bone: usize, end: Vec3) -> AnimationClip {
        let mut clip = AnimationClip::new(name);
        clip.add_channel(
            bone,
            TransformTrack::new(AnimInterpolation::Linear).with_translation_keys(vec![
                Keyframe::new(0.0, Vec3::ZERO),
                Keyframe::new(1.0, end),
            ]),
        );
        clip
    }

    fn walk_and_run() -> Vec<AnimationClip> {
        vec![
            constant_clip("michael_walk", &[(0, Vec3::new(1.0, 0.0, 0.0))]),
            constant_clip("michael_sprint", &[(0, Vec3::new(2.0, 0.0, 0.0))]),
        ]
    }

    /// Holds `speed` long enough to clear the minimum dwell, then returns the
    /// locomotion state.
    fn settle(animator: &mut PedAnimator, speed: f32) -> &'static str {
        for _ in 0..12 {
            animator.update(1.0 / 60.0, &ped_parameters(speed, false, false));
        }
        animator.locomotion_state()
    }

    #[test]
    fn locomotion_state_follows_speed_thresholds() {
        let mut animator = PedAnimator::from_clips(walk_and_run(), &humanoid_skeleton());

        assert_eq!(settle(&mut animator, 0.0), "idle");
        assert_eq!(settle(&mut animator, WALK_SPEED_THRESHOLD - 0.01), "idle");
        // Strict comparisons: the threshold itself does not switch.
        assert_eq!(settle(&mut animator, WALK_SPEED_THRESHOLD), "idle");
        assert_eq!(settle(&mut animator, WALK_SPEED_THRESHOLD + 0.01), "walk");
        assert_eq!(settle(&mut animator, RUN_SPEED_THRESHOLD - 0.01), "walk");
        assert_eq!(settle(&mut animator, RUN_SPEED_THRESHOLD), "walk");
        assert_eq!(settle(&mut animator, RUN_SPEED_THRESHOLD + 0.01), "run");
        // Hysteresis: a run holds until the exit threshold, not the entry one.
        assert_eq!(settle(&mut animator, RUN_EXIT_SPEED + 0.1), "run");
        assert_eq!(settle(&mut animator, RUN_EXIT_SPEED), "run");
        assert_eq!(settle(&mut animator, RUN_EXIT_SPEED - 0.1), "walk");
        assert_eq!(settle(&mut animator, WALK_EXIT_SPEED + 0.01), "walk");
        assert_eq!(settle(&mut animator, WALK_EXIT_SPEED), "walk");
        assert_eq!(settle(&mut animator, WALK_EXIT_SPEED - 0.01), "idle");
        // Direct jumps resolve in one settled window.
        assert_eq!(settle(&mut animator, 8.0), "run");
        assert_eq!(settle(&mut animator, 0.0), "idle");
    }

    #[test]
    fn in_band_speed_jitter_holds_the_state() {
        let mut animator = PedAnimator::from_clips(walk_and_run(), &humanoid_skeleton());
        assert_eq!(settle(&mut animator, 0.3), "walk");
        for frame in 0..60 {
            let speed = if frame % 2 == 0 { 0.15 } else { 0.25 };
            animator.update(1.0 / 60.0, &ped_parameters(speed, false, false));
            assert_eq!(animator.locomotion_state(), "walk");
        }
    }

    #[test]
    fn wide_speed_oscillation_keeps_animating() {
        let mut animator = PedAnimator::from_clips(
            vec![
                constant_clip("michael_walk", &[(0, Vec3::ZERO)]),
                constant_clip("michael_sprint", &[(0, Vec3::new(10.0, 0.0, 0.0))]),
            ],
            &humanoid_skeleton(),
        );
        assert_eq!(settle(&mut animator, 8.0), "run");

        let mut samples = Vec::new();
        let mut switches = 0;
        let mut previous = animator.locomotion_state();
        for frame in 0..120 {
            let speed = if frame % 2 == 0 { 0.0 } else { 8.0 };
            let pose = animator.update(1.0 / 60.0, &ped_parameters(speed, false, false));
            samples.push(pose.locals[0].position.x);
            if animator.locomotion_state() != previous {
                switches += 1;
                previous = animator.locomotion_state();
            }
        }
        let min = samples.iter().copied().fold(f32::MAX, f32::min);
        let max = samples.iter().copied().fold(f32::MIN, f32::max);
        assert!(
            max - min > 1.0,
            "the pose must keep moving instead of freezing, range {min}..{max}"
        );
        assert!(
            switches <= 30,
            "the minimum dwell should limit switches, got {switches}"
        );
    }

    #[test]
    fn default_aim_mask_is_the_upper_body() {
        let skeleton = humanoid_skeleton();
        let clips = vec![
            constant_clip(
                "michael_walk",
                &[(0, Vec3::new(0.0, 0.0, 1.0)), (3, Vec3::new(1.0, 0.0, 0.0))],
            ),
            constant_clip(
                "trooper_stance",
                &[(0, Vec3::new(0.0, 5.0, 0.0)), (3, Vec3::new(0.0, 2.0, 0.0))],
            ),
        ];
        let mut animator = PedAnimator::from_clips(clips, &skeleton);
        for _ in 0..60 {
            animator.update(1.0 / 60.0, &ped_parameters(0.0, true, false));
        }
        let pose = animator.last_pose().expect("pose");
        assert_eq!(
            pose.locals[0].position,
            Vec3::new(0.0, 0.0, 1.0),
            "hips are outside the upper-body mask"
        );
        assert!(
            (pose.locals[3].position - Vec3::new(0.0, 2.0, 0.0)).length() < 1.0e-3,
            "the arm takes the aim pose, got {:?}",
            pose.locals[3].position
        );
    }

    #[test]
    fn upper_body_mask_matches_both_name_families() {
        for prefix in ["mixamorig:", "SKEL_"] {
            let mut skeleton = Skeleton::new();
            let hips = skeleton.add_root(format!("{prefix}Hips"));
            let spine = skeleton.add_child(format!("{prefix}Spine0"), hips);
            let spine1 = skeleton.add_child(format!("{prefix}Spine1"), spine);
            let foot = skeleton.add_child(format!("{prefix}LeftFoot"), hips);
            let mask = BoneMask::upper_body(&skeleton);
            assert!(mask.weight(spine) >= 0.5, "{prefix}: spine seam");
            assert_eq!(mask.weight(spine1), 1.0, "{prefix}: spine child");
            assert_eq!(mask.weight(foot), 0.0, "{prefix}: foot stays lower");
        }
    }

    #[test]
    fn aim_layer_is_confined_to_the_bone_mask() {
        let clips = vec![
            constant_clip("michael_walk", &[(0, Vec3::new(1.0, 0.0, 0.0))]),
            constant_clip(
                "trooper_stance",
                &[
                    (0, Vec3::new(9.0, 0.0, 0.0)),
                    (1, Vec3::new(0.0, 2.0, 0.0)),
                    (2, Vec3::new(0.0, 3.0, 0.0)),
                ],
            ),
        ];
        let mut mask = BlendMask::filled(3, 0.0);
        mask.set_weight(1, 1.0);
        mask.set_weight(2, 0.5);
        let mut animator = PedAnimator::from_clips(clips, &humanoid_skeleton())
            .with_upper_mask(mask);

        for _ in 0..60 {
            animator.update(1.0 / 60.0, &ped_parameters(0.0, true, false));
        }
        let pose = animator.last_pose().expect("pose").clone();
        assert!(animator.aim_weight() > 0.999);
        assert_eq!(
            pose.locals[0].position,
            Vec3::new(1.0, 0.0, 0.0),
            "hips stay on the locomotion layer"
        );
        assert!(
            (pose.locals[1].position - Vec3::new(0.0, 2.0, 0.0)).length() < 1.0e-3,
            "fully masked bone takes the aim pose, got {:?}",
            pose.locals[1].position
        );
        assert!(
            (pose.locals[2].position - Vec3::new(0.0, 1.5, 0.0)).length() < 1.0e-3,
            "half mask lands halfway, got {:?}",
            pose.locals[2].position
        );

        // Releasing aim fades the layer back out.
        for _ in 0..60 {
            animator.update(1.0 / 60.0, &ped_parameters(0.0, false, false));
        }
        let relaxed = animator.last_pose().expect("pose").clone();
        assert!(animator.aim_weight() < 1.0e-3);
        assert!(relaxed.locals[1].position.length() < 1.0e-3);
    }

    #[test]
    fn bind_pose_channels_do_not_count_as_authored() {
        let skeleton = humanoid_skeleton();
        let mut aim = AnimationClip::new("trooper_stance");
        // Bone 2 really animates.
        aim.add_channel(
            2,
            TransformTrack::new(AnimInterpolation::Step)
                .with_translation_keys(vec![Keyframe::new(0.0, Vec3::new(0.0, 2.0, 0.0))]),
        );
        // Bone 3 has a channel that only holds the bind pose (identity).
        aim.add_channel(
            3,
            TransformTrack::new(AnimInterpolation::Step).with_translation_keys(vec![
                Keyframe::new(0.0, Vec3::ZERO),
                Keyframe::new(1.0, Vec3::ZERO),
            ]),
        );
        let clips = vec![
            constant_clip("michael_walk", &[(3, Vec3::new(0.0, 0.0, 4.0))]),
            aim,
        ];
        let mut animator = PedAnimator::from_clips(clips, &skeleton);
        for _ in 0..60 {
            animator.update(1.0 / 60.0, &ped_parameters(0.0, true, false));
        }
        let pose = animator.last_pose().expect("pose");
        assert!((pose.locals[2].position - Vec3::new(0.0, 2.0, 0.0)).length() < 1.0e-3);
        assert_eq!(
            pose.locals[3].position,
            Vec3::new(0.0, 0.0, 4.0),
            "a bind-pose channel is not authored"
        );
    }

    #[test]
    fn state_switch_cross_fades_without_a_pop() {
        let mut animator = PedAnimator::from_clips(
            vec![
                constant_clip("michael_walk", &[(0, Vec3::ZERO)]),
                constant_clip("michael_sprint", &[(0, Vec3::new(10.0, 0.0, 0.0))]),
            ],
            &humanoid_skeleton(),
        );
        for _ in 0..12 {
            animator.update(1.0 / 60.0, &ped_parameters(0.0, false, false));
        }
        let before = animator.last_pose().expect("pose").locals[0].position;
        let switched = animator.update(1.0 / 60.0, &ped_parameters(8.0, false, false));
        assert_eq!(animator.locomotion_state(), "run");
        assert!(
            (switched.locals[0].position - before).length() < 1.0e-5,
            "the switch frame must keep the previous pose"
        );

        let mut previous = switched.locals[0].position.x;
        let mut advanced = 0;
        for _ in 0..30 {
            let pose = animator.update(1.0 / 60.0, &ped_parameters(8.0, false, false));
            let x = pose.locals[0].position.x;
            assert!(
                x >= previous - 1.0e-5,
                "the fade must not reverse: {previous} -> {x}"
            );
            if x > previous + 1.0e-4 {
                advanced += 1;
            }
            previous = x;
        }
        assert!(advanced > 0, "the fade must progress");
        assert!(
            (previous - 10.0).abs() < 1.0e-4,
            "the fade must converge on the target, got {previous}"
        );
    }

    #[test]
    fn aim_fire_state_tracks_the_shooting_flag() {
        let mut animator = PedAnimator::from_clips(
            vec![
                constant_clip("michael_walk", &[(0, Vec3::ZERO)]),
                constant_clip("trooper_stance", &[(1, Vec3::new(0.0, 1.0, 0.0))]),
                constant_clip("trevor_combat", &[(1, Vec3::new(0.0, 2.0, 0.0))]),
            ],
            &humanoid_skeleton(),
        );
        for _ in 0..12 {
            animator.update(1.0 / 60.0, &ped_parameters(0.0, true, false));
        }
        assert_eq!(animator.upper_state(), "aim");
        for _ in 0..12 {
            animator.update(1.0 / 60.0, &ped_parameters(0.0, true, true));
        }
        assert_eq!(animator.upper_state(), "fire");
        for _ in 0..12 {
            animator.update(1.0 / 60.0, &ped_parameters(0.0, true, false));
        }
        assert_eq!(animator.upper_state(), "aim");
    }

    #[test]
    fn hip_fire_raises_the_aim_layer() {
        let mut animator = PedAnimator::from_clips(
            vec![
                constant_clip("michael_walk", &[(0, Vec3::ZERO)]),
                constant_clip("trooper_stance", &[(1, Vec3::new(0.0, 1.0, 0.0))]),
                constant_clip("trevor_combat", &[(1, Vec3::new(0.0, 2.0, 0.0))]),
            ],
            &humanoid_skeleton(),
        );
        // Hip fire (no aim button) must still raise the layer.
        for _ in 0..60 {
            animator.update(1.0 / 60.0, &ped_parameters(0.0, false, true));
        }
        assert!(animator.aim_weight() > 0.99);
        assert_eq!(animator.upper_state(), "fire");
        // Releasing the trigger lowers it again.
        for _ in 0..60 {
            animator.update(1.0 / 60.0, &ped_parameters(0.0, false, false));
        }
        assert!(animator.aim_weight() < 0.01);
    }

    /// A production `build_clip` channel set: every bone carries bind-pose
    /// constant tracks for all three components, and only the arm is really
    /// keyed. Authorship is per component, so the aim layer must take the arm's
    /// rotation while the arm's translation stays on the locomotion layer.
    #[test]
    fn aim_overrides_only_the_components_its_clip_keys() {
        let skeleton = humanoid_skeleton();
        let seed_bind_tracks = |clip: &mut AnimationClip| {
            for bone in 0..skeleton.len() {
                clip.add_channel(
                    bone,
                    TransformTrack::new(AnimInterpolation::Step)
                        .with_translation_keys(vec![Keyframe::new(0.0, Vec3::ZERO)])
                        .with_rotation_keys(vec![Keyframe::new(0.0, Quat::IDENTITY)]),
                );
            }
        };
        // Built from the axis angle rather than decimal literals, so the
        // quaternions are exactly the unit rotations they claim to be.
        let (sin_z, cos_z) = std::f32::consts::FRAC_PI_8.sin_cos();
        let locomotion_rotation = Quat::new(0.0, 0.0, sin_z, cos_z);
        let (sin_y, cos_y) = std::f32::consts::FRAC_PI_4.sin_cos();
        let aim_rotation = Quat::new(0.0, sin_y, 0.0, cos_y);

        // Locomotion keys the spine rotation and translates the arm.
        let mut walk = AnimationClip::new(PED_CLIP_WALK);
        seed_bind_tracks(&mut walk);
        walk.add_channel(
            1,
            TransformTrack::new(AnimInterpolation::Step)
                .with_rotation_keys(vec![Keyframe::new(0.0, locomotion_rotation)]),
        );
        walk.add_channel(
            3,
            TransformTrack::new(AnimInterpolation::Step)
                .with_translation_keys(vec![Keyframe::new(0.0, Vec3::new(0.0, 0.0, 5.0))]),
        );

        // The aim clip channels every bone, but only rotates the arm.
        let mut aim = AnimationClip::new(PED_CLIP_AIM);
        seed_bind_tracks(&mut aim);
        aim.add_channel(
            3,
            TransformTrack::new(AnimInterpolation::Step)
                .with_rotation_keys(vec![Keyframe::new(0.0, aim_rotation)]),
        );

        let mut animator = PedAnimator::from_clips(vec![walk, aim], &skeleton);
        for _ in 0..60 {
            animator.update(1.0 / 60.0, &ped_parameters(0.5, true, false));
        }
        assert!(animator.aim_weight() > 0.99);
        let pose = animator.last_pose().expect("pose").clone();

        assert!(
            (pose.locals[3].position - Vec3::new(0.0, 0.0, 5.0)).length() < 1.0e-4,
            "a bind-pose translation channel must not override the arm, got {:?}",
            pose.locals[3].position
        );
        assert!(
            (1.0 - pose.locals[3].rotation.dot(&aim_rotation).abs()) < 1.0e-4,
            "an authored rotation must take the aim pose, got {:?}",
            pose.locals[3].rotation
        );
        assert!(
            (1.0 - pose.locals[1].rotation.dot(&locomotion_rotation).abs()) < 1.0e-4,
            "an unauthored bone inside the mask keeps the locomotion pose, got {:?}",
            pose.locals[1].rotation
        );
    }

    /// [`MAX_FRAME_DT`] bounds one step, so a hitch cannot snap the aim layer in:
    /// the ease stays at `1 - exp(-rate * 0.1)` whatever the caller passes.
    #[test]
    fn aim_ease_is_bounded_by_the_frame_clamp() {
        let clips = || {
            vec![
                constant_clip(PED_CLIP_WALK, &[(0, Vec3::ZERO)]),
                constant_clip(PED_CLIP_AIM, &[(3, Vec3::new(0.0, 2.0, 0.0))]),
            ]
        };
        let eased = 1.0 - (-AIM_BLEND_RATE * MAX_FRAME_DT).exp();

        let mut one_frame = PedAnimator::from_clips(clips(), &humanoid_skeleton());
        one_frame.update(MAX_FRAME_DT, &ped_parameters(0.0, true, false));
        assert!(
            (one_frame.aim_weight() - eased).abs() < 1.0e-3,
            "a 0.1 s step eases {eased}, got {}",
            one_frame.aim_weight()
        );

        // A one-second hitch must not advance the layer further than the clamp.
        let mut hitch = PedAnimator::from_clips(clips(), &humanoid_skeleton());
        hitch.update(1.0, &ped_parameters(0.0, true, false));
        assert!(
            (hitch.aim_weight() - eased).abs() < 1.0e-3,
            "a hitch is clamped to MAX_FRAME_DT, got {}",
            hitch.aim_weight()
        );
        let pose = hitch.last_pose().expect("pose").clone();
        assert!(
            pose.locals[3].position.y < 2.0 * eased + 1.0e-3,
            "the composite follows the eased weight, got {:?}",
            pose.locals[3].position
        );
    }

    /// The upper layer fades on its own, so an aim<->fire switch must not stall
    /// or rewind the locomotion layer underneath it.
    #[test]
    fn an_upper_layer_switch_does_not_stall_the_locomotion_layer() {
        // A long ramp, so the locomotion clock cannot wrap inside the window
        // and every frame must advance the leg.
        let mut walk = AnimationClip::new(PED_CLIP_WALK);
        walk.add_channel(
            4,
            TransformTrack::new(AnimInterpolation::Linear).with_translation_keys(vec![
                Keyframe::new(0.0, Vec3::ZERO),
                Keyframe::new(20.0, Vec3::new(200.0, 0.0, 0.0)),
            ]),
        );
        let mut animator = PedAnimator::from_clips(
            vec![
                walk,
                constant_clip(PED_CLIP_AIM, &[(3, Vec3::new(0.0, 1.0, 0.0))]),
                constant_clip(PED_CLIP_FIRE, &[(3, Vec3::new(0.0, 2.0, 0.0))]),
            ],
            &humanoid_skeleton(),
        );
        for _ in 0..30 {
            animator.update(1.0 / 60.0, &ped_parameters(0.5, true, false));
        }
        assert_eq!(animator.locomotion_state(), "walk");

        let mut previous = animator.last_pose().expect("pose").locals[4].position.x;
        // 200 units over a 20 s clip is 10 units/s, so one 1/60 s step moves
        // the leg 0.1667 and the whole window must move the leg 10.
        let step = 10.0 / 60.0;
        let start = previous;
        let mut switched_upper = false;
        for frame in 0..60 {
            // Trigger held from frame 10 on: the upper layer switches under a
            // walking locomotion layer.
            let shooting = frame >= 10;
            animator.update(1.0 / 60.0, &ped_parameters(0.5, true, shooting));
            switched_upper |= animator.upper_state() == "fire";
            let x = animator.last_pose().expect("pose").locals[4].position.x;
            let advanced = x - previous;
            assert!(
                advanced >= step * 0.9,
                "the locomotion layer stalled at frame {frame}: advanced {advanced}, \
                 expected {step}"
            );
            previous = x;
        }
        assert!(switched_upper, "the upper layer must reach its fire state");
        assert!(
            previous - start > 9.9,
            "the leg must keep advancing at full rate, moved {}",
            previous - start
        );
    }

    #[test]
    fn missing_clips_fall_back_explicitly() {
        let animator = PedAnimator::from_clips(
            vec![constant_clip("michael_walk", &[(0, Vec3::new(1.0, 0.0, 0.0))])],
            &humanoid_skeleton(),
        );
        assert_eq!(animator.clip_name_for_state("idle"), Some("michael_walk"));
        assert_eq!(animator.clip_name_for_state("run"), Some("michael_walk"));
        assert_eq!(animator.clip_name_for_state("aim"), Some("michael_walk"));
        assert_eq!(animator.clip_name_for_state("fire"), Some("michael_walk"));
        assert_eq!(animator.clip_name_for_state("bogus"), None);
        assert_eq!(animator.missing_required_clips().len(), 4);

        // An idle-only bank binds walk to the idle clip instead of clips[0].
        let idle_only = PedAnimator::from_clips(
            vec![constant_clip("michael_idle", &[(0, Vec3::ZERO)])],
            &humanoid_skeleton(),
        );
        assert_eq!(idle_only.clip_name_for_state("walk"), Some("michael_idle"));

        // Generically named clips bind every state to the first one and are
        // reported as missing.
        let generic = PedAnimator::from_clips(
            vec![constant_clip("some_clip", &[(0, Vec3::ZERO)])],
            &humanoid_skeleton(),
        );
        assert_eq!(generic.clip_name_for_state("run"), Some("some_clip"));
        assert_eq!(generic.missing_required_clips().len(), 5);

        let mut empty = PedAnimator::from_clips(Vec::new(), &humanoid_skeleton());
        assert!(empty.is_empty());
        let pose = empty.update(0.1, &ped_parameters(5.0, true, true));
        assert_eq!(pose.locals.len(), humanoid_skeleton().len());
        assert!(pose
            .locals
            .iter()
            .all(|local| *local == Transform::identity()));
    }

    #[test]
    fn idle_without_an_idle_clip_holds_its_fallback() {
        let mut animator = PedAnimator::from_clips(
            vec![ramp_clip("michael_walk", 0, Vec3::new(1.0, 0.0, 0.0))],
            &humanoid_skeleton(),
        );
        let first = animator.update(0.1, &ped_parameters(0.0, false, false));
        let second = animator.update(0.1, &ped_parameters(0.0, false, false));
        assert_eq!(
            first.locals[0].position, second.locals[0].position,
            "idle must not march through the walk cycle"
        );
        // The held frame is the walk loop's average stance - a uniform ramp
        // averages to 15/32 over the sixteen phase samples - not frame 0.
        assert!(
            (first.locals[0].position.x - 15.0 / 32.0).abs() < 1.0e-3,
            "idle holds {}, expected the loop average",
            first.locals[0].position.x
        );

        // With a real idle clip the idle clock runs.
        let mut with_idle = PedAnimator::from_clips(
            vec![
                ramp_clip("michael_idle", 0, Vec3::new(1.0, 0.0, 0.0)),
                ramp_clip("michael_walk", 0, Vec3::new(1.0, 0.0, 0.0)),
            ],
            &humanoid_skeleton(),
        );
        let a = with_idle.update(0.1, &ped_parameters(0.0, false, false));
        let b = with_idle.update(0.1, &ped_parameters(0.0, false, false));
        assert!((a.locals[0].position - b.locals[0].position).length() > 1.0e-4);
    }

    #[test]
    fn idle_selection_holds_the_neutral_stance_until_walk() {
        let mut animator = PedAnimator::from_clips(
            vec![ramp_clip("michael_walk", 0, Vec3::new(1.0, 0.0, 0.0))],
            &humanoid_skeleton(),
        );
        // Stationary: one neutral stance, held frame after frame.
        let idle = animator.update(1.0 / 60.0, &ped_parameters(0.0, false, false));
        for _ in 0..30 {
            animator.update(1.0 / 60.0, &ped_parameters(0.0, false, false));
        }
        assert_eq!(animator.locomotion_state(), "idle");
        assert_eq!(
            animator.last_pose().expect("pose").locals[0].position,
            idle.locals[0].position
        );

        // The entry threshold is strict: exactly 0.2 still holds idle...
        for _ in 0..12 {
            animator.update(
                1.0 / 60.0,
                &ped_parameters(WALK_SPEED_THRESHOLD, false, false),
            );
        }
        assert_eq!(animator.locomotion_state(), "idle");
        // ...and just above it the walk cycle advances.
        let before = animator.last_pose().expect("pose").locals[0].position;
        let mut advanced = false;
        for _ in 0..12 {
            let pose = animator.update(
                1.0 / 60.0,
                &ped_parameters(WALK_SPEED_THRESHOLD + 0.01, false, false),
            );
            advanced |= (pose.locals[0].position - before).length() > 1.0e-4;
        }
        assert_eq!(animator.locomotion_state(), "walk");
        assert!(advanced, "walk must advance once above the threshold");

        // Hysteresis: inside the band walk holds until the exit value.
        for _ in 0..12 {
            animator.update(1.0 / 60.0, &ped_parameters(0.15, false, false));
        }
        assert_eq!(animator.locomotion_state(), "walk");
        for _ in 0..12 {
            animator.update(
                1.0 / 60.0,
                &ped_parameters(WALK_EXIT_SPEED - 0.01, false, false),
            );
        }
        assert_eq!(animator.locomotion_state(), "idle");
    }

    #[test]
    fn a_machine_pose_bakes_into_a_constant_replayable_clip() {
        let Some(mut model) = load_local() else { return };
        let mut animator = PedAnimator::from_model(&model);
        let pose = animator.update(1.0 / 60.0, &ped_parameters(0.0, true, false));
        assert!(
            pose.locals
                .iter()
                .any(|local| *local != Transform::identity()),
            "the aim layer should pose at least one bone"
        );

        let clip = pose_as_clip("__machine", &pose);
        assert_eq!(
            clip.channel_count(),
            pose.locals.len(),
            "every bone must be baked"
        );
        model.clips.insert("__machine".to_string(), clip);

        // The weight-based playback path (what the retarget bridge feeds)
        // reproduces the machine pose exactly.
        let mut out = MeshBuf::new();
        assert!(model.append_blended(
            &mut out,
            Vec3::ZERO,
            0.0,
            Vec4::ONE,
            0.25,
            &[("__machine", 1.0)]
        ));
        let played = model.scratch_locals.clone();
        for (bone, (got, want)) in played.iter().zip(pose.locals.iter()).enumerate() {
            assert!(transform_close(got, want, 1.0e-6), "bone {bone} did not replay");
        }

        // A constant clip: a different playback time is the same pose.
        let mut later = MeshBuf::new();
        assert!(model.append_blended(
            &mut later,
            Vec3::ZERO,
            0.0,
            Vec4::ONE,
            0.9,
            &[("__machine", 1.0)]
        ));
        for (bone, (a, b)) in model.scratch_locals.iter().zip(played.iter()).enumerate() {
            assert!(transform_close(a, b, 1.0e-6), "bone {bone} changed with time");
        }
    }

    #[test]
    fn ped_parameters_track_input_and_speed() {
        let input = PlayerInput {
            aim: true,
            shoot: true,
            ..PlayerInput::default()
        };
        let params = ped_parameters_from_input(&input, 3.5);
        assert_eq!(params.get("speed"), 3.5);
        assert!(params.flag("aiming"));
        assert!(params.flag("shooting"));

        assert_eq!(ped_parameters(f32::NAN, false, false).get("speed"), 0.0);
        assert_eq!(ped_parameters(-3.0, false, false).get("speed"), 0.0);
        assert_eq!(
            ped_parameters(f32::NEG_INFINITY, false, false).get("speed"),
            0.0
        );
        assert_eq!(
            ped_parameters(f32::INFINITY, false, false).get("speed"),
            f32::MAX,
            "+inf must still select the run state"
        );
    }

    #[test]
    fn raw_parameter_sets_are_sanitised() {
        let mut animator = PedAnimator::from_clips(walk_and_run(), &humanoid_skeleton());
        assert_eq!(settle(&mut animator, 8.0), "run");
        // A raw NaN speed must behave like zero, not hold the run forever.
        for _ in 0..12 {
            animator.update(1.0 / 60.0, &ParameterSet::from_pairs([("speed", f32::NAN)]));
        }
        assert_eq!(animator.locomotion_state(), "idle");
        // A raw NaN flag must not enable the aim layer.
        for _ in 0..12 {
            animator.update(
                1.0 / 60.0,
                &ParameterSet::from_pairs([("speed", 0.0), ("aiming", f32::NAN)]),
            );
        }
        assert_eq!(animator.aim_weight(), 0.0);
    }

    #[test]
    fn playback_clock_wraps_to_one_loop() {
        let clips = vec![ramp_clip("michael_walk", 0, Vec3::new(1.0, 0.0, 0.0))];
        let mut machine = StateMachine::new(&clips, 1);
        machine.add_state(MachineState::new("walk", 0));
        let mut playback = LayerPlayback::default();
        let mut events = Vec::new();
        // 100 s into a 1 s loop: the stored clock must stay inside one loop.
        advance_layer(
            "locomotion",
            &mut machine,
            &clips,
            &mut playback,
            LAYER_FADE,
            100.0,
            &ParameterSet::new(),
            &mut events,
        );
        assert!(
            playback.time < 1.0,
            "the clock must wrap, got {}",
            playback.time
        );
    }

    /// A hostile step must never leave the persisted clock NaN/infinite: the
    /// next frame wraps it with `rem_euclid` and would stay NaN forever. An
    /// infinite clip speed has no usable loop period either.
    #[test]
    fn playback_clock_stays_finite_under_hostile_steps() {
        let clips = vec![ramp_clip("michael_walk", 0, Vec3::new(1.0, 0.0, 0.0))];
        let mut machine = StateMachine::new(&clips, 1);
        machine.add_state(MachineState::new("walk", 0));
        let mut playback = LayerPlayback::default();
        let mut events = Vec::new();
        for dt in [
            f32::INFINITY,
            f32::NEG_INFINITY,
            f32::NAN,
            f32::MAX,
            f32::MAX,
            -1.0,
            1.0 / 60.0,
        ] {
            advance_layer(
                "locomotion",
                &mut machine,
                &clips,
                &mut playback,
                LAYER_FADE,
                dt,
                &ParameterSet::new(),
                &mut events,
            );
            assert!(
                playback.time.is_finite() && playback.time >= 0.0,
                "dt {dt} left the clock at {}",
                playback.time
            );
        }

        // A clock restored from a hostile save is the same hazard.
        playback.time = f32::INFINITY;
        advance_layer(
            "locomotion",
            &mut machine,
            &clips,
            &mut playback,
            LAYER_FADE,
            1.0 / 60.0,
            &ParameterSet::new(),
            &mut events,
        );
        assert!(
            playback.time.is_finite(),
            "a poisoned persisted clock must recover, got {}",
            playback.time
        );

        let mut fast = clips;
        fast[0].speed = f32::INFINITY;
        let mut machine = StateMachine::new(&fast, 1);
        machine.add_state(MachineState::new("walk", 0));
        assert_eq!(
            loop_period(&machine, &fast, 0),
            None,
            "an infinite speed has no finite loop period"
        );
    }

    #[test]
    fn events_fire_once_per_entry_across_rebuilt_machines() {
        let clips = vec![ramp_clip("walk", 0, Vec3::new(1.0, 0.0, 0.0))];
        let mut machine = StateMachine::new(&clips, 1);
        machine.add_state(MachineState::new("walk", 0).with_event("footstep", 0.5));
        let mut playback = LayerPlayback::default();
        let mut events = Vec::new();
        let params = ParameterSet::new();

        advance_layer(
            "locomotion",
            &mut machine,
            &clips,
            &mut playback,
            LAYER_FADE,
            0.4,
            &params,
            &mut events,
        );
        assert!(events.is_empty(), "event not reached yet");
        advance_layer(
            "locomotion",
            &mut machine,
            &clips,
            &mut playback,
            LAYER_FADE,
            0.4,
            &params,
            &mut events,
        );
        assert_eq!(events.len(), 1, "event fires once");
        assert_eq!(events[0].event, "footstep");
        advance_layer(
            "locomotion",
            &mut machine,
            &clips,
            &mut playback,
            LAYER_FADE,
            0.4,
            &params,
            &mut events,
        );
        assert_eq!(events.len(), 1, "the rebuilt machine must not double-fire");
    }

    /// Reference path for the persistence regression: every frame builds
    /// fresh machines and steps them through the same `step_layers`.
    struct RebuiltPed {
        locomotion: LayerPlayback,
        upper: LayerPlayback,
        aim_weight: f32,
        events: Vec<PedEvent>,
    }

    impl RebuiltPed {
        fn new() -> Self {
            Self {
                locomotion: LayerPlayback::default(),
                upper: LayerPlayback::default(),
                aim_weight: 0.0,
                events: Vec::new(),
            }
        }

        fn step(
            &mut self,
            animator: &PedAnimator,
            clips: &[AnimationClip],
            dt: f32,
            params: &ParameterSet,
        ) -> Pose {
            let mut locomotion_machine =
                locomotion_machine(clips, &animator.clip_set, animator.bone_count);
            let mut upper_machine =
                upper_machine(clips, &animator.clip_set, animator.bone_count);
            step_layers(
                clips,
                &animator.upper_mask,
                &animator.authored,
                &mut locomotion_machine,
                &mut upper_machine,
                &mut self.locomotion,
                &mut self.upper,
                &mut self.aim_weight,
                animator.fade_duration,
                dt,
                params,
                &mut self.events,
                animator.idle_pose.as_ref(),
            )
        }
    }

    #[test]
    fn persisted_layer_machines_match_rebuilt_ones_over_a_parameter_sequence() {
        let mut clips = vec![
            ramp_clip("michael_walk", 0, Vec3::new(1.0, 0.0, 0.0)),
            ramp_clip("michael_sprint", 0, Vec3::new(2.0, 0.0, 0.0)),
            ramp_clip("trooper_stance", 1, Vec3::new(0.0, 1.0, 0.0)),
            ramp_clip("trevor_combat", 1, Vec3::new(0.0, 2.0, 0.0)),
        ];
        for clip in &mut clips {
            clip.wrap_mode = WrapMode::Loop;
        }
        let skeleton = humanoid_skeleton();
        let mut persisted = PedAnimator::from_clips(clips.clone(), &skeleton);
        let mut rebuilt = RebuiltPed::new();
        let dt = 1.0 / 60.0;

        for frame in 0..240 {
            // Sweep every locomotion band (including hysteresis exits) while
            // toggling aim and fire at unrelated periods.
            let speed = match (frame / 10) % 6 {
                0 => 0.0,
                1 => 0.3,
                2 => 8.0,
                3 => 0.05,
                4 => 4.2,
                _ => 1.5,
            };
            let aiming = (frame / 17) % 2 == 0;
            let shooting = (frame / 7) % 3 == 0;
            let params = ped_parameters(speed, aiming, shooting);

            let got = persisted.update(dt, &params);
            let got_events = persisted.take_events();
            let expected = rebuilt.step(&persisted, &clips, dt, &params);
            let expected_events = std::mem::take(&mut rebuilt.events);

            assert_eq!(got.locals, expected.locals, "pose diverged at frame {frame}");
            assert_eq!(
                got.morphs, expected.morphs,
                "morphs diverged at frame {frame}"
            );
            assert_eq!(got_events, expected_events, "events diverged at frame {frame}");
            assert_eq!(
                persisted.aim_weight(),
                rebuilt.aim_weight,
                "aim weight diverged at frame {frame}"
            );
            assert_eq!(
                persisted.locomotion_state(),
                LOCOMOTION_STATES
                    .get(rebuilt.locomotion.state)
                    .copied()
                    .unwrap_or("idle"),
                "locomotion state diverged at frame {frame}"
            );
            assert_eq!(
                persisted.upper_state(),
                AIM_STATES.get(rebuilt.upper.state).copied().unwrap_or("aim"),
                "aim state diverged at frame {frame}"
            );
        }
    }

    #[test]
    fn persisted_machine_replay_matches_a_rebuilt_machine_for_events() {
        let clips = vec![ramp_clip("walk", 0, Vec3::new(1.0, 0.0, 0.0))];
        let build = || {
            let mut machine = StateMachine::new(&clips, 1);
            let walk = machine.add_state(MachineState::new("walk", 0).with_event("footstep", 0.5));
            machine = machine.with_initial_state(walk);
            machine.add_transition(
                Transition::new(walk, walk).with_condition(Condition::flag("restart")),
            );
            machine
        };
        let mut persisted = build();
        let mut persisted_playback = LayerPlayback::default();
        let mut persisted_events = Vec::new();
        let mut rebuilt_playback = LayerPlayback::default();
        let mut rebuilt_events = Vec::new();
        let dt = 1.0 / 60.0;

        for frame in 0..180 {
            let params = if frame % 40 == 0 {
                ParameterSet::from_pairs([("restart", 1.0)])
            } else {
                ParameterSet::new()
            };
            let a = advance_layer(
                "locomotion",
                &mut persisted,
                &clips,
                &mut persisted_playback,
                LAYER_FADE,
                dt,
                &params,
                &mut persisted_events,
            );
            let mut rebuilt = build();
            let b = advance_layer(
                "locomotion",
                &mut rebuilt,
                &clips,
                &mut rebuilt_playback,
                LAYER_FADE,
                dt,
                &params,
                &mut rebuilt_events,
            );
            assert_eq!(a.pose.locals, b.pose.locals, "pose diverged at frame {frame}");
            assert_eq!(
                persisted_events, rebuilt_events,
                "events diverged at frame {frame}"
            );
            persisted_events.clear();
            rebuilt_events.clear();
        }
    }

    #[test]
    fn interrupted_fade_does_not_step_toward_the_abandoned_state() {
        let clips = vec![
            ramp_clip("aim", 0, Vec3::new(1.0, 0.0, 0.0)),
            ramp_clip("fire", 0, Vec3::new(2.0, 0.0, 0.0)),
        ];
        let mut machine = StateMachine::new(&clips, 1);
        let aim = machine.add_state(MachineState::new("aim", 0));
        let fire = machine.add_state(MachineState::new("fire", 1));
        machine.add_transition(
            Transition::new(aim, fire)
                .with_duration(LAYER_FADE)
                .with_condition(Condition::flag("shooting")),
        );
        machine.add_transition(
            Transition::new(fire, aim)
                .with_duration(LAYER_FADE)
                .with_condition(Condition::not_flag("shooting")),
        );
        machine = machine.with_initial_state(aim);

        let mut playback = LayerPlayback::default();
        let mut events = Vec::new();
        let shooting = ParameterSet::from_pairs([("shooting", 1.0)]);
        let relaxed = ParameterSet::new();
        let dt = 1.0 / 60.0;

        // Long enough in `aim` to clear the dwell, then mid-fade into `fire`.
        for _ in 0..(MIN_STATE_DWELL / dt).ceil() as usize {
            advance_layer(
                "aim",
                &mut machine,
                &clips,
                &mut playback,
                LAYER_FADE,
                dt,
                &relaxed,
                &mut events,
            );
        }
        let mut last = 0.0;
        for _ in 0..6 {
            last = advance_layer(
                "aim",
                &mut machine,
                &clips,
                &mut playback,
                LAYER_FADE,
                dt,
                &shooting,
                &mut events,
            )
            .pose
            .locals[0]
            .position
            .x;
        }

        // Flip back mid-fade: the first frame must hold, not step toward the
        // fire pose it is abandoning.
        let flipped = advance_layer(
            "aim",
            &mut machine,
            &clips,
            &mut playback,
            LAYER_FADE,
            dt,
            &relaxed,
            &mut events,
        )
        .pose
        .locals[0]
        .position
        .x;
        assert!(
            (flipped - last).abs() <= 1.0e-6,
            "interrupted fade stepped away from the shown pose: {last} -> {flipped}"
        );

        // The fade then resumes toward the aim state instead of reversing.
        // Strict, direction-aware progress: a second held frame or a step the
        // wrong way must fail, not just a step past the aim pose.
        let next = advance_layer(
            "aim",
            &mut machine,
            &clips,
            &mut playback,
            LAYER_FADE,
            dt,
            &relaxed,
            &mut events,
        )
        .pose
        .locals[0]
        .position
        .x;
        let aim_next = clips[0].sample(playback.time, 1).locals[0].position.x;
        assert!(
            (next - flipped).abs() > 1.0e-3
                && (next - flipped).signum() == (aim_next - flipped).signum(),
            "the fade should make strict progress toward aim ({aim_next}): {flipped} -> {next}"
        );

        // Drive the fade to completion: it must land on the aim state.
        let mut settled = next;
        for _ in 0..20 {
            settled = advance_layer(
                "aim",
                &mut machine,
                &clips,
                &mut playback,
                LAYER_FADE,
                dt,
                &relaxed,
                &mut events,
            )
            .pose
            .locals[0]
            .position
            .x;
        }
        let aim_now = clips[0].sample(playback.time, 1).locals[0].position.x;
        assert!(
            (settled - aim_now).abs() <= 1.0e-5,
            "the fade must complete on the aim pose {aim_now}, got {settled}"
        );
    }

    #[test]
    fn wrappers_reject_a_mismatched_animator_before_stepping() {
        let mut model = tiny_model(); // one bone
        let mut animator = PedAnimator::from_clips(walk_and_run(), &humanoid_skeleton()); // six
        let aim_before = animator.aim_weight();
        let mut out = MeshBuf::new();
        assert!(!model.append_state_machine(
            &mut out,
            Vec3::ZERO,
            0.0,
            Vec4::ONE,
            &mut animator,
            0.5,
            &ped_parameters(0.0, true, false),
        ));
        assert!(out.verts.is_empty());
        assert_eq!(
            animator.aim_weight(),
            aim_before,
            "a rejected call must not consume a frame"
        );
    }

    #[test]
    fn from_model_confines_aim_to_the_upper_body() {
        let Some(model) = load_local() else { return };
        let animator = PedAnimator::from_model(&model);
        assert_eq!(animator.bone_count(), model.bone_count());
        assert_eq!(animator.clip_count(), model.clips.len());
        assert!(animator.clip_name_for_state("walk").is_some());
    }

    /// Appends `bytes` to `bin` on a four-byte boundary, returning
    /// `(byte_offset, byte_length)` for the matching bufferView.
    fn push_bytes(bin: &mut Vec<u8>, bytes: &[u8]) -> (usize, usize) {
        while !bin.len().is_multiple_of(4) {
            bin.push(0);
        }
        let start = bin.len();
        bin.extend_from_slice(bytes);
        (start, bytes.len())
    }

    fn f32_bytes(values: &[f32]) -> Vec<u8> {
        values
            .iter()
            .flat_map(|value| value.to_le_bytes())
            .collect()
    }

    fn u16_bytes(values: &[u16]) -> Vec<u8> {
        values
            .iter()
            .flat_map(|value| value.to_le_bytes())
            .collect()
    }

    /// Wraps a JSON payload and a BIN payload in a GLB container, padding the
    /// JSON chunk with spaces and the BIN chunk with zeros as the spec asks.
    fn glb_container(json: &[u8], bin: &[u8]) -> Vec<u8> {
        let mut body = Vec::new();
        for (chunk_type, payload, pad) in [
            (0x4E4F_534Au32, json, b' '),
            (0x004E_4942u32, bin, 0u8),
        ] {
            body.extend_from_slice(&((payload.len() as u32 + 3) & !3).to_le_bytes());
            body.extend_from_slice(&chunk_type.to_le_bytes());
            body.extend_from_slice(payload);
            body.extend(std::iter::repeat_n(pad, (4 - payload.len() % 4) % 4));
        }
        let mut out = Vec::with_capacity(12 + body.len());
        out.extend_from_slice(&0x4654_6C67u32.to_le_bytes()); // "glTF"
        out.extend_from_slice(&2u32.to_le_bytes());
        out.extend_from_slice(&(12 + body.len() as u32).to_le_bytes());
        out.extend_from_slice(&body);
        out
    }

    /// Skin joint ordinal of the Chest node in [`animation_glb_fixture`]'s rig
    /// (`skins[0].joints` is `[Hips, Spine, Chest, Head, Arm]`).
    const CHEST_JOINT_ORDINAL: u8 = 2;

    /// Builds a minimal skinned animation GLB: a five-bone rig (Hips, Spine,
    /// Chest, Head, Arm) and one clip, with every vertex riding the root
    /// joint.
    ///
    /// Like a real exporter, the clip carries a seeded track for every bone and
    /// only a few channels genuinely leave the bind pose:
    /// - Chest: rotation away from bind - authored;
    /// - Arm: translation away from bind - authored;
    /// - Spine: translation held exactly at bind - seeded, not authored;
    /// - Head: no GLB channel at all - seeded at bind by the clip builder.
    fn animation_glb_fixture() -> Vec<u8> {
        animation_glb_fixture_with_joint(0)
    }

    /// [`animation_glb_fixture`] with every vertex weighted to `joint`, an
    /// ordinal into the skin's joint list, so a drawing test can make the
    /// skinned output follow a chosen bone. The tracked asset commits
    /// [`CHEST_JOINT_ORDINAL`], the one bone the clip really rotates.
    fn animation_glb_fixture_with_joint(joint: u8) -> Vec<u8> {
        let mut bin = Vec::new();
        // A small triangle, every vertex riding `joint`.
        let positions = push_bytes(
            &mut bin,
            &f32_bytes(&[0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0]),
        );
        let joints = push_bytes(&mut bin, &[joint; 12]);
        let weights = push_bytes(
            &mut bin,
            &f32_bytes(&[
                1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0,
            ]),
        );
        let indices = push_bytes(&mut bin, &u16_bytes(&[0, 1, 2]));
        let times = push_bytes(&mut bin, &f32_bytes(&[0.0, 1.0]));
        // Constant 90-degree rotation about X, held on both keys.
        let half = std::f32::consts::FRAC_1_SQRT_2;
        let chest_rotation = push_bytes(
            &mut bin,
            &f32_bytes(&[half, 0.0, 0.0, half, half, 0.0, 0.0, half]),
        );
        // Constant translation away from the arm's bind (0.5) position.
        let arm_translation = push_bytes(
            &mut bin,
            &f32_bytes(&[1.5, 0.0, 0.0, 1.5, 0.0, 0.0]),
        );
        // Both keys exactly the spine's bind translation.
        let spine_translation = push_bytes(
            &mut bin,
            &f32_bytes(&[0.0, 1.0, 0.0, 0.0, 1.0, 0.0]),
        );

        let view = |(offset, length): (usize, usize)| {
            format!(r#"{{"buffer":0,"byteOffset":{offset},"byteLength":{length}}}"#)
        };
        let accessor = |view: usize, kind: u32, count: usize, ty: &str| {
            format!(
                r#"{{"bufferView":{view},"componentType":{kind},"count":{count},"type":"{ty}"}}"#
            )
        };

        let mut json = String::new();
        json.push_str(r#"{"asset":{"version":"2.0"},"scene":0,"scenes":[{"nodes":[0,5]}],"#);
        json.push_str(concat!(
            r#""nodes":["#,
            r#"{"name":"Hips","children":[1]},"#,
            r#"{"name":"Spine","translation":[0.0,1.0,0.0],"children":[2]},"#,
            r#"{"name":"Chest","translation":[0.0,1.0,0.0],"children":[3,4]},"#,
            r#"{"name":"Head","translation":[0.0,0.5,0.0]},"#,
            r#"{"name":"Arm","translation":[0.5,0.0,0.0]},"#,
            r#"{"name":"Body","mesh":0,"skin":0}],"#,
            r#""meshes":[{"name":"Body","primitives":[{"attributes":{"POSITION":0,"JOINTS_0":1,"WEIGHTS_0":2},"indices":3}]}],"#,
            r#""skins":[{"name":"Rig","joints":[0,1,2,3,4]}],"#,
        ));
        json.push_str(r#""accessors":["#);
        json.push_str(
            &[
                accessor(0, 5126, 3, "VEC3"),
                accessor(1, 5121, 3, "VEC4"),
                accessor(2, 5126, 3, "VEC4"),
                accessor(3, 5123, 3, "SCALAR"),
                accessor(4, 5126, 2, "SCALAR"),
                accessor(5, 5126, 2, "VEC4"),
                accessor(6, 5126, 2, "VEC3"),
                accessor(7, 5126, 2, "VEC3"),
            ]
            .join(","),
        );
        json.push_str(r#"],"bufferViews":["#);
        json.push_str(
            &[
                view(positions),
                view(joints),
                view(weights),
                view(indices),
                view(times),
                view(chest_rotation),
                view(arm_translation),
                view(spine_translation),
            ]
            .join(","),
        );
        json.push_str(&format!(
            r#"],"buffers":[{{"byteLength":{}}}],"#,
            bin.len()
        ));
        json.push_str(concat!(
            r#""animations":[{"name":"aim","samplers":["#,
            r#"{"input":4,"output":5,"interpolation":"LINEAR"},"#,
            r#"{"input":4,"output":6,"interpolation":"LINEAR"},"#,
            r#"{"input":4,"output":7,"interpolation":"LINEAR"}],"#,
            r#""channels":["#,
            r#"{"sampler":0,"target":{"node":2,"path":"rotation"}},"#,
            r#"{"sampler":1,"target":{"node":4,"path":"translation"}},"#,
            r#"{"sampler":2,"target":{"node":1,"path":"translation"}}"#,
            r#"]}]}"#,
        ));
        glb_container(json.as_bytes(), &bin)
    }

    /// A minimal skinned GLB whose root joint carries `root_rotation` as its
    /// bind rotation. The clip keys every bone's rotation to identity, so two
    /// fixtures differing only in the bind rotation sample the same clip and
    /// differ only in their bind matrices.
    fn bind_rotation_glb_fixture(root_rotation: Quat) -> Vec<u8> {
        let mut bin = Vec::new();
        let positions = push_bytes(
            &mut bin,
            &f32_bytes(&[0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0]),
        );
        let joints = push_bytes(&mut bin, &[0u8; 12]);
        let weights = push_bytes(
            &mut bin,
            &f32_bytes(&[
                1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0,
            ]),
        );
        let indices = push_bytes(&mut bin, &u16_bytes(&[0, 1, 2]));
        let times = push_bytes(&mut bin, &f32_bytes(&[0.0, 1.0]));
        let rotations = push_bytes(
            &mut bin,
            &f32_bytes(&[0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0]),
        );

        // A GLB cannot carry a non-finite node value: the JSON reader rejects
        // anything that does not narrow to a finite f32 (`JsonValue::as_f32`).
        let json_f32 = |value: f32| {
            assert!(value.is_finite(), "GLB JSON cannot carry {value}");
            format!("{value}")
        };

        let view = |(offset, length): (usize, usize)| {
            format!(r#"{{"buffer":0,"byteOffset":{offset},"byteLength":{length}}}"#)
        };
        let accessor = |view: usize, kind: u32, count: usize, ty: &str| {
            format!(
                r#"{{"bufferView":{view},"componentType":{kind},"count":{count},"type":"{ty}"}}"#
            )
        };

        let mut json = String::new();
        json.push_str(r#"{"asset":{"version":"2.0"},"scene":0,"scenes":[{"nodes":[0,4]}],"#);
        json.push_str(&format!(
            r#""nodes":[{{"name":"Hips","rotation":[{},{},{},{}],"children":[1]}},"#,
            json_f32(root_rotation.x),
            json_f32(root_rotation.y),
            json_f32(root_rotation.z),
            json_f32(root_rotation.w),
        ));
        json.push_str(concat!(
            r#"{"name":"Spine","translation":[0.0,1.0,0.0],"children":[2]},"#,
            r#"{"name":"Chest","translation":[0.0,1.0,0.0],"children":[3]},"#,
            r#"{"name":"Arm","translation":[0.5,0.0,0.0]},"#,
            r#"{"name":"Body","mesh":0,"skin":0}],"#,
            r#""meshes":[{"name":"Body","primitives":[{"attributes":{"POSITION":0,"JOINTS_0":1,"WEIGHTS_0":2},"indices":3}]}],"#,
            r#""skins":[{"name":"Rig","joints":[0,1,2,3]}],"#,
        ));
        json.push_str(r#""accessors":["#);
        json.push_str(
            &[
                accessor(0, 5126, 3, "VEC3"),
                accessor(1, 5121, 3, "VEC4"),
                accessor(2, 5126, 3, "VEC4"),
                accessor(3, 5123, 3, "SCALAR"),
                accessor(4, 5126, 2, "SCALAR"),
                accessor(5, 5126, 2, "VEC4"),
            ]
            .join(","),
        );
        json.push_str(r#"],"bufferViews":["#);
        json.push_str(
            &[
                view(positions),
                view(joints),
                view(weights),
                view(indices),
                view(times),
                view(rotations),
            ]
            .join(","),
        );
        json.push_str(&format!(
            r#"],"buffers":[{{"byteLength":{}}}],"#,
            bin.len()
        ));
        json.push_str(concat!(
            r#""animations":[{"name":"aim","samplers":["#,
            r#"{"input":4,"output":5,"interpolation":"LINEAR"}],"#,
            r#""channels":["#,
            r#"{"sampler":0,"target":{"node":0,"path":"rotation"}},"#,
            r#"{"sampler":0,"target":{"node":1,"path":"rotation"}},"#,
            r#"{"sampler":0,"target":{"node":2,"path":"rotation"}},"#,
            r#"{"sampler":0,"target":{"node":3,"path":"rotation"}}"#,
            r#"]}]}"#,
        ));
        glb_container(json.as_bytes(), &bin)
    }

    /// Replays the hand-built bind chain the GLB loader used before the
    /// skeleton's rigid helper: parent-first composition of `bind_local`.
    fn assert_bind_chain_matches_the_manual_recipe(model: &SkinnedModel, check_inverse: bool) {
        let mut manual: Vec<Transform> = Vec::with_capacity(model.skeleton.len());
        for bone in &model.skeleton.bones {
            let local = bone.bind_local;
            let model_space = if bone.parent == NO_PARENT {
                local
            } else {
                manual[bone.parent as usize] * local
            };
            assert_eq!(bone.bind_model, model_space, "{} bind_model", bone.name);
            if check_inverse {
                assert_eq!(
                    bone.inverse_bind,
                    model_space.inverse(),
                    "{} inverse_bind",
                    bone.name
                );
            }
            manual.push(model_space);
        }
    }

    /// The normal asset path must keep its exact bits: the rigid pass is only
    /// allowed to change a bind rotation that was not already unit length.
    #[test]
    fn glb_bind_chain_is_bit_identical_to_the_manual_recipe() {
        let fixture =
            SkinnedModel::from_glb("humanoid", PED_CLIP_AIM, &animation_glb_fixture())
                .expect("fixture loads");
        assert_bind_chain_matches_the_manual_recipe(&fixture, true);

        // The shipped Mixamo asset (when present) has real bind rotations. Its
        // inverse binds come from the skin accessor, so only the chain is
        // compared.
        if let Some(model) = load_local() {
            assert_bind_chain_matches_the_manual_recipe(&model, false);
        }
    }

    /// A scaled bind rotation must not scale the skin: the node transform is
    /// normalised on the way in, and the bind chain stores a unit rotation, so
    /// the scaled fixture skins exactly like its normalised twin.
    #[test]
    fn glb_bind_rotation_is_normalised_before_the_bind_chain() {
        // Exactly unit and a `normalize` fixed point, so both fixtures reach
        // the same bits however often the rotation is normalised.
        let unit = Quat::new(0.5, 0.5, 0.5, 0.5);
        let scaled = unit * 2.0;
        let mut normal = SkinnedModel::from_glb(
            "humanoid",
            PED_CLIP_AIM,
            &bind_rotation_glb_fixture(unit),
        )
        .expect("unit fixture loads");
        let mut scaled = SkinnedModel::from_glb(
            "humanoid",
            PED_CLIP_AIM,
            &bind_rotation_glb_fixture(scaled),
        )
        .expect("scaled fixture loads");

        for (a, b) in normal
            .skeleton
            .bones
            .iter()
            .zip(scaled.skeleton.bones.iter())
        {
            assert_eq!(a.bind_model, b.bind_model, "{} bind_model", a.name);
            assert_eq!(a.inverse_bind, b.inverse_bind, "{} inverse_bind", a.name);
        }

        // The whole skinning path agrees, vertex for vertex.
        let mut a = MeshBuf::new();
        let mut b = MeshBuf::new();
        assert!(normal.append_animated(&mut a, Vec3::ZERO, 0.25, Vec4::ONE, 0.0, PED_CLIP_AIM));
        assert!(scaled.append_animated(&mut b, Vec3::ZERO, 0.25, Vec4::ONE, 0.0, PED_CLIP_AIM));
        assert_eq!(a.verts.len(), b.verts.len());
        for (va, vb) in a.verts.iter().zip(b.verts.iter()) {
            assert_eq!(va.position, vb.position);
        }
    }

    /// A zero bind rotation is the one malformed rotation a GLB container can
    /// actually deliver: `node_transform` normalises, and `normalize` leaves a
    /// zero quaternion at zero. The skeleton's rule turns it into the identity,
    /// so the rig loads and skins exactly like the identity-rotation fixture.
    #[test]
    fn glb_zero_bind_rotation_falls_back_to_identity() {
        let bytes = bind_rotation_glb_fixture(Quat::new(0.0, 0.0, 0.0, 0.0));
        let mut hostile = SkinnedModel::from_glb("humanoid", PED_CLIP_AIM, &bytes)
            .expect("a zero bind rotation must fall back, not reject the rig");
        let mut identity = SkinnedModel::from_glb(
            "humanoid",
            PED_CLIP_AIM,
            &bind_rotation_glb_fixture(Quat::IDENTITY),
        )
        .expect("identity fixture loads");

        for (a, b) in hostile
            .skeleton
            .bones
            .iter()
            .zip(identity.skeleton.bones.iter())
        {
            assert_eq!(a.bind_model, b.bind_model, "{} bind_model", a.name);
            assert_eq!(a.inverse_bind, b.inverse_bind, "{} inverse_bind", a.name);
        }

        // Deterministic: loading the same bytes twice gives the same rig.
        let again = SkinnedModel::from_glb("humanoid", PED_CLIP_AIM, &bytes).expect("loads again");
        for (a, b) in hostile.skeleton.bones.iter().zip(again.skeleton.bones.iter()) {
            assert_eq!(a.bind_model, b.bind_model, "{} bind_model", a.name);
            assert_eq!(a.inverse_bind, b.inverse_bind, "{} inverse_bind", a.name);
        }

        let mut out = MeshBuf::new();
        assert!(hostile.append_animated(&mut out, Vec3::ZERO, 0.0, Vec4::ONE, 0.0, PED_CLIP_AIM));
        assert!(!out.verts.is_empty());
        for vertex in &out.verts {
            assert!(
                vertex.position.x.is_finite()
                    && vertex.position.y.is_finite()
                    && vertex.position.z.is_finite(),
                "zero bind rotation produced {:?}",
                vertex.position
            );
        }

        let mut reference = MeshBuf::new();
        assert!(identity.append_animated(
            &mut reference,
            Vec3::ZERO,
            0.0,
            Vec4::ONE,
            0.0,
            PED_CLIP_AIM
        ));
        for (a, b) in out.verts.iter().zip(reference.verts.iter()) {
            assert_eq!(a.position, b.position);
        }
    }

    /// Non-finite rotations cannot reach a GLB bind chain: the JSON reader
    /// rejects a value that does not narrow to a finite f32
    /// (`JsonValue::as_f32`) and matrix decomposition sanitises its output.
    /// The fallback is still pinned at the helper, because a model built from
    /// public fields can carry one.
    #[test]
    fn finite_rotation_replaces_non_finite_rotations() {
        for bad in [
            Quat::new(f32::NAN, 0.0, 0.0, 1.0),
            Quat::new(f32::INFINITY, 0.0, 0.0, 1.0),
            Quat::new(0.0, f32::NEG_INFINITY, 0.0, 1.0),
            Quat::new(0.0, 0.0, 0.0, 0.0),
        ] {
            assert_eq!(finite_rotation(bad), Quat::IDENTITY, "{bad:?}");
        }
        // A finite (even non-unit) rotation is left for `recompute_bind_pose`
        // to normalise, so the normal path keeps its exact bits.
        let scaled = Quat::new(1.0, 1.0, 1.0, 1.0);
        assert_eq!(finite_rotation(scaled), scaled);
    }

    #[test]
    fn glb_playback_respects_only_authored_channels() {
        let bytes = animation_glb_fixture();
        let mut model =
            SkinnedModel::from_glb("humanoid", PED_CLIP_AIM, &bytes).expect("the fixture GLB loads");
        let spine = model.skeleton.bone_index("Spine").expect("spine");
        let chest = model.skeleton.bone_index("Chest").expect("chest");
        let arm = model.skeleton.bone_index("Arm").expect("arm");
        let head = model.skeleton.bone_index("Head").expect("head");

        // The F2 premise: every bone carries a channel because the builder
        // seeds each one with the bind pose, so a channel is not authorship.
        let aim = model.clips.get(PED_CLIP_AIM).expect("aim clip").clone();
        assert_eq!(aim.channel_count(), model.skeleton.len());
        let raw = aim.sample(0.0, model.skeleton.len());
        assert_eq!(raw.locals[head], model.skeleton.bones[head].bind_local);
        assert_eq!(raw.locals[spine], model.skeleton.bones[spine].bind_local);
        // ...while the one really animated rotation is there in the raw sample.
        assert!(
            (quat_angle(raw.locals[chest].rotation, Quat::IDENTITY)
                - std::f32::consts::FRAC_PI_2)
                .abs()
                < 1.0e-4
        );

        // A locomotion clip distinct from what the aim clip holds.
        model.clips.insert(
            "michael_walk".to_string(),
            constant_clip(
                "michael_walk",
                &[
                    (spine, Vec3::new(5.0, 0.0, 0.0)),
                    (chest, Vec3::new(3.0, 0.0, 0.0)),
                    (arm, Vec3::new(7.0, 0.0, 0.0)),
                    (head, Vec3::new(9.0, 0.0, 0.0)),
                ],
            ),
        );

        let mut animator = PedAnimator::from_model(&model);
        let params = ped_parameters(0.0, true, false);
        for _ in 0..60 {
            animator.update(1.0 / 60.0, &params);
        }
        assert!(animator.aim_weight() > 0.99);
        let pose = animator.last_pose().expect("pose").clone();

        // Authored channels replace the locomotion pose...
        let angle = quat_angle(pose.locals[chest].rotation, Quat::IDENTITY);
        assert!(
            (angle - std::f32::consts::FRAC_PI_2).abs() < 1.0e-2,
            "chest rotation {angle}"
        );
        assert!((pose.locals[arm].position - Vec3::new(1.5, 0.0, 0.0)).length() < 1.0e-3);
        // ...while seeded channels (bind-only or absent) keep it, per component.
        assert_eq!(pose.locals[chest].position, Vec3::new(3.0, 0.0, 0.0));
        assert_eq!(pose.locals[spine].position, Vec3::new(5.0, 0.0, 0.0));
        assert_eq!(pose.locals[arm].rotation, Quat::IDENTITY);
        assert_eq!(pose.locals[head].position, Vec3::new(9.0, 0.0, 0.0));

        // The guarded pose drives the real skinning path end to end.
        let mut out = MeshBuf::new();
        assert!(model.append_state_machine(
            &mut out,
            Vec3::ZERO,
            0.0,
            Vec4::ONE,
            &mut animator,
            1.0 / 60.0,
            &params,
        ));
        assert_eq!(out.verts.len(), model.vertex_count());
        assert!(out.verts.iter().all(|vertex| {
            vertex.position.x.is_finite()
                && vertex.position.y.is_finite()
                && vertex.position.z.is_finite()
        }));
    }

    /// Tracked path of the animation GLB asset. It lives under
    /// `prologue/tests/fixtures/` because `prologue/assets/*.glb` is gitignored.
    fn animation_fixture_path() -> std::path::PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/animation.glb")
    }

    /// Reads the tracked animation GLB, failing with the path and the reason
    /// instead of silently skipping when it is absent.
    fn read_animation_fixture() -> Vec<u8> {
        let path = animation_fixture_path();
        std::fs::read(&path).unwrap_or_else(|error| {
            panic!(
                "animation fixture missing at {} ({error}): the tracked \
                 animation.glb is generated by animation_glb_fixture_with_joint",
                path.display()
            )
        })
    }

    /// The committed asset is exactly the synthetic GLB this module builds, so
    /// the builder stays the fixture's source of truth and the file cannot
    /// drift silently.
    #[test]
    fn tracked_animation_fixture_matches_its_builder() {
        let committed = read_animation_fixture();
        let generated = animation_glb_fixture_with_joint(CHEST_JOINT_ORDINAL);
        assert_eq!(
            committed.len(),
            generated.len(),
            "committed animation.glb has {} bytes, the builder produces {}",
            committed.len(),
            generated.len()
        );
        if let Some(offset) = committed
            .iter()
            .zip(generated.iter())
            .position(|(a, b)| a != b)
        {
            panic!(
                "committed animation.glb differs from animation_glb_fixture_with_joint at byte \
                 {offset}: {:#04x} vs {:#04x}",
                committed[offset], generated[offset]
            );
        }
    }

    /// Animation F2 end to end on a real tracked asset: the GLB is read from
    /// disk and loaded through the asset loader, driven through
    /// [`PedAnimator`], and drawn by the skinned path.
    ///
    /// Chest is authored (rotation) by the clip and must actually move, while
    /// Head (which the GLB never channels; only the clip builder seeds it at
    /// bind) must keep the locomotion pose. That second half is the guard F2 is
    /// about: a channel existing is not authorship.
    #[test]
    fn tracked_animation_glb_drives_the_animator_and_the_skinned_path() {
        let bytes = read_animation_fixture();
        let mut model = SkinnedModel::from_glb("humanoid", PED_CLIP_AIM, &bytes)
            .expect("the tracked animation GLB loads through the asset loader");

        let chest = model.skeleton.bone_index("Chest").expect("Chest bone");
        let head = model.skeleton.bone_index("Head").expect("Head bone");
        let arm = model.skeleton.bone_index("Arm").expect("Arm bone");
        let spine = model.skeleton.bone_index("Spine").expect("Spine bone");

        // The committed mesh rides Chest, so the drawn vertices follow it.
        let influence = model.skin.influences[0];
        assert!(
            influence
                .weights
                .iter()
                .any(|weight| weight.bone_index as usize == chest && weight.weight > 0.99),
            "the fixture's vertices must ride Chest: {influence:?}"
        );

        // A locomotion clip distinct from the aim clip, so the two layers can
        // be told apart in the composite.
        model.clips.insert(
            PED_CLIP_WALK.to_string(),
            constant_clip(
                PED_CLIP_WALK,
                &[
                    (spine, Vec3::new(5.0, 0.0, 0.0)),
                    (chest, Vec3::new(3.0, 0.0, 0.0)),
                    (arm, Vec3::new(7.0, 0.0, 0.0)),
                    (head, Vec3::new(9.0, 0.0, 0.0)),
                ],
            ),
        );

        let mut unaimed = PedAnimator::from_model(&model);
        let mut aimed = PedAnimator::from_model(&model);
        let idle = ped_parameters(0.0, false, false);
        let aim = ped_parameters(0.0, true, false);
        for _ in 0..60 {
            unaimed.update(1.0 / 60.0, &idle);
            aimed.update(1.0 / 60.0, &aim);
        }
        assert!(
            aimed.aim_weight() > 0.99,
            "the aim layer never engaged: weight {}",
            aimed.aim_weight()
        );
        let unaimed_pose = unaimed.last_pose().expect("unaimed pose").clone();
        let aimed_pose = aimed.last_pose().expect("aimed pose").clone();

        // Chest really moves: the clip holds a 90-degree rotation about X while
        // the locomotion pose leaves it at identity. If the clip were not
        // applied to the bone this angle would be zero.
        assert_eq!(unaimed_pose.locals[chest].rotation, Quat::IDENTITY);
        let moved = quat_angle(
            aimed_pose.locals[chest].rotation,
            unaimed_pose.locals[chest].rotation,
        );
        assert!(
            (moved - std::f32::consts::FRAC_PI_2).abs() < 1.0e-2,
            "Chest did not move with the aim clip: {moved} rad"
        );
        // Per-component and per-bone: the aim clip keys no Chest translation,
        // and Head has no GLB channel at all, so both keep locomotion.
        assert_eq!(aimed_pose.locals[chest].position, Vec3::new(3.0, 0.0, 0.0));
        assert_eq!(aimed_pose.locals[spine].position, Vec3::new(5.0, 0.0, 0.0));
        assert_eq!(aimed_pose.locals[head].position, Vec3::new(9.0, 0.0, 0.0));
        assert_eq!(aimed_pose.locals[head].rotation, Quat::IDENTITY);
        // Arm's translation is authored, its rotation is not.
        assert!((aimed_pose.locals[arm].position - Vec3::new(1.5, 0.0, 0.0)).length() < 1.0e-3);
        assert_eq!(aimed_pose.locals[arm].rotation, Quat::IDENTITY);

        // ...and the skinned draw follows it: same model, same frame, only the
        // aim layer differs, and the Chest-riding vertices land elsewhere.
        let mut unaimed_mesh = MeshBuf::new();
        let mut aimed_mesh = MeshBuf::new();
        assert!(model.append_state_machine(
            &mut unaimed_mesh,
            Vec3::ZERO,
            0.0,
            Vec4::ONE,
            &mut unaimed,
            0.0,
            &idle,
        ));
        assert!(model.append_state_machine(
            &mut aimed_mesh,
            Vec3::ZERO,
            0.0,
            Vec4::ONE,
            &mut aimed,
            0.0,
            &aim,
        ));
        assert_eq!(aimed_mesh.verts.len(), model.vertex_count());
        let moved_vertices = unaimed_mesh
            .verts
            .iter()
            .zip(aimed_mesh.verts.iter())
            .filter(|(a, b)| (a.position - b.position).length() > 1.0e-3)
            .count();
        assert!(
            moved_vertices > 0,
            "the aim clip never reached the skinned vertices"
        );
        assert!(aimed_mesh.verts.iter().all(|vertex| {
            vertex.position.x.is_finite()
                && vertex.position.y.is_finite()
                && vertex.position.z.is_finite()
        }));

        // Container data stays hostile input: a truncated copy of the tracked
        // asset is refused, not a panic.
        assert!(
            SkinnedModel::from_glb("humanoid", PED_CLIP_AIM, &bytes[..bytes.len() / 2]).is_err(),
            "a truncated animation GLB must be rejected"
        );
    }

    fn tiny_model() -> SkinnedModel {
        tiny_test_model()
    }

    #[test]
    fn state_machine_pose_feeds_the_skinning_paths() {
        let mut model = tiny_model();
        let mut pose = Pose::identity(1);
        pose.locals[0].position = Vec3::new(0.0, 2.0, 0.0);

        // CPU path: the pose deforms the vertex.
        let mut out = MeshBuf::new();
        assert!(model.append_pose(&mut out, Vec3::ZERO, 0.0, Vec4::ONE, &pose));
        assert_eq!(out.verts.len(), 1);
        assert_eq!(out.verts[0].position, Vec3::new(1.0, 2.0, 0.0));
        assert!(!model.append_pose(
            &mut out,
            Vec3::ZERO,
            0.0,
            Vec4::ONE,
            &Pose::identity(2)
        ));

        // Textured CPU fallback retargets from the source rig.
        let source = tiny_model();
        let mapping = BoneMapping {
            pairs: vec![(0, 0)],
        };
        let textures: Vec<MaterialTextures> = Vec::new();
        // The entity stamp set by the actor's owner reaches every appended
        // range, so the render history can key on the actor, not the layout.
        let entity = crate::render::next_entity_id();
        let mut batch = TexturedBatch {
            entity_id: Some(entity),
            ..TexturedBatch::default()
        };
        assert!(model.append_pose_retargeted_textured(
            &mut batch,
            Vec3::ZERO,
            0.0,
            Vec4::ONE,
            &source,
            &pose,
            &mapping,
            &textures,
        ));
        assert_eq!(batch.verts.len(), 1);
        assert_eq!(batch.verts[0].position, Vec3::new(1.0, 2.0, 0.0));
        assert_eq!(batch.range_skins[0].bone_count, 0);
        assert_eq!(batch.range_skins[0].entity_id, Some(entity));

        // GPU path: bind-pose vertices plus the recorded bone palette.
        let mut gpu = TexturedBatch {
            gpu_skinning: true,
            entity_id: Some(entity),
            ..Default::default()
        };
        assert!(model.append_pose_retargeted_textured(
            &mut gpu,
            Vec3::ZERO,
            0.0,
            Vec4::ONE,
            &source,
            &pose,
            &mapping,
            &textures,
        ));
        assert_eq!(gpu.verts.len(), 1);
        assert_eq!(gpu.bone_palettes.len(), 1);
        assert_eq!(gpu.range_skins[0].bone_count, 1);
        assert_eq!(gpu.range_skins[0].bone_start, 0);
        assert_eq!(gpu.range_skins[0].entity_id, Some(entity));
    }

    // -- Hostile-input sweep ------------------------------------------------
    //
    // The ped animation path consumes asset data: clip banks whose channels
    // name bones the rig does not have, weights that are NaN or overflow, masks
    // sized for another skeleton, and GLB/RAGE containers with indices past
    // their buffers. The sweep below is deterministic (fixed xorshift seeds) and
    // dependency-free; it asserts totality (no panic), output sizes bounded by
    // the rig, and the documented invariants (normalised or rejected weights,
    // bind pose not counted as authored).

    struct Rng(u64);

    impl Rng {
        fn new(seed: u64) -> Self {
            Self(seed.max(1))
        }

        fn next(&mut self) -> u64 {
            let mut x = self.0;
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            self.0 = x;
            x
        }

        fn pick<T: Copy>(&mut self, values: &[T]) -> T {
            values[(self.next() as usize) % values.len()]
        }

        fn below(&mut self, bound: usize) -> usize {
            if bound == 0 {
                0
            } else {
                (self.next() as usize) % bound
            }
        }

        fn range(&mut self, low: f32, high: f32) -> f32 {
            let unit = (self.next() >> 40) as f32 / (1u64 << 24) as f32;
            low + (high - low) * unit
        }
    }

    /// Every f32 class an asset can carry.
    const HOSTILE_FLOATS: [f32; 14] = [
        0.0,
        -0.0,
        0.5,
        1.0,
        -1.0,
        1.0e30,
        f32::MAX,
        f32::MIN,
        f32::NAN,
        f32::INFINITY,
        f32::NEG_INFINITY,
        1.0e-30,
        2.0,
        -2.0,
    ];

    /// Hostile weights specifically: the blend/share values a caller or an
    /// asset supplies.
    const HOSTILE_WEIGHTS: [f32; 10] = [
        0.0,
        0.5,
        1.0,
        -1.0,
        2.0,
        1.0e30,
        f32::MAX,
        f32::NAN,
        f32::INFINITY,
        f32::NEG_INFINITY,
    ];

    const HOSTILE_TIMES: [f32; 10] = [
        0.0,
        -0.0,
        0.25,
        -1.0,
        1.0e30,
        f32::MAX,
        f32::NAN,
        f32::INFINITY,
        f32::NEG_INFINITY,
        1.0e-30,
    ];

    fn assert_transform_finite(local: &Transform, context: &str) {
        let (p, r, s) = (local.position, local.rotation, local.scale);
        assert!(
            p.x.is_finite()
                && p.y.is_finite()
                && p.z.is_finite()
                && r.x.is_finite()
                && r.y.is_finite()
                && r.z.is_finite()
                && r.w.is_finite()
                && s.x.is_finite()
                && s.y.is_finite()
                && s.z.is_finite(),
            "{context}: {local:?}"
        );
    }

    fn random_transform(rng: &mut Rng) -> Transform {
        Transform::new(
            Vec3::new(
                rng.pick(&HOSTILE_FLOATS),
                rng.pick(&HOSTILE_FLOATS),
                rng.pick(&HOSTILE_FLOATS),
            ),
            Quat::new(
                rng.pick(&HOSTILE_FLOATS),
                rng.pick(&HOSTILE_FLOATS),
                rng.pick(&HOSTILE_FLOATS),
                rng.pick(&HOSTILE_FLOATS),
            ),
            Vec3::new(
                rng.pick(&HOSTILE_FLOATS),
                rng.pick(&HOSTILE_FLOATS),
                rng.pick(&HOSTILE_FLOATS),
            ),
        )
    }

    /// A valid chain whose names cover both humanoid families, so the
    /// upper-body mask has a spine to find. `hostile_bind` fills the bind pose
    /// with NaN/infinite transforms (structure-only sweeps); a real rig is
    /// finite-checked at load, so finiteness sweeps ask for finite binds.
    fn hostile_skeleton(rng: &mut Rng, bone_count: usize, hostile_bind: bool) -> Skeleton {
        const NAMES: [&str; 7] = [
            "mixamorig:Hips",
            "mixamorig:Spine",
            "mixamorig:Spine1",
            "mixamorig:LeftArm",
            "mixamorig:LeftUpLeg",
            "mixamorig:LeftFoot",
            "SKEL_Head",
        ];
        let mut skeleton = Skeleton::new();
        for bone in 0..bone_count {
            let index = if bone == 0 {
                skeleton.add_root(NAMES[0])
            } else {
                skeleton.add_child(NAMES[bone % NAMES.len()], bone - 1)
            };
            skeleton.bones[index].bind_local = if hostile_bind {
                random_transform(rng)
            } else {
                Transform::new(
                    Vec3::new(
                        rng.range(-1.0, 1.0),
                        rng.range(-1.0, 1.0),
                        rng.range(-1.0, 1.0),
                    ),
                    Quat::from_axis_angle(Vec3::UP, rng.range(-3.0, 3.0)),
                    Vec3::new(
                        rng.range(0.5, 2.0),
                        rng.range(0.5, 2.0),
                        rng.range(0.5, 2.0),
                    ),
                )
            };
        }
        skeleton.recompute_bind_pose();
        skeleton
    }

    /// One clip with hostile channel counts, bone indices, key times and
    /// values. `finite_values` keeps the sampled transforms ordinary while
    /// every structural field stays hostile.
    fn hostile_clip(
        rng: &mut Rng,
        bone_count: usize,
        finite_values: bool,
        name: &str,
    ) -> AnimationClip {
        let mut clip = AnimationClip::new(name);
        let channels = rng.below(5);
        for _ in 0..channels {
            let bone = rng.pick(&[
                0,
                bone_count.saturating_sub(1),
                bone_count,
                bone_count + 7,
                usize::MAX,
            ]);
            let interpolation = rng.pick(&[
                AnimInterpolation::Step,
                AnimInterpolation::Linear,
                AnimInterpolation::Cubic,
            ]);
            let mut track = TransformTrack::new(interpolation);
            let keys = rng.below(4);
            let times: Vec<f32> = (0..keys)
                .map(|_| {
                    if finite_values {
                        rng.range(0.0, 2.0)
                    } else {
                        rng.pick(&HOSTILE_TIMES)
                    }
                })
                .collect();
            let value = |rng: &mut Rng| -> Vec3 {
                if finite_values {
                    Vec3::new(
                        rng.range(-10.0, 10.0),
                        rng.range(-10.0, 10.0),
                        rng.range(-10.0, 10.0),
                    )
                } else {
                    Vec3::new(
                        rng.pick(&HOSTILE_FLOATS),
                        rng.pick(&HOSTILE_FLOATS),
                        rng.pick(&HOSTILE_FLOATS),
                    )
                }
            };
            track.translation = VectorTrack::new(interpolation)
                .with_keys(times.iter().map(|time| Keyframe::new(*time, value(rng))).collect());
            track.rotation = QuaternionTrack::new(interpolation).with_keys(
                times
                    .iter()
                    .map(|time| {
                        let rotation = if finite_values {
                            Quat::from_axis_angle(Vec3::UP, rng.range(-3.0, 3.0))
                        } else {
                            Quat::new(
                                rng.pick(&HOSTILE_FLOATS),
                                rng.pick(&HOSTILE_FLOATS),
                                rng.pick(&HOSTILE_FLOATS),
                                rng.pick(&HOSTILE_FLOATS),
                            )
                        };
                        Keyframe::new(*time, rotation)
                    })
                    .collect(),
            );
            track.scale = VectorTrack::new(interpolation).with_keys(
                times
                    .iter()
                    .map(|time| {
                        let scale = if finite_values {
                            Vec3::new(
                                rng.range(0.5, 2.0),
                                rng.range(0.5, 2.0),
                                rng.range(0.5, 2.0),
                            )
                        } else {
                            value(rng)
                        };
                        Keyframe::new(*time, scale)
                    })
                    .collect(),
            );
            clip.add_channel(bone, track);
        }
        // Metadata hostile to the time domain: zero, huge and NaN durations,
        // NaN/infinite speeds and every wrap mode.
        match rng.below(5) {
            0 => clip.duration = 0.0,
            1 => clip.duration = f32::MAX,
            2 => clip.duration = f32::NAN,
            3 => clip.duration = -1.0,
            _ => {}
        }
        clip.wrap_mode = rng.pick(&[WrapMode::Once, WrapMode::Loop, WrapMode::PingPong]);
        clip.speed = rng.pick(&HOSTILE_FLOATS);
        clip
    }

    fn hostile_params(rng: &mut Rng) -> ParameterSet {
        ParameterSet::from_pairs([
            ("speed", rng.pick(&HOSTILE_FLOATS)),
            ("aiming", rng.pick(&HOSTILE_FLOATS)),
            ("shooting", rng.pick(&HOSTILE_FLOATS)),
        ])
    }

    /// Any clip bank, mask and parameter sequence must leave the animator
    /// total and the pose sized to the rig, with the aim weight in `0..=1`.
    #[test]
    fn ped_animator_survives_hostile_clip_banks() {
        let mut rng = Rng::new(0x9EED_9EED);
        for case in 0..120 {
            let bone_count = rng.below(10);
            let skeleton = hostile_skeleton(&mut rng, bone_count, true);
            let clips: Vec<AnimationClip> = (0..rng.below(6))
                .map(|index| hostile_clip(&mut rng, bone_count, false, &format!("clip{index}")))
                .collect();
            let mut animator = PedAnimator::from_clips(clips, &skeleton);
            for _ in 0..8 {
                let dt = rng.pick(&HOSTILE_FLOATS);
                let params = hostile_params(&mut rng);
                let pose = animator.update(dt, &params);
                assert_eq!(pose.locals.len(), bone_count, "case {case}: pose size");
                let aim = animator.aim_weight();
                assert!(
                    aim.is_finite() && (0.0..=1.0).contains(&aim),
                    "case {case}: aim weight {aim}"
                );
                let _ = animator.take_events();
            }
            for state in ["idle", "walk", "run", "aim", "fire", "bogus"] {
                let _ = animator.clip_name_for_state(state);
            }
            assert!(animator.missing_required_clips().len() <= 5);
        }
    }

    /// With structurally hostile clips whose sampled values are ordinary, a
    /// hostile weight sequence must still produce finite poses.
    #[test]
    fn ped_animator_poses_stay_finite_for_hostile_weights() {
        let mut rng = Rng::new(0xF1E1D_F1E1D);
        for case in 0..120 {
            let bone_count = rng.below(9);
            let skeleton = hostile_skeleton(&mut rng, bone_count, false);
            let clips: Vec<AnimationClip> = (0..1 + rng.below(4))
                .map(|index| hostile_clip(&mut rng, bone_count, true, &format!("clip{index}")))
                .collect();
            let mask = BlendMask::filled(bone_count, rng.pick(&HOSTILE_WEIGHTS));
            let mut animator = PedAnimator::from_clips(clips, &skeleton).with_upper_mask(mask);
            for frame in 0..6 {
                let dt = rng.pick(&[0.0, 1.0 / 60.0, 0.1, f32::MAX, f32::NAN, f32::INFINITY, -1.0]);
                let params = hostile_params(&mut rng);
                let pose = animator.update(dt, &params);
                assert_eq!(pose.locals.len(), bone_count, "case {case}");
                for (bone, local) in pose.locals.iter().enumerate() {
                    assert_transform_finite(local, &format!("case {case} frame {frame} bone {bone}"));
                }
            }
        }
    }

    /// A mask from a different rig never extends the pose or panics; the
    /// animator normalises it to its own bone count.
    #[test]
    fn upper_masks_of_every_size_are_bounded() {
        let skeleton = humanoid_skeleton();
        for mask in [
            BlendMask::all(0),
            BlendMask::all(1),
            BlendMask::all(1000),
            BlendMask::filled(0, f32::NAN),
            BlendMask::filled(3, f32::INFINITY),
            BlendMask::filled(100, -1.0),
        ] {
            let mut animator =
                PedAnimator::from_clips(walk_and_run(), &skeleton).with_upper_mask(mask);
            for _ in 0..4 {
                let pose = animator.update(0.1, &ped_parameters(0.0, true, false));
                assert_eq!(pose.locals.len(), skeleton.len());
                let aim = animator.aim_weight();
                assert!(aim.is_finite() && (0.0..=1.0).contains(&aim));
            }
        }
    }

    /// A model whose skeleton and clip bank agree with the animator: one
    /// vertex per bone, each riding its own bone at full weight.
    fn model_for(skeleton: Skeleton, clips: HashMap<String, AnimationClip>) -> SkinnedModel {
        let bone_count = skeleton.len();
        let mut model = tiny_model();
        model.skin = Skin::new(
            (0..bone_count)
                .map(|bone| {
                    let mut influence = VertexInfluences::default();
                    influence.push(bone as u16, 1.0);
                    influence
                })
                .collect(),
        );
        model.base_positions = vec![Vec3::new(1.0, 0.0, 0.0); bone_count];
        model.base_normals = vec![Vec3::UP; bone_count];
        model.base_colors = vec![Vec4::ONE; bone_count];
        model.base_uvs = vec![Vec2::ZERO; bone_count];
        model.base_tangents = vec![Vec3::RIGHT; bone_count];
        model.base_bitangents = vec![Vec3::FORWARD; bone_count];
        model.vertex_materials = vec![0; bone_count];
        model.material_ranges = vec![(0, 0, bone_count as u32)];
        model.indices = (0..bone_count as u32).collect();
        model.upper_mask = BoneMask::new(bone_count);
        model.scratch_positions = vec![Vec3::ZERO; bone_count];
        model.scratch_normals = vec![Vec3::ZERO; bone_count];
        model.scratch_locals = vec![Transform::identity(); bone_count];
        model.scratch_weights = vec![0.0; bone_count];
        model.skeleton = skeleton;
        model.clips = clips;
        model
    }

    /// `append_layered` with hostile layer weights must not write a non-finite
    /// vertex or more vertices than the model owns.
    #[test]
    fn layered_append_survives_hostile_layer_weights() {
        let mut rng = Rng::new(0x1A7E_1A7E);
        for case in 0..100 {
            let bone_count = 1 + rng.below(8);
            let skeleton = hostile_skeleton(&mut rng, bone_count, false);
            let mut clips = HashMap::new();
            clips.insert(
                "michael_walk".to_string(),
                hostile_clip(&mut rng, bone_count, true, "michael_walk"),
            );
            clips.insert(
                "michael_sprint".to_string(),
                hostile_clip(&mut rng, bone_count, true, "michael_sprint"),
            );
            let mut model = model_for(skeleton, clips);

            let base = [("michael_walk", rng.pick(&HOSTILE_WEIGHTS))];
            let upper = [("michael_sprint", rng.pick(&HOSTILE_WEIGHTS))];
            let additive = if rng.below(2) == 0 {
                None
            } else {
                Some(("michael_sprint", rng.pick(&HOSTILE_WEIGHTS)))
            };
            let layered = LayeredPose {
                base: &base,
                upper: &upper,
                upper_weight: rng.pick(&HOSTILE_WEIGHTS),
                additive,
            };
            let mut out = MeshBuf::new();
            let appended = model.append_layered(
                &mut out,
                Vec3::new(rng.range(-2.0, 2.0), 0.0, rng.range(-2.0, 2.0)),
                rng.range(-3.0, 3.0),
                Vec4::ONE,
                rng.pick(&HOSTILE_TIMES),
                &layered,
            );
            assert_eq!(
                out.verts.len(),
                if appended { model.vertex_count() } else { 0 },
                "case {case}: output size"
            );
            for (vertex, rendered) in out.verts.iter().enumerate() {
                assert!(
                    rendered.position.x.is_finite()
                        && rendered.position.y.is_finite()
                        && rendered.position.z.is_finite(),
                    "case {case} vertex {vertex}: {:?}",
                    rendered.position
                );
            }
        }
    }

    /// The wrappers reject a mismatched animator before consuming a frame, in
    /// both directions and for an empty rig.
    #[test]
    fn wrappers_reject_mismatched_bone_counts_without_stepping() {
        let mut model = tiny_model();
        for animator_skeleton in [Skeleton::new(), humanoid_skeleton()] {
            let mut animator = PedAnimator::from_clips(walk_and_run(), &animator_skeleton);
            let aim_before = animator.aim_weight();
            let mut out = MeshBuf::new();
            assert!(!model.append_state_machine(
                &mut out,
                Vec3::ZERO,
                0.0,
                Vec4::ONE,
                &mut animator,
                0.5,
                &ped_parameters(0.0, true, true),
            ));
            assert!(out.verts.is_empty());
            assert_eq!(
                animator.aim_weight(),
                aim_before,
                "a rejected call must not consume a frame"
            );
        }
        // An empty machine on an empty rig is the degenerate case that must
        // still produce a rig-sized pose.
        let mut empty = PedAnimator::from_clips(Vec::new(), &Skeleton::new());
        let pose = empty.update(0.1, &ped_parameters(f32::NAN, true, true));
        assert!(pose.locals.is_empty());
        assert_eq!(empty.bone_count(), 0);
        assert!(empty.aim_weight().is_finite());
    }

    /// `from_model` clones exactly the model's bank and rig size, including
    /// an empty bank.
    #[test]
    fn from_model_mirrors_the_model_bank() {
        let mut clips = HashMap::new();
        clips.insert(
            "michael_walk".to_string(),
            constant_clip("michael_walk", &[(0, Vec3::ONE)]),
        );
        clips.insert(
            "trooper_stance".to_string(),
            constant_clip("trooper_stance", &[(1, Vec3::ONE)]),
        );
        let model = model_for(humanoid_skeleton(), clips);
        let animator = PedAnimator::from_model(&model);
        assert_eq!(animator.bone_count(), model.bone_count());
        assert_eq!(animator.clip_count(), model.clips.len());
        assert_eq!(animator.clip_name_for_state("walk"), Some("michael_walk"));

        let empty = model_for(humanoid_skeleton(), HashMap::new());
        let animator = PedAnimator::from_model(&empty);
        assert!(animator.is_empty());
        assert_eq!(animator.bone_count(), empty.bone_count());
    }

    /// A cycle in the public bone hierarchy must not make the upper-body mask
    /// walk forever. The worker thread is bounded by a timeout so a broken
    /// implementation fails the pin instead of hanging the suite.
    #[test]
    fn upper_body_mask_terminates_on_a_cyclic_skeleton() {
        let mut skeleton = Skeleton::new();
        skeleton
            .bones
            .push(ow_animation::Bone::new("mixamorig:Spine", 1));
        skeleton
            .bones
            .push(ow_animation::Bone::new("mixamorig:LeftArm", 0));
        assert!(!skeleton.is_valid(), "the fixture must be malformed");

        let (sender, receiver) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let upper = BoneMask::upper_body(&skeleton);
            let from_names = BoneMask::from_skeleton(&skeleton, |name| name.contains("Spine"));
            let _ = sender.send((upper.weights, from_names.weights));
        });
        let (upper, from_names) = receiver
            .recv_timeout(std::time::Duration::from_secs(5))
            .expect("the mask walk must terminate on a cycle");
        assert_eq!(upper.len(), 2);
        assert_eq!(from_names.len(), 2);
        assert!(upper.iter().chain(from_names.iter()).all(|w| w.is_finite()));
    }

    /// Forward kinematics has a documented debug-build precondition that the
    /// skeleton is a forest. A malformed public hierarchy reaching the append
    /// path must degrade, not panic.
    #[test]
    fn appending_a_pose_survives_a_malformed_skeleton() {
        let mut model = tiny_model();
        model.skeleton.bones[0].parent = 0; // self-parent: not a forest
        assert!(!model.skeleton.is_valid());

        let mut out = MeshBuf::new();
        assert!(model.append_pose(
            &mut out,
            Vec3::ZERO,
            0.0,
            Vec4::ONE,
            &Pose::identity(1)
        ));
        assert_eq!(out.verts.len(), 1);
        assert!(out.verts[0].position.x.is_finite());

        // The retarget entry points reject an invalid source or target rather
        // than indexing a parent that does not precede its child.
        let source = tiny_model();
        let mapping = BoneMapping {
            pairs: vec![(0, 0)],
        };
        let textures: Vec<MaterialTextures> = Vec::new();
        let mut batch = TexturedBatch::default();
        assert!(!model.append_pose_retargeted_textured(
            &mut batch,
            Vec3::ZERO,
            0.0,
            Vec4::ONE,
            &source,
            &Pose::identity(1),
            &mapping,
            &textures,
        ));
        assert!(batch.verts.is_empty());
    }

    fn rage_geometry(vertices: Vec<RageVertex>, indices: Vec<u32>) -> RageGeometry {
        RageGeometry {
            lod_index: 0,
            geometry_index: 0,
            declaration: ow_asset::rage::VertexDeclaration::gta_v1(),
            vertices,
            indices,
        }
    }

    /// Indices from a hostile geometry must never overflow the merged vertex
    /// offset or address a vertex that was never appended.
    #[test]
    fn from_rage_keeps_indices_inside_the_merged_vertex_buffer() {
        let first = rage_geometry(
            vec![RageVertex::default(), RageVertex::default()],
            vec![0, 1, 0],
        );
        let hostile = rage_geometry(vec![RageVertex::default()], vec![u32::MAX, 5, 0]);
        let skeleton = humanoid_skeleton();

        let model = SkinnedModel::from_rage("ped", &[(first, 0), (hostile, 0)], skeleton)
            .expect("valid vertices");
        assert!(!model.indices.is_empty());
        for index in &model.indices {
            assert!(
                (*index as usize) < model.vertex_count(),
                "index {index} outside {} vertices",
                model.vertex_count()
            );
        }
    }

    /// Hostile skin weights are normalised or rejected, and bone indices past
    /// the skeleton are dropped rather than shortening the influence list.
    #[test]
    fn from_rage_normalises_or_rejects_hostile_skin_weights() {
        let mut rng = Rng::new(0x5C1_5C1);
        for _ in 0..64 {
            let bone_count = 1 + rng.below(3);
            let skeleton = hostile_skeleton(&mut rng, bone_count, false);
            let vertex = RageVertex {
                blend_weights: [
                    rng.pick(&HOSTILE_WEIGHTS),
                    rng.pick(&HOSTILE_WEIGHTS),
                    rng.pick(&HOSTILE_WEIGHTS),
                    rng.pick(&HOSTILE_WEIGHTS),
                ],
                blend_indices: [
                    rng.below(bone_count + 2) as u32,
                    rng.below(bone_count + 2) as u32,
                    rng.below(bone_count + 2) as u32,
                    rng.below(bone_count + 2) as u32,
                ],
                ..RageVertex::default()
            };
            let geometry = rage_geometry(vec![vertex], vec![0]);
            let model = SkinnedModel::from_rage("ped", &[(geometry, 0)], skeleton.clone())
                .expect("one vertex is enough");
            let influence = model.skin.influences[0];
            let mut sum = 0.0f64;
            for weight in &influence.weights {
                assert!(weight.weight.is_finite() && weight.weight >= 0.0);
                assert!((weight.bone_index as usize) < skeleton.len());
                sum += f64::from(weight.weight);
            }
            assert!(
                sum == 0.0 || (sum - 1.0).abs() < 1.0e-5,
                "weights neither normalised nor rejected: {sum}"
            );
        }
    }

    /// Replaces `from` with `to` inside the container. Both must be the same
    /// length so the GLB chunk headers stay valid and the loader reaches the
    /// patched field.
    fn patch_bytes(bytes: &[u8], from: &[u8], to: &[u8]) -> Vec<u8> {
        assert_eq!(from.len(), to.len());
        let mut out = bytes.to_vec();
        let position = out
            .windows(from.len())
            .position(|window| window == from)
            .unwrap_or_else(|| panic!("fixture does not contain {:?}", String::from_utf8_lossy(from)));
        out[position..position + from.len()].copy_from_slice(to);
        out
    }

    /// An out-of-range skin index or joint index in an otherwise valid GLB is
    /// container data, not a reason to panic.
    #[test]
    fn from_glb_rejects_out_of_range_skin_and_joint_indices() {
        let bytes = animation_glb_fixture();
        assert!(SkinnedModel::from_glb("humanoid", PED_CLIP_AIM, &bytes).is_ok());

        let bad_skin = patch_bytes(&bytes, br#""mesh":0,"skin":0"#, br#""mesh":0,"skin":9"#);
        assert!(SkinnedModel::from_glb("humanoid", PED_CLIP_AIM, &bad_skin).is_err());

        let bad_joint = patch_bytes(&bytes, br#""joints":[0,1,2,3,4]"#, br#""joints":[0,1,2,3,9]"#);
        assert!(SkinnedModel::from_glb("humanoid", PED_CLIP_AIM, &bad_joint).is_err());
    }

    /// Deterministic byte mutations and truncations of a valid GLB: every
    /// outcome is `Err` or a model that keeps the documented invariants.
    #[test]
    fn from_glb_is_total_on_mutated_assets() {
        let bytes = animation_glb_fixture();
        let mut corpus: Vec<Vec<u8>> = vec![
            Vec::new(),
            bytes[..4.min(bytes.len())].to_vec(),
            bytes[..12.min(bytes.len())].to_vec(),
            bytes[..bytes.len() / 2].to_vec(),
            bytes[..bytes.len() - 1].to_vec(),
        ];
        let mut rng = Rng::new(0x610B_610B);
        for _ in 0..96 {
            let mut mutated = bytes.clone();
            for _ in 0..1 + rng.below(6) {
                let index = rng.below(mutated.len());
                mutated[index] = (rng.next() & 0xFF) as u8;
            }
            corpus.push(mutated);
        }

        for (case, candidate) in corpus.iter().enumerate() {
            let Ok(model) = SkinnedModel::from_glb("humanoid", PED_CLIP_AIM, candidate) else {
                continue;
            };
            assert!(model.skeleton.is_valid(), "case {case}: skeleton");
            assert_eq!(
                model.skin.influences.len(),
                model.vertex_count(),
                "case {case}: one influence per vertex"
            );
            for influence in &model.skin.influences {
                let sum = influence.total_weight();
                assert!(
                    sum == 0.0 || (sum - 1.0).abs() < 1.0e-4,
                    "case {case}: weights {sum} neither normalised nor rejected"
                );
            }
            assert!(
                model
                    .indices
                    .iter()
                    .all(|index| (*index as usize) < model.vertex_count()),
                "case {case}: index outside the vertex buffer"
            );
            assert!(model.base_positions.iter().all(|p| p.x.is_finite()
                && p.y.is_finite()
                && p.z.is_finite()));
        }
    }
}
