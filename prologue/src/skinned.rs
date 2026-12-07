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

use ow_animation::{
    apply_skinning_normals, apply_skinning_positions, decompose_matrix, local_to_model,
    AnimationClip, Bone, Interpolation as AnimInterpolation, Keyframe, QuaternionTrack, Skeleton,
    Skin, TransformTrack, VectorTrack, VertexInfluences, NO_PARENT,
};
use ow_asset::model::{GltfNode, TargetPath};
use ow_asset::load_glb;
use ow_math::{Mat4, Quat, Transform, Vec3, Vec4};
use ow_render::mesh::Vertex;

use crate::actors::{Actor, ActorState};
use crate::geom::MeshBuf;

/// One skinned character plus its clip, ready to render.
pub struct SkinnedModel {
    pub name: String,
    pub skeleton: Skeleton,
    pub clip: AnimationClip,
    pub skin: Skin,
    pub base_positions: Vec<Vec3>,
    pub base_normals: Vec<Vec3>,
    pub indices: Vec<u32>,
    pub bounds_min: Vec3,
    pub bounds_max: Vec3,
    scratch_model: Vec<Transform>,
    scratch_matrices: Vec<Mat4>,
    scratch_positions: Vec<Vec3>,
    scratch_normals: Vec<Vec3>,
}

impl std::fmt::Debug for SkinnedModel {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SkinnedModel")
            .field("name", &self.name)
            .field("bones", &self.skeleton.len())
            .field("vertices", &self.base_positions.len())
            .field("duration", &self.clip.duration)
            .finish()
    }
}

impl SkinnedModel {
    /// Parses a GLB, choosing the densest skinned primitive and the skin bound
    /// to its mesh node.
    pub fn from_glb(name: &str, bytes: &[u8]) -> Result<Self, String> {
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
        let skin_def = &document.skins[skin_index];

        // Geometry.
        let positions_raw = loaded
            .accessor_f32(prim.positions().ok_or("missing POSITION")?)
            .ok_or("cannot read POSITION")?;
        if positions_raw.len() % 3 != 0 {
            return Err("POSITION is not vec3".into());
        }
        let vertex_count = positions_raw.len() / 3;
        let base_positions: Vec<Vec3> = positions_raw
            .chunks_exact(3)
            .map(|c| Vec3::new(c[0], c[1], c[2]))
            .collect();

        let normals_raw = prim
            .normals()
            .and_then(|a| loaded.accessor_f32(a))
            .unwrap_or_default();
        let base_normals: Vec<Vec3> = if normals_raw.len() == positions_raw.len() {
            normals_raw
                .chunks_exact(3)
                .map(|c| Vec3::new(c[0], c[1], c[2]).normalize())
                .collect()
        } else {
            vec![Vec3::UP; vertex_count]
        };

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

        // -- Skeleton ------------------------------------------------------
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
            let bone_index = skeleton.bones.len();
            let mut bone = Bone::new(
                document.nodes[node]
                    .name
                    .clone()
                    .unwrap_or_else(|| format!("node_{node}")),
                parent_bone,
            );
            bone.bind_local = local;
            bone.bind_model = if parent_bone == NO_PARENT {
                local
            } else {
                skeleton.bones[parent_bone as usize].bind_model * local
            };
            bone.inverse_bind = bone.bind_model.inverse();
            skeleton.bones.push(bone);
            node_to_bone.insert(node, bone_index);
        }
        if skeleton.len() < 4 || !skeleton.is_valid() {
            return Err("recovered skeleton is degenerate".into());
        }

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
        let mut clip = AnimationClip::new(
            animation
                .name
                .clone()
                .unwrap_or_else(|| name.to_string()),
        );
        clip.wrap_mode = ow_animation::clip::WrapMode::Loop;

