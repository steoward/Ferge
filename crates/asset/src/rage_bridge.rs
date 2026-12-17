//! Bridges decoded RAGE resources into the engine's animation system.
//!
//! The RAGE reader in [`crate::rage`] produces a provider-neutral description
//! of a drawable and of a skeleton. This module converts that description into
//! the engine's own types:
//!
//! * [`rage_skeleton`] produces an `ow_animation::Skeleton` whose bones carry
//!   the RAGE bind pose, and whose IK targets and physics bones are flagged so
//!   that the animation system can treat them correctly.
//! * [`rage_skin`] produces an `ow_animation::Skin` from the blend weights and
//!   blend indices that a GTA 5 vertex carries.
//! * [`skin_weight_total`] and [`skin_is_normalised`] report whether the
//!   decoded weights are usable as a skin.
//!
//! Geometry-to-render-vertex conversion is not part of this module: this crate
//! does not depend on `ow-render`, and the drawable assembly lives in
//! [`crate::gta`] and [`crate::ped_assembler`].

use ow_animation::skinning::{BoneWeight, Skin, VertexInfluences};
use ow_animation::skeleton::{BoneFlags, Skeleton, NO_PARENT};
use ow_math::{Quat, Transform};

use crate::rage::{BoneFamily, RageBone, RageGeometry, RageSkeleton};

/// Converts a decoded RAGE skeleton into an engine skeleton.
///
/// The bone order is preserved so that the blend indices stored in a GTA 5
/// vertex — which index the RAGE bone list directly — remain valid.
pub fn rage_skeleton(skeleton: &RageSkeleton) -> Skeleton {
    let mut out = Skeleton::new();
    // `add_root` / `add_child` require the parent to exist first, so the
    // bones are inserted in dependency order. RAGE stores the parent index,
    // so a single pass in index order is enough when the file is well formed;
    // a defensive fallback inserts orphan bones at the root.
    for (index, bone) in skeleton.bones.iter().enumerate() {
        let parent = engine_parent(bone, index);
        let slot = if parent == NO_PARENT as usize {
            out.add_root(bone_name(bone, index))
        } else {
            out.add_child(bone_name(bone, index), parent)
        };
        out.bones[slot].bind_local = bone_transform(bone);
        out.bones[slot].flags = bone_flags(bone);
    }
    out.recompute_bind_pose();
    out
}

/// The engine parent slot for a RAGE bone, or [`NO_PARENT`] for a root.
///
/// The engine stores a parent as a `u16` whose sentinel is [`NO_PARENT`], so
/// only indices below it are representable. A parent that is negative,
/// forward-referencing, or past the sentinel falls back to the root (the same
/// defensive behaviour as an orphan bone): casting it to `u16` would alias it
/// onto an unrelated bone.
fn engine_parent(bone: &RageBone, index: usize) -> usize {
    usize::try_from(bone.parent_index)
        .ok()
        .filter(|&parent| parent < index && parent < NO_PARENT as usize)
        .unwrap_or(NO_PARENT as usize)
}

/// The name of a RAGE bone, falling back to a positional name when the name
/// pool could not be read.
fn bone_name(bone: &RageBone, index: usize) -> String {
    match &bone.name {
        Some(name) if !name.is_empty() => name.clone(),
        _ => format!("bone_{index:04}"),
    }
}

/// The bind transform of a RAGE bone.
fn bone_transform(bone: &RageBone) -> Transform {
    Transform::new(
        bone.translation,
        Quat::new(bone.rotation.x, bone.rotation.y, bone.rotation.z, bone.rotation.w),
        bone.scale,
    )
}

/// The engine bone flags for a RAGE bone.
///
/// GTA 5 marks IK targets and physics bones by name family; the engine needs
/// that distinction so that procedural animation does not drive them.
fn bone_flags(bone: &RageBone) -> BoneFlags {
    let name = bone.name.as_deref().unwrap_or("");
    match BoneFamily::classify(name) {
        BoneFamily::Ik => BoneFlags::IKTARGET,
        BoneFamily::Physics => BoneFlags::SKIP_MESH,
        _ => BoneFlags::NONE,
    }
}

/// Builds an engine skin from a decoded RAGE geometry.
///
/// The GTA 5 vertex layout stores four normalised blend weights and four
/// bone indices, which map onto the engine's four-influence skin. Bone
/// indices are `u32` in the resource but `u16` in an engine influence: an
/// index the engine cannot name is dropped instead of being truncated onto
/// another bone, and the remaining weights are renormalised.
pub fn rage_skin(geometry: &RageGeometry) -> Skin {
    let mut influences = Vec::with_capacity(geometry.vertices.len());
    for vertex in &geometry.vertices {
        let mut entry = VertexInfluences::default();
        for (slot, influence) in entry.weights.iter_mut().enumerate() {
            // `get` instead of indexing: the bridge stays correct even if
            // `MAX_INFLUENCES` ever outgrows the four-slot RAGE layout.
            let (Some(&raw_index), Some(&weight)) =
                (vertex.blend_indices.get(slot), vertex.blend_weights.get(slot))
            else {
                continue;
            };
            let Ok(bone_index) = u16::try_from(raw_index) else {
                continue;
            };
            *influence = BoneWeight {
                bone_index,
                weight,
            };
        }
        entry.normalize();
        influences.push(entry);
    }
    Skin::new(influences)
}

/// The largest per-vertex skinning weight total in a geometry.
///
/// A correctly authored mesh has a total of one for every vertex, so the
/// maximum is the value to compare against one. Vertices whose total is NaN
/// are ignored by the running maximum; an empty geometry reports zero.
pub fn skin_weight_total(geometry: &RageGeometry) -> f32 {
    geometry
        .vertices
        .iter()
        .map(|vertex| vertex.blend_weights.iter().sum::<f32>())
        .fold(0.0, f32::max)
}

