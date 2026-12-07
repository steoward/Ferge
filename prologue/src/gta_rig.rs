//! GTA 5 humanoid skeleton (`SKEL_*`) used as a retargeting target.
//!
//! [`load_gta_skeleton`] reads the real bind pose and hierarchy from a local
//! `.yft` fragment. [`gta_humanoid_skeleton`] is an approximate T-pose fallback
//! built from the documented hierarchy when no asset is available.

use ow_animation::Skeleton;
use ow_math::{Quat, Transform, Vec3};

/// Character fragment candidates, relative to an asset root.
const FRAGMENT_CANDIDATES: [&str; 3] = [
    "raw_gta/models/player_zero.yft",
    "raw_gta/models/player_two.yft",
    "extracted/cutspeds_loose/levels/gta5/generic/cutspeds.rpf/cs_brad.yft",
];

/// Reads a real GTA character skeleton from the first available `.yft`.
///
/// Returns `None` when no fragment exists or its bone array cannot be
/// recovered, in which case callers fall back to
/// [`gta_humanoid_skeleton`].
pub fn load_gta_skeleton(assets_root: &std::path::Path) -> Option<Skeleton> {
    FRAGMENT_CANDIDATES
        .iter()
        .find_map(|relative| load_gta_skeleton_from(&assets_root.join(relative)))
}

/// Reads one character fragment and converts its recovered skeleton.
pub fn load_gta_skeleton_from(fragment: &std::path::Path) -> Option<Skeleton> {
    if !fragment.is_file() {
        return None;
    }
    let bytes = std::fs::read(fragment).ok()?;
    let image = ow_asset::rage::RageImage::decode(&bytes).ok()?;
    let rage = ow_asset::rage::RageSkeleton::parse_fragment(&image).ok()?;
    if rage.bones.len() < 20 {
        return None;
    }
    let skeleton = ow_asset::rage_bridge::rage_skeleton(&rage);
    skeleton.is_valid().then_some(skeleton)
}

fn add(skeleton: &mut Skeleton, name: &str, parent: usize, position: Vec3) -> usize {
    let index = skeleton.add_child(name, parent);
    skeleton.bones[index].bind_local = Transform::new(position, Quat::IDENTITY, Vec3::ONE);
    index
}

/// A ~1.8 m GTA-style humanoid in a T-pose.
///
/// Fallback for [`load_gta_skeleton`]: hierarchy and names are real, the rest
/// translations are inferred.
pub fn gta_humanoid_skeleton() -> Skeleton {
    let mut skeleton = Skeleton::new();
    let root = skeleton.add_root("SKEL_ROOT");
    skeleton.bones[root].bind_local = Transform::identity();

    let pelvis = add(&mut skeleton, "SKEL_Pelvis", root, Vec3::new(0.0, 0.95, 0.0));
    let spine0 = add(&mut skeleton, "SKEL_Spine0", pelvis, Vec3::new(0.0, 0.10, 0.0));
    let spine1 = add(&mut skeleton, "SKEL_Spine1", spine0, Vec3::new(0.0, 0.10, 0.0));
    let spine2 = add(&mut skeleton, "SKEL_Spine2", spine1, Vec3::new(0.0, 0.10, 0.0));
    let spine3 = add(&mut skeleton, "SKEL_Spine3", spine2, Vec3::new(0.0, 0.10, 0.0));
    let neck = add(&mut skeleton, "SKEL_Neck_1", spine3, Vec3::new(0.0, 0.08, 0.0));
    add(&mut skeleton, "SKEL_Head", neck, Vec3::new(0.0, 0.08, 0.0));

    let l_clavicle = add(&mut skeleton, "SKEL_L_Clavicle", spine3, Vec3::new(0.05, 0.05, 0.0));
    let l_arm = add(&mut skeleton, "SKEL_L_UpperArm", l_clavicle, Vec3::new(0.15, 0.0, 0.0));
    let l_forearm = add(&mut skeleton, "SKEL_L_Forearm", l_arm, Vec3::new(0.28, 0.0, 0.0));
    let l_hand = add(&mut skeleton, "SKEL_L_Hand", l_forearm, Vec3::new(0.25, 0.0, 0.0));
    add(&mut skeleton, "SKEL_L_Finger00", l_hand, Vec3::new(0.09, 0.0, 0.0));

    let r_clavicle = add(&mut skeleton, "SKEL_R_Clavicle", spine3, Vec3::new(-0.05, 0.05, 0.0));
    let r_arm = add(&mut skeleton, "SKEL_R_UpperArm", r_clavicle, Vec3::new(-0.15, 0.0, 0.0));
    let r_forearm = add(&mut skeleton, "SKEL_R_Forearm", r_arm, Vec3::new(-0.28, 0.0, 0.0));
    let r_hand = add(&mut skeleton, "SKEL_R_Hand", r_forearm, Vec3::new(-0.25, 0.0, 0.0));
    add(&mut skeleton, "SKEL_R_Finger00", r_hand, Vec3::new(-0.09, 0.0, 0.0));

    let l_thigh = add(&mut skeleton, "SKEL_L_Thigh", pelvis, Vec3::new(0.10, -0.05, 0.0));
    let l_calf = add(&mut skeleton, "SKEL_L_Calf", l_thigh, Vec3::new(0.0, -0.45, 0.0));
    let l_foot = add(&mut skeleton, "SKEL_L_Foot", l_calf, Vec3::new(0.0, -0.45, 0.0));
    add(&mut skeleton, "SKEL_L_Toe0", l_foot, Vec3::new(0.0, -0.05, 0.15));

    let r_thigh = add(&mut skeleton, "SKEL_R_Thigh", pelvis, Vec3::new(-0.10, -0.05, 0.0));
    let r_calf = add(&mut skeleton, "SKEL_R_Calf", r_thigh, Vec3::new(0.0, -0.45, 0.0));
    let r_foot = add(&mut skeleton, "SKEL_R_Foot", r_calf, Vec3::new(0.0, -0.45, 0.0));
    add(&mut skeleton, "SKEL_R_Toe0", r_foot, Vec3::new(0.0, -0.05, 0.15));

    skeleton.recompute_bind_pose();
    skeleton
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_gta_rig_is_a_valid_humanoid() {
        let skeleton = gta_humanoid_skeleton();
        assert!(skeleton.is_valid());
        assert!(skeleton.len() >= 20);
        for name in ["SKEL_ROOT", "SKEL_Pelvis", "SKEL_Spine3", "SKEL_Head", "SKEL_L_UpperArm", "SKEL_R_Foot"] {
            assert!(skeleton.bone_index(name).is_some(), "missing {name}");
        }
        let head = skeleton.bone_index("SKEL_Head").unwrap();
        assert!(skeleton.bones[head].bind_model.position.y > 1.4);
    }

    #[test]
    fn real_fragment_skeleton_loads_when_available() {
        let roots = crate::assets::AssetRoots::resolve(None);
        if let Some(skeleton) = load_gta_skeleton(&roots.legacy) {
            assert!(skeleton.len() > 300, "bones {}", skeleton.len());
            assert!(skeleton.is_valid());
            assert!(skeleton.bone_index("SKEL_L_UpperArm").is_some());
            assert!(skeleton.bone_index("SKEL_Pelvis").is_some());
        }
    }
}