        for bone_index in 0..skeleton.len() {
            let bind = skeleton.bones[bone_index].bind_local;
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
            clip,
            skin,
            base_positions: base_positions.clone(),
            base_normals,
            indices,
            bounds_min,
            bounds_max,
            scratch_model: Vec::with_capacity(bones),
            scratch_matrices: Vec::with_capacity(bones),
            scratch_positions: vec![Vec3::ZERO; vertex_count],
            scratch_normals: vec![Vec3::ZERO; vertex_count],
        })
    }

    pub fn duration(&self) -> f32 {
        self.clip.duration
    }

    pub fn vertex_count(&self) -> usize {
        self.base_positions.len()
    }

    pub fn bone_count(&self) -> usize {
        self.skeleton.len()
    }

    /// Samples the clip at `time`, skins the mesh and appends it at `feet`
    /// rotated by `yaw`.
    pub fn append_animated(
        &mut self,
        out: &mut MeshBuf,
        feet: Vec3,
        yaw: f32,
        tint: Vec4,
        time: f32,
    ) {
        let sample = self.clip.sample(time, self.skeleton.len());
        self.scratch_model = local_to_model(&self.skeleton, &sample.locals);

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

        let world = Mat4::identity()
            .translate(feet)
            .rotate(Quat::from_axis_angle(Vec3::UP, yaw));
        let base = out.verts.len() as u32;
        out.verts.reserve(self.base_positions.len());
        for i in 0..self.base_positions.len() {
            let position = world.transform_point(self.scratch_positions[i]);
            let normal = world.transform_vector(self.scratch_normals[i]).normalize();
            out.verts
                .push(Vertex::new(position).with_normal(normal).with_color(tint));
        }
        out.indices.reserve(self.indices.len());
        out.indices
            .extend(self.indices.iter().map(|index| base + index));
    }
}

/// Chooses the skinned clip for an actor, or `None` when the actor has no
/// matching asset.
pub fn clip_for_actor(actor: &Actor) -> Option<&'static str> {
    let moving = actor.speed() > 0.2;
    match actor.model {
        "michael" => {
            if !moving {
                Some("michael_walk")
            } else if actor.speed() > 4.5 {
                Some("michael_sprint")
            } else {
                Some("michael_walk")
            }
        }
        "trevor" => Some("trevor_combat"),
        "brad" => Some("brad_march"),
        "police_trooper" => Some("trooper_stance"),
        "hostage" | "guard" => Some("guard_react"),
        _ => match actor.state {
            ActorState::Aim | ActorState::Shoot => Some("trooper_stance"),
            _ => None,
        },
    }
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

/// Default search locations for the animation GLBs.
pub fn animation_dirs(local: &Path, legacy: &Path) -> Vec<std::path::PathBuf> {
    vec![local.join("animations"), legacy.join("animations")]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn load_local() -> Option<SkinnedModel> {
        let path = [
            "game/assets/animations/michael_walk_mixamo.glb",
            "../game/assets/animations/michael_walk_mixamo.glb",
            "../../game/assets/animations/michael_walk_mixamo.glb",
        ]
        .iter()
        .map(Path::new)
        .find(|p| p.exists())?;
        let bytes = std::fs::read(path).unwrap();
        Some(SkinnedModel::from_glb("michael_walk", &bytes).expect("GLB loads"))
    }

    #[test]
    fn skinned_glb_recovers_skeleton_skin_and_clip() {
        let Some(model) = load_local() else { return };
        assert!(model.bone_count() >= 60, "bones {}", model.bone_count());
        assert!(model.vertex_count() > 1_000, "verts {}", model.vertex_count());
        assert!(model.duration() > 0.5, "duration {}", model.duration());
        assert!(!model.indices.is_empty());
    }

    #[test]
    fn skinned_pose_stays_upright_and_moves() {
        let Some(mut model) = load_local() else { return };
        let sample = |model: &mut SkinnedModel, time: f32| {
            let mut out = MeshBuf::new();
            model.append_animated(&mut out, Vec3::ZERO, 0.0, Vec4::ONE, time);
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
        let half = model.duration() * 0.5;
        let (b, _, _) = sample(&mut model, half);
        let moved = a
            .verts
            .iter()
            .zip(b.verts.iter())
            .filter(|(a, b)| (a.position - b.position).length() > 0.01)
            .count();
        assert!(moved > 100, "animation should move vertices, moved {moved}");
    }
}
