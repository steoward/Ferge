//! GTA 5 humanoid skeleton (`SKEL_*`) used as a retargeting target.
//!
//! [`load_gta_skeleton`] reads the real bind pose and hierarchy from a local
//! `.yft` fragment. [`gta_humanoid_skeleton`] is an approximate T-pose fallback
//! built from the documented hierarchy when no asset is available.

use std::collections::HashSet;

use ow_animation::{canonical_bone, HumanoidBone, Skeleton};
use ow_math::{Quat, Transform, Vec3};

/// Character fragment candidates, relative to an asset root.
const FRAGMENT_CANDIDATES: [&str; 3] = [
    "raw_gta/models/player_zero.yft",
    "raw_gta/models/player_two.yft",
    "extracted/cutspeds_loose/levels/gta5/generic/cutspeds.rpf/cs_brad.yft",
];

/// Minimum bone count for a recovered character skeleton.
const MIN_HUMANOID_BONES: usize = 20;

/// Humanoid joints a recovered skeleton must provide to be usable as a
/// retargeting target. Toes, fingers and helper bones are optional, but the
/// torso chain (four spine joints and the neck) is not: without it the retarget
/// has nothing to drive the chest, neck and head from.
const REQUIRED_HUMANOID_JOINTS: [HumanoidBone; 19] = [
    HumanoidBone::Pelvis,
    HumanoidBone::Spine0,
    HumanoidBone::Spine1,
    HumanoidBone::Spine2,
    HumanoidBone::Spine3,
    HumanoidBone::Neck,
    HumanoidBone::Head,
    HumanoidBone::LeftUpperArm,
    HumanoidBone::LeftForearm,
    HumanoidBone::LeftHand,
    HumanoidBone::RightUpperArm,
    HumanoidBone::RightForearm,
    HumanoidBone::RightHand,
    HumanoidBone::LeftThigh,
    HumanoidBone::LeftCalf,
    HumanoidBone::LeftFoot,
    HumanoidBone::RightThigh,
    HumanoidBone::RightCalf,
    HumanoidBone::RightFoot,
];

/// Reads a real GTA character skeleton from the first available `.yft`.
///
/// Returns `None` when no fragment exists or its bone array cannot be
/// recovered as a complete humanoid, in which case callers fall back to
/// [`gta_humanoid_skeleton`].
pub fn load_gta_skeleton(assets_root: &std::path::Path) -> Option<Skeleton> {
    FRAGMENT_CANDIDATES
        .iter()
        .find_map(|relative| load_gta_skeleton_from(&assets_root.join(relative)))
}

/// Reads one character fragment and converts its recovered skeleton.
///
/// Returns `None` when the fragment is missing or undecodable, or when the
/// recovered bone array is not a complete, finite humanoid.
pub fn load_gta_skeleton_from(fragment: &std::path::Path) -> Option<Skeleton> {
    if !fragment.is_file() {
        return None;
    }
    let bytes = std::fs::read(fragment).ok()?;
    let image = ow_asset::rage::RageImage::decode(&bytes).ok()?;
    let rage = ow_asset::rage::RageSkeleton::parse_fragment(&image).ok()?;
    skeleton_from_rage(&rage)
}

/// Converts a recovered RAGE skeleton, keeping it only when it is a valid,
/// finite, complete humanoid.
fn skeleton_from_rage(rage: &ow_asset::rage::RageSkeleton) -> Option<Skeleton> {
    if rage.bones.len() < MIN_HUMANOID_BONES {
        return None;
    }
    let skeleton = ow_asset::rage_bridge::rage_skeleton(rage);
    if !skeleton.is_valid()
        || !skeleton.bones.iter().all(|bone| {
            transform_is_finite(&bone.bind_local)
                && transform_is_finite(&bone.bind_model)
                && transform_is_finite(&bone.inverse_bind)
        })
    {
        return None;
    }
    let joints = humanoid_joints(&skeleton);
    REQUIRED_HUMANOID_JOINTS
        .iter()
        .all(|joint| joints.contains(joint))
        .then_some(skeleton)
}

/// Whether every component of `transform` is finite.
pub(crate) fn transform_is_finite(transform: &Transform) -> bool {
    [
        transform.position.x,
        transform.position.y,
        transform.position.z,
        transform.rotation.x,
        transform.rotation.y,
        transform.rotation.z,
        transform.rotation.w,
        transform.scale.x,
        transform.scale.y,
        transform.scale.z,
    ]
    .into_iter()
    .all(f32::is_finite)
}