/// Reports whether every vertex of a geometry carries a normalised skin.
///
/// Normalised means what [`VertexInfluences::normalize`] accepts without
/// changing: every weight is finite and non-negative, and the weights sum to
/// one within a small tolerance. A signed quadruple that merely sums to one
/// (for example `[2, -1, 0, 0]`) is not a normalised skin.
pub fn skin_is_normalised(geometry: &RageGeometry) -> bool {
    geometry.vertices.iter().all(|vertex| {
        vertex
            .blend_weights
            .iter()
            .all(|weight| weight.is_finite() && *weight >= 0.0)
            && {
                let total: f32 = vertex.blend_weights.iter().sum();
                (total - 1.0).abs() < 0.02
            }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rage::{
        BoneChannelMask, RageBone, RageGeometry, RageVertex, VertexDeclaration,
    };
    use ow_math::Vec3;

    fn bone(name: &str, parent: i32) -> RageBone {
        RageBone {
            name: Some(name.to_string()),
            tag: 0,
            index: 0,
            parent_index: parent,
            sibling_index: -1,
            channel_mask: BoneChannelMask(0),
            translation: Vec3::ZERO,
            rotation: ow_math::Vec4::new(0.0, 0.0, 0.0, 1.0),
            scale: Vec3::ONE,
        }
    }

    fn geometry(vertices: Vec<RageVertex>) -> RageGeometry {
        RageGeometry {
            lod_index: 0,
            geometry_index: 0,
            declaration: VertexDeclaration::gta_v1(),
            vertices,
            indices: Vec::new(),
        }
    }

    #[test]
    fn converts_a_two_bone_chain() {
        let skeleton = RageSkeleton {
            bones: vec![bone("SKEL_ROOT", -1), bone("SKEL_Pelvis", 0)],
        };
        let converted = rage_skeleton(&skeleton);
        assert_eq!(converted.bones.len(), 2);
        assert_eq!(converted.bones[0].parent, NO_PARENT);
        assert_eq!(converted.bones[1].parent, 0);
        assert_eq!(converted.bones[1].name, "SKEL_Pelvis");
    }

    #[test]
    fn ik_targets_are_flagged_and_physics_bones_are_skipped() {
        let skeleton = RageSkeleton {
            bones: vec![
                bone("SKEL_ROOT", -1),
                bone("IK_L_Hand", 0),
                bone("PH_L_Hand", 0),
            ],
        };
        let converted = rage_skeleton(&skeleton);
        assert_eq!(converted.bones[1].flags, BoneFlags::IKTARGET);
        assert_eq!(converted.bones[2].flags, BoneFlags::SKIP_MESH);
    }

    #[test]
    fn orphan_bones_fall_back_to_the_root() {
        let skeleton = RageSkeleton {
            bones: vec![bone("A", 5), bone("B", -1)],
        };
        let converted = rage_skeleton(&skeleton);
        assert_eq!(converted.bones[0].parent, NO_PARENT);
    }

    /// The engine's parent field is a `u16` with `NO_PARENT` as its sentinel:
    /// a RAGE parent at or past the sentinel cannot be represented. Casting it
    /// would alias the bone onto an unrelated parent (65 536 wraps to bone 0).
    #[test]
    fn unrepresentable_parents_fall_back_to_the_root() {
        let mut parent = bone("A", 65_535);
        assert_eq!(engine_parent(&parent, 65_536), NO_PARENT as usize);
        parent.parent_index = 65_536;
        assert_eq!(engine_parent(&parent, 65_537), NO_PARENT as usize);
        // Ordinary parents are untouched.
        parent.parent_index = 4;
        assert_eq!(engine_parent(&parent, 5), 4);
    }

    /// A `u32` bone index that the engine's `u16` influence cannot name must
    /// not wrap onto another bone (65 536 would become bone 0).
    #[test]
    fn bone_indices_that_do_not_fit_the_engine_influence_are_dropped() {
        let vertex = RageVertex {
            blend_weights: [1.0, 0.0, 0.0, 0.0],
            blend_indices: [65_536, 0, 0, 0],
            ..RageVertex::default()
        };

        let skin = rage_skin(&geometry(vec![vertex]));

        assert_eq!(skin.influences[0].total_weight(), 0.0);
    }

    /// Dropping an unrepresentable influence renormalises the rest instead of
    /// leaving the vertex under-weighted.
    #[test]
    fn dropped_bone_indices_redistribute_their_weight() {
        let vertex = RageVertex {
            blend_weights: [0.5, 0.5, 0.0, 0.0],
            blend_indices: [1, 100_000, 0, 0],
            ..RageVertex::default()
        };

        let skin = rage_skin(&geometry(vec![vertex]));
        let weights = &skin.influences[0].weights;

        assert_eq!(weights[0].bone_index, 1);
        assert!((weights[0].weight - 1.0).abs() < 1.0e-6);
        assert!((weights.iter().map(|w| w.weight).sum::<f32>() - 1.0).abs() < 1.0e-6);
    }

    /// A signed quadruple that sums to one is not a normalised skin: the
    /// engine's normaliser would discard the negative share and rescale.
    #[test]
    fn negative_weights_are_not_a_normalised_skin() {
        let signed = RageVertex {
            blend_weights: [2.0, -1.0, 0.0, 0.0],
            ..RageVertex::default()
        };
        let valid = RageVertex {
            blend_weights: [0.5, 0.5, 0.0, 0.0],
            ..RageVertex::default()
        };

        assert!(!skin_is_normalised(&geometry(vec![signed])));
        assert!(skin_is_normalised(&geometry(vec![valid])));
    }
}
