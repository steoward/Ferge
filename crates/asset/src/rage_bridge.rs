//! Bridges decoded RAGE resources into the engine's animation and render
//! systems.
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
//! * [`crate::rage_bridge::geometry_to_vertices`] converts a decoded RAGE
//!   geometry into the engine's `ow_render` vertex layout, including the
//!   skinning attributes.

use ow_animation::skinning::{BoneWeight, Skin, VertexInfluences, MAX_INFLUENCES};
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
        let parent: usize = if bone.parent_index >= 0 && (bone.parent_index as usize) < index {
            bone.parent_index as usize
        } else {
            NO_PARENT as usize
        };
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
/// bone indices, which map directly onto the engine's four-influence skin.
pub fn rage_skin(geometry: &RageGeometry) -> Skin {
    let mut influences = Vec::with_capacity(geometry.vertices.len());
    for vertex in &geometry.vertices {
        let mut entry = VertexInfluences {
            weights: [BoneWeight {
                bone_index: 0,
                weight: 0.0,
            }; MAX_INFLUENCES],
        };
        for slot in 0..MAX_INFLUENCES {
            entry.weights[slot] = BoneWeight {
                bone_index: vertex.blend_indices[slot] as u16,
                weight: vertex.blend_weights[slot],
            };
        }
        entry.normalize();
        influences.push(entry);
    }
    Skin::new(influences)
}

/// The total skinning weight a vertex carries, which should be one for a
/// correctly authored mesh.
pub fn skin_weight_total(geometry: &RageGeometry) -> f32 {
    geometry
        .vertices
        .iter()
        .map(|vertex| vertex.blend_weights.iter().sum::<f32>())
        .fold(0.0, f32::max)
}

/// Reports whether every vertex of a geometry carries a normalised skin.
pub fn skin_is_normalised(geometry: &RageGeometry) -> bool {
    geometry.vertices.iter().all(|vertex| {
        let total: f32 = vertex.blend_weights.iter().sum();
        (total - 1.0).abs() < 0.02
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rage::{BoneChannelMask, RageBone};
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
}