/// The distinct humanoid joints named anywhere in `skeleton`.
fn humanoid_joints(skeleton: &Skeleton) -> HashSet<HumanoidBone> {
    skeleton
        .bones
        .iter()
        .filter_map(|bone| canonical_bone(&bone.name))
        .collect()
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
    use std::collections::HashMap;

    use super::*;
    use ow_animation::{skeleton::NO_PARENT, BoneMapping};
    use ow_asset::rage::{BoneChannelMask, RageBone, RageSkeleton};
    use ow_math::Vec4;

    /// A RAGE bone carrying an engine bind transform.
    fn rage_bone(index: usize, parent: Option<usize>, name: &str, bind_local: Transform) -> RageBone {
        RageBone {
            name: Some(name.to_string()),
            tag: 0,
            index: index as u32,
            parent_index: parent.map_or(-1, |parent| parent as i32),
            sibling_index: -1,
            channel_mask: BoneChannelMask(0),
            translation: bind_local.position,
            rotation: Vec4::new(
                bind_local.rotation.x,
                bind_local.rotation.y,
                bind_local.rotation.z,
                bind_local.rotation.w,
            ),
            scale: bind_local.scale,
        }
    }

    /// A RAGE bone array mirroring an engine skeleton's hierarchy and bind pose.
    fn rage_from_skeleton(skeleton: &Skeleton) -> RageSkeleton {
        let bones = skeleton
            .bones
            .iter()
            .enumerate()
            .map(|(index, bone)| {
                let parent = (bone.parent != NO_PARENT).then_some(bone.parent as usize);
                rage_bone(index, parent, &bone.name, bone.bind_local)
            })
            .collect();
        RageSkeleton { bones }
    }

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

        let mut names = HashSet::new();
        for bone in &skeleton.bones {
            assert!(names.insert(bone.name.as_str()), "duplicate bone name {}", bone.name);
        }
        assert_eq!(skeleton.bones.iter().filter(|bone| bone.is_root()).count(), 1);
        assert!(skeleton.bones.iter().all(|bone| {
            transform_is_finite(&bone.bind_local)
                && transform_is_finite(&bone.bind_model)
                && transform_is_finite(&bone.inverse_bind)
        }));
    }

    #[test]
    fn fallback_skeleton_provides_every_humanoid_joint_exactly_once() {
        let skeleton = gta_humanoid_skeleton();
        let mut targets: HashMap<HumanoidBone, usize> = HashMap::new();
        for (index, bone) in skeleton.bones.iter().enumerate() {
            if let Some(joint) = canonical_bone(&bone.name) {
                if let Some(previous) = targets.insert(joint, index) {
                    panic!("duplicate target for {joint:?}: {previous} and {index}");
                }
            }
        }
        for joint in REQUIRED_HUMANOID_JOINTS {
            assert!(targets.contains_key(&joint), "missing {joint:?}");
        }
    }

    #[test]
    fn fallback_maps_to_itself_without_duplicate_targets() {
        let skeleton = gta_humanoid_skeleton();
        let mapping = BoneMapping::humanoid(&skeleton, &skeleton);
        assert!(!mapping.is_empty());

        let mut targets: Vec<usize> = mapping.pairs.iter().map(|&(_, target)| target).collect();
        let count = targets.len();
        targets.sort_unstable();
        targets.dedup();
        assert_eq!(targets.len(), count, "two sources mapped to one target");
        for (source, target) in mapping.pairs {
            assert_eq!(source, target, "a humanoid bone should map to itself");
        }
    }

    #[test]
    fn humanoid_lookup_is_case_and_alias_insensitive() {
        let skeleton = gta_humanoid_skeleton();
        for bone in &skeleton.bones {
            let identity = canonical_bone(&bone.name);
            assert_eq!(identity, canonical_bone(&bone.name.to_ascii_lowercase()), "{}", bone.name);
            assert_eq!(identity, canonical_bone(&bone.name.to_ascii_uppercase()), "{}", bone.name);
        }
        assert_eq!(canonical_bone("SKEL_Neck"), canonical_bone("SKEL_Neck_1"));
        assert_eq!(canonical_bone("SKEL_Neck"), Some(HumanoidBone::Neck));
    }

    #[test]
    fn recovered_skeleton_must_be_a_complete_finite_humanoid() {
        let rage = rage_from_skeleton(&gta_humanoid_skeleton());
        assert!(skeleton_from_rage(&rage).is_some(), "the fallback humanoid should be accepted");

        let mut too_short = rage.clone();
        too_short.bones.truncate(MIN_HUMANOID_BONES - 1);
        assert!(skeleton_from_rage(&too_short).is_none(), "a truncated bone array is not usable");

        let mut non_humanoid = rage.clone();
        for bone in &mut non_humanoid.bones {
            bone.name = Some(format!("PROP_{}", bone.index));
        }
        assert!(
            skeleton_from_rage(&non_humanoid).is_none(),
            "a non-humanoid fragment is not a retarget target"
        );

        let mut missing_limb = rage.clone();
        let hand = missing_limb
            .bones
            .iter_mut()
            .find(|bone| bone.name.as_deref() == Some("SKEL_R_Hand"))
            .expect("right hand");
        hand.name = Some("PROP_R_Hand".to_string());
        assert!(skeleton_from_rage(&missing_limb).is_none(), "an incomplete humanoid is rejected");

        let mut non_finite = rage;
        non_finite.bones[1].translation = Vec3::new(f32::NAN, 0.0, 0.0);
        assert!(skeleton_from_rage(&non_finite).is_none(), "non-finite bind transforms are rejected");
    }

    #[test]
    fn recovered_skeleton_requires_the_spine_and_neck_chain() {
        // The torso chain must be in the required set, not just the limbs.
        for joint in [
            HumanoidBone::Spine0,
            HumanoidBone::Spine1,
            HumanoidBone::Spine2,
            HumanoidBone::Spine3,
            HumanoidBone::Neck,
        ] {
            assert!(
                REQUIRED_HUMANOID_JOINTS.contains(&joint),
                "{joint:?} must be required"
            );
        }

        let rage = rage_from_skeleton(&gta_humanoid_skeleton());
        assert!(
            skeleton_from_rage(&rage).is_some(),
            "the fallback humanoid carries the whole torso chain"
        );

        // Each torso joint is load-bearing on its own: drop any one and the
        // fragment is no longer a usable retarget target.
        for name in [
            "SKEL_Spine0",
            "SKEL_Spine1",
            "SKEL_Spine2",
            "SKEL_Spine3",
            "SKEL_Neck_1",
        ] {
            let mut without = rage.clone();
            let bone = without
                .bones
                .iter_mut()
                .find(|bone| bone.name.as_deref() == Some(name))
                .unwrap_or_else(|| panic!("missing {name}"));
            bone.name = Some(format!("BONE_{}", bone.index));
            assert!(
                skeleton_from_rage(&without).is_none(),
                "{name} must be required"
            );
        }
    }

    #[test]
    fn every_available_fragment_candidate_is_accepted() {
        let roots = crate::assets::AssetRoots::resolve(None);
        for relative in FRAGMENT_CANDIDATES {
            let path = roots.legacy.join(relative);
            if !path.is_file() {
                continue;
            }
            assert!(load_gta_skeleton_from(&path).is_some(), "rejected {relative}");
        }
    }

    /// A fragment is arbitrary bytes from the asset tree: a malformed file
    /// must be rejected, never panic, and anything accepted must be a valid
    /// finite skeleton.
    #[test]
    fn malformed_fragments_are_rejected_without_panicking() {
        let directory = std::env::temp_dir();
        let path = directory.join(format!(
            "ferge-gta-rig-hostile-{}.yft",
            std::process::id()
        ));
        let corpus: Vec<Vec<u8>> = vec![
            Vec::new(),
            vec![0u8; 4],
            vec![0u8; 64],
            vec![0xFFu8; 256],
            b"RSC7".to_vec(),
            b"RSC7\x00\x00\x00\x00".to_vec(),
            (0..512).map(|i| i as u8).collect(),
        ];
        for (case, bytes) in corpus.iter().enumerate() {
            std::fs::write(&path, bytes).expect("write the hostile fragment");
            if let Some(skeleton) = load_gta_skeleton_from(&path) {
                assert!(skeleton.is_valid(), "case {case}");
                assert!(
                    skeleton.bones.iter().all(|bone| transform_is_finite(&bone.bind_local)
                        && transform_is_finite(&bone.bind_model)
                        && transform_is_finite(&bone.inverse_bind)),
                    "case {case}"
                );
            }
        }
        // A path that does not exist is the ordinary missing-asset case.
        assert!(load_gta_skeleton_from(&path.with_extension("missing")).is_none());
        std::fs::remove_file(&path).ok();
    }

    /// Recovered bones are attacker-shaped numbers: out-of-range or cyclic
    /// parents, NaN translations, infinite scales, zero quaternions. The
    /// conversion must return a valid finite skeleton or nothing.
    #[test]
    fn hostile_recovered_skeletons_are_rejected_or_valid() {
        let base = rage_from_skeleton(&gta_humanoid_skeleton());
        assert!(skeleton_from_rage(&base).is_some(), "the control must be accepted");

        let mut cases: Vec<RageSkeleton> = Vec::new();
        let mut bad_parent = base.clone();
        bad_parent.bones[1].parent_index = i32::MAX;
        cases.push(bad_parent);
        let mut cycle = base.clone();
        cycle.bones[0].parent_index = 1;
        cases.push(cycle);
        let mut nan_translation = base.clone();
        nan_translation.bones[2].translation = Vec3::new(f32::NAN, 0.0, 0.0);
        cases.push(nan_translation);
        let mut inf_scale = base.clone();
        inf_scale.bones[3].scale = Vec3::splat(f32::INFINITY);
        cases.push(inf_scale);
        let mut nan_rotation = base.clone();
        nan_rotation.bones[4].rotation = Vec4::new(f32::NAN, 0.0, 0.0, 1.0);
        cases.push(nan_rotation);
        let mut zero_scale = base.clone();
        zero_scale.bones[5].scale = Vec3::ZERO;
        cases.push(zero_scale);
        let mut truncated = base.clone();
        truncated.bones.truncate(MIN_HUMANOID_BONES - 1);
        cases.push(truncated);

        for (case, rage) in cases.iter().enumerate() {
            if let Some(skeleton) = skeleton_from_rage(rage) {
                assert!(skeleton.is_valid(), "case {case}");
                assert!(
                    skeleton.bones.iter().all(|bone| transform_is_finite(&bone.bind_local)
                        && transform_is_finite(&bone.bind_model)
                        && transform_is_finite(&bone.inverse_bind)),
                    "case {case}: a non-finite skeleton was accepted"
                );
                let joints = humanoid_joints(&skeleton);
                for joint in REQUIRED_HUMANOID_JOINTS {
                    assert!(joints.contains(&joint), "case {case}: missing {joint:?}");
                }
            }
        }
    }

    #[test]
    fn real_fragment_skeleton_loads_when_available() {
        let roots = crate::assets::AssetRoots::resolve(None);
        let Some(skeleton) = load_gta_skeleton(&roots.legacy) else {
            return;
        };
        assert!(skeleton.len() > 300, "bones {}", skeleton.len());
        assert!(skeleton.is_valid());
        assert!(skeleton.bone_index("SKEL_L_UpperArm").is_some());
        assert!(skeleton.bone_index("SKEL_Pelvis").is_some());
        assert!(skeleton.bones.iter().all(|bone| {
            transform_is_finite(&bone.bind_local)
                && transform_is_finite(&bone.bind_model)
                && transform_is_finite(&bone.inverse_bind)
        }));

        let joints = humanoid_joints(&skeleton);
        for joint in REQUIRED_HUMANOID_JOINTS {
            assert!(joints.contains(&joint), "missing {joint:?}");
        }

        // Helper bones (IK_Head, FACIAL_*, RB_Neck) share humanoid identities, so
        // the mapping must resolve each identity to its first (SKEL_) bone.
        let mapping = BoneMapping::humanoid(&skeleton, &skeleton);
        let mut targets = HashSet::new();
        for (source, target) in mapping.pairs {
            let joint = canonical_bone(&skeleton.bones[source].name).expect("mapped source is humanoid");
            let first = skeleton
                .bones
                .iter()
                .position(|bone| canonical_bone(&bone.name) == Some(joint))
                .expect("joint exists");
            assert_eq!(target, first, "{joint:?} mapped to a helper bone");
            assert!(targets.insert(target), "duplicate target {target}");
        }
    }
}
