//! GTA 5 humanoid skeleton (`SKEL_*`) used as a retargeting target.
//!
//! The bone names and parent relationships come from the documented GTA 5
//! character skeleton recovered from real `player_zero.yft` fragments. The
//! rest-pose translations are an approximate T-pose: the fragment's skeleton
//! record pointer chain is not resolvable yet, so the bind pose cannot be read
//! from the resource. Retargeting transfers global rotational deltas, so the
//! approximation affects the resulting proportions, not the transferred motion.

use ow_animation::Skeleton;
use ow_math::{Quat, Transform, Vec3};

fn add(skeleton: &mut Skeleton, name: &str, parent: usize, position: Vec3) -> usize {
    let index = skeleton.add_child(name, parent);
    skeleton.bones[index].bind_local = Transform::new(position, Quat::IDENTITY, Vec3::ONE);
    index
}

/// A ~1.8 m GTA-style humanoid in a T-pose.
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
}
