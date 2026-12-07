//! Skeleton retargeting by humanoid bone matching.
//!
//! Two rigs rarely share rest orientations or proportions. Retargeting here
//! transfers the **global rotational delta** of the source from its rest pose
//! onto the target's rest pose, then solves the target local transforms:
//!
//! ```text
//! delta   = source_now * source_rest^-1
//! desired = delta * target_rest
//! local   = desired * parent_global^-1
//! ```
//!
//! This handles Mixamo (`mixamorig:*`) -> GTA (`SKEL_*`) rigs whose bones point
//! along different axes, as long as the names can be matched to a common
//! humanoid identity.

use std::collections::HashMap;

use ow_math::{Quat, Transform};

use crate::skeleton::{local_to_model, Skeleton, NO_PARENT};

/// Canonical humanoid joints shared by the naming families.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum HumanoidBone {
    Root,
    Pelvis,
    Spine0,
    Spine1,
    Spine2,
    Spine3,
    Neck,
    Head,
    LeftClavicle,
    RightClavicle,
    LeftUpperArm,
    RightUpperArm,
    LeftForearm,
    RightForearm,
    LeftHand,
    RightHand,
    LeftThigh,
    RightThigh,
    LeftCalf,
    RightCalf,
    LeftFoot,
    RightFoot,
    LeftToe,
    RightToe,
}

/// Resolves a bone name from either family to its humanoid identity.
pub fn canonical_bone(name: &str) -> Option<HumanoidBone> {
    let lower = name.to_ascii_lowercase();
    if lower.starts_with("skel_") {
        canonical_gta(&lower)
    } else {
        canonical_mixamo(&lower)
    }
}

fn side_of(rest: &str) -> Option<bool> {
    // true = left
    if rest.starts_with("l_") || rest.contains("left") {
        Some(true)
    } else if rest.starts_with("r_") || rest.contains("right") {
        Some(false)
    } else {
        None
    }
}

fn canonical_gta(lower: &str) -> Option<HumanoidBone> {
    let rest = lower.strip_prefix("skel_")?;
    let side = side_of(rest);
    let joint = rest.trim_start_matches("l_").trim_start_matches("r_");
    match joint {
        "root" => Some(HumanoidBone::Root),
        "pelvis" => Some(HumanoidBone::Pelvis),
        "spine0" => Some(HumanoidBone::Spine0),
        "spine1" => Some(HumanoidBone::Spine1),
        "spine2" => Some(HumanoidBone::Spine2),
        "spine3" => Some(HumanoidBone::Spine3),
        "neck_1" | "neck" => Some(HumanoidBone::Neck),
        "head" => Some(HumanoidBone::Head),
        _ => match (side, joint) {
            (Some(true), "clavicle") => Some(HumanoidBone::LeftClavicle),
            (Some(false), "clavicle") => Some(HumanoidBone::RightClavicle),
            (Some(true), "upperarm") => Some(HumanoidBone::LeftUpperArm),
            (Some(false), "upperarm") => Some(HumanoidBone::RightUpperArm),
            (Some(true), "forearm") => Some(HumanoidBone::LeftForearm),
            (Some(false), "forearm") => Some(HumanoidBone::RightForearm),
            (Some(true), "hand") => Some(HumanoidBone::LeftHand),
            (Some(false), "hand") => Some(HumanoidBone::RightHand),
            (Some(true), "thigh") => Some(HumanoidBone::LeftThigh),
            (Some(false), "thigh") => Some(HumanoidBone::RightThigh),
            (Some(true), "calf") => Some(HumanoidBone::LeftCalf),
            (Some(false), "calf") => Some(HumanoidBone::RightCalf),
            (Some(true), "foot") => Some(HumanoidBone::LeftFoot),
            (Some(false), "foot") => Some(HumanoidBone::RightFoot),
            (Some(true), "toe0") => Some(HumanoidBone::LeftToe),
            (Some(false), "toe0") => Some(HumanoidBone::RightToe),
            _ => None,
        },
    }
}

fn canonical_mixamo(lower: &str) -> Option<HumanoidBone> {
    if lower.contains("headtop") || lower.contains("end") {
        return None;
    }
    let side = side_of(lower);
    // Fingers are intentionally not part of the humanoid identity yet.
    if lower.contains("finger") || lower.contains("thumb") || lower.contains("index") {
        return None;
    }
    if lower.contains("hips") {
        return Some(HumanoidBone::Pelvis);
    }
    if lower.contains("spine") {
        // Mixamo has Spine, Spine1, Spine2; GTA has four spine bones.
        let index = lower
            .chars()
            .rfind(|c| c.is_ascii_digit())
            .and_then(|c| c.to_digit(10))
            .unwrap_or(0) as usize;
        return Some(match index {
            0 => HumanoidBone::Spine0,
            1 => HumanoidBone::Spine1,
            _ => HumanoidBone::Spine2,
        });
    }
    if lower.contains("neck") {
        return Some(HumanoidBone::Neck);
    }
    if lower.contains("head") {
        return Some(HumanoidBone::Head);
    }
    if lower.contains("shoulder") || lower.contains("clavicle") {
        return match side {
            Some(true) => Some(HumanoidBone::LeftClavicle),
            Some(false) => Some(HumanoidBone::RightClavicle),
            None => None,
        };
    }
    if lower.contains("forearm") {
        return match side {
            Some(true) => Some(HumanoidBone::LeftForearm),
            Some(false) => Some(HumanoidBone::RightForearm),
            None => None,
        };
    }
    if lower.contains("upperarm") || lower.contains("arm") {
        return match side {
            Some(true) => Some(HumanoidBone::LeftUpperArm),
            Some(false) => Some(HumanoidBone::RightUpperArm),
            None => None,
        };
    }
    if lower.contains("hand") {
        return match side {
            Some(true) => Some(HumanoidBone::LeftHand),
            Some(false) => Some(HumanoidBone::RightHand),
            None => None,
        };
    }
    if lower.contains("upleg") || lower.contains("thigh") {
        return match side {
            Some(true) => Some(HumanoidBone::LeftThigh),
            Some(false) => Some(HumanoidBone::RightThigh),
            None => None,
        };
    }
    if lower.contains("leg") || lower.contains("calf") {
        return match side {
            Some(true) => Some(HumanoidBone::LeftCalf),
            Some(false) => Some(HumanoidBone::RightCalf),
            None => None,
        };
    }
    if lower.contains("foot") {
        return match side {
            Some(true) => Some(HumanoidBone::LeftFoot),
            Some(false) => Some(HumanoidBone::RightFoot),
            None => None,
        };
    }
    if lower.contains("toe") {
        return match side {
            Some(true) => Some(HumanoidBone::LeftToe),
            Some(false) => Some(HumanoidBone::RightToe),
            None => None,
        };
    }
    None
}

/// Matched source/target bone pairs, ordered by target bone index.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BoneMapping {
    pub pairs: Vec<(usize, usize)>,
}

impl BoneMapping {
    /// Matches the humanoid bones of two skeletons by canonical identity.
    pub fn humanoid(source: &Skeleton, target: &Skeleton) -> Self {
        let mut targets: HashMap<HumanoidBone, usize> = HashMap::new();
        for (index, bone) in target.bones.iter().enumerate() {
            if let Some(canonical) = canonical_bone(&bone.name) {
                targets.entry(canonical).or_insert(index);
            }
        }
        let mut pairs = Vec::new();
        for (index, bone) in source.bones.iter().enumerate() {
            if let Some(canonical) = canonical_bone(&bone.name) {
                if let Some(&target_index) = targets.get(&canonical) {
                    pairs.push((index, target_index));
                }
            }
        }
        pairs.sort_by_key(|pair| pair.1);
        pairs.dedup_by_key(|pair| pair.1);
        Self { pairs }
    }

    pub fn len(&self) -> usize {
        self.pairs.len()
    }

    pub fn is_empty(&self) -> bool {
        self.pairs.is_empty()
    }
}

/// Transfers a source pose onto the target rig.
///
/// Unmapped target bones keep their bind local transform. Root translation is
/// carried over scaled by `root_motion_scale`.
pub fn retarget_pose(
    source: &Skeleton,
    source_locals: &[Transform],
    target: &Skeleton,
    mapping: &BoneMapping,
    root_motion_scale: f32,
) -> Vec<Transform> {
    let source_global = local_to_model(source, source_locals);
    let mut target_locals: Vec<Transform> =
        target.bones.iter().map(|bone| bone.bind_local).collect();
    let mut target_global: Vec<Transform> =
        target.bones.iter().map(|bone| bone.bind_model).collect();

    for &(source_index, target_index) in &mapping.pairs {
        if source_index >= source_global.len() || target_index >= target_locals.len() {
            continue;
        }
        let source_rest = source.bones[source_index].bind_model;
        let source_now = source_global[source_index];
        let target_rest = target.bones[target_index].bind_model;

        // Global rotational delta from the source rest to its current pose.
        let delta = source_now.rotation * source_rest.rotation.conjugate();
        let desired = (delta * target_rest.rotation).normalize();

        let parent = target.bones[target_index].parent;
        let parent_rotation = if parent == NO_PARENT {
            Quat::IDENTITY
        } else {
            target_global[parent as usize].rotation
        };
        target_locals[target_index].rotation =
            (desired * parent_rotation.conjugate()).normalize();

        if parent == NO_PARENT {
            let root_delta = source_now.position - source_rest.position;
            target_locals[target_index].position =
                target_rest.position + root_delta * root_motion_scale;
        }

        target_global[target_index] = if parent == NO_PARENT {
            target_locals[target_index]
        } else {
            target_global[parent as usize] * target_locals[target_index]
        };
    }

    target_locals
}

#[cfg(test)]
mod tests {
    use super::*;
    use ow_math::Vec3;

    fn chain(names: &[(&str, Vec3)]) -> Skeleton {
        let mut skeleton = Skeleton::new();
        let root = skeleton.add_root(names[0].0);
        skeleton.bones[root].bind_local.position = names[0].1;
        let mut parent = root;
        for (name, position) in &names[1..] {
            parent = skeleton.add_child(*name, parent);
            skeleton.bones[parent].bind_local.position = *position;
        }
        skeleton.recompute_bind_pose();
        skeleton
    }

    #[test]
    fn names_from_both_families_map_to_the_same_identity() {
        for (mixamo, gta, expected) in [
            ("mixamorig:Hips", "SKEL_Pelvis", HumanoidBone::Pelvis),
            ("mixamorig:Spine2", "SKEL_Spine2", HumanoidBone::Spine2),
            ("mixamorig:LeftArm", "SKEL_L_UpperArm", HumanoidBone::LeftUpperArm),
            ("mixamorig:RightForeArm", "SKEL_R_Forearm", HumanoidBone::RightForearm),
            ("mixamorig:LeftUpLeg", "SKEL_L_Thigh", HumanoidBone::LeftThigh),
            ("mixamorig:LeftLeg", "SKEL_L_Calf", HumanoidBone::LeftCalf),
            ("mixamorig:LeftFoot", "SKEL_L_Foot", HumanoidBone::LeftFoot),
        ] {
            assert_eq!(canonical_bone(mixamo), Some(expected), "{mixamo}");
            assert_eq!(canonical_bone(gta), Some(expected), "{gta}");
        }
        assert_eq!(canonical_bone("mixamorig:HeadTop_End"), None);
        assert_eq!(canonical_bone("mixamorig:LeftHandIndex1"), None);
    }

    #[test]
    fn humanoid_mapping_pairs_by_identity() {
        let source = chain(&[
            ("mixamorig:Hips", Vec3::ZERO),
            ("mixamorig:LeftArm", Vec3::new(1.0, 0.0, 0.0)),
            ("mixamorig:Head", Vec3::new(0.0, 1.0, 0.0)),
        ]);
        let target = chain(&[
            ("SKEL_ROOT", Vec3::ZERO),
            ("SKEL_Pelvis", Vec3::new(0.0, 1.0, 0.0)),
            ("SKEL_L_UpperArm", Vec3::new(0.2, 0.0, 0.0)),
        ]);
        let mapping = BoneMapping::humanoid(&source, &target);
        assert_eq!(mapping.len(), 2);
        assert!(mapping.pairs.contains(&(0, 1)));
        assert!(mapping.pairs.contains(&(1, 2)));
    }

    #[test]
    fn global_delta_survives_different_rest_orientations() {
        let source = chain(&[
            ("mixamorig:Hips", Vec3::ZERO),
            ("mixamorig:LeftArm", Vec3::new(1.0, 0.0, 0.0)),
        ]);
        let mut target = chain(&[
            ("SKEL_Pelvis", Vec3::ZERO),
            ("SKEL_L_UpperArm", Vec3::new(0.0, 1.0, 0.0)),
        ]);
        // The GTA-like arm bone is authored rotated 90 degrees around Z.
        target.bones[1].bind_local.rotation =
            Quat::from_axis_angle(Vec3::new(0.0, 0.0, 1.0), std::f32::consts::FRAC_PI_2);
        target.recompute_bind_pose();

        let mapping = BoneMapping::humanoid(&source, &target);
        assert_eq!(mapping.pairs, vec![(0, 0), (1, 1)]);

        let mut locals: Vec<Transform> = source.bones.iter().map(|b| b.bind_local).collect();
        locals[1].rotation =
            Quat::from_axis_angle(Vec3::new(0.0, 0.0, 1.0), std::f32::consts::FRAC_PI_2);
        let retargeted = retarget_pose(&source, &locals, &target, &mapping, 1.0);
        let global = local_to_model(&target, &retargeted);

        // Source rotated +90Z; the target arm must inherit that delta on top
        // of its own rest orientation (90Z), ending at 180Z: +X -> -X.
        let direction = global[1].rotation.rotate_vector(Vec3::RIGHT);
        assert!(
            (direction - Vec3::new(-1.0, 0.0, 0.0)).length() < 1.0e-3,
            "direction {direction:?}"
        );
    }

    #[test]
    fn unmapped_bones_keep_their_bind_local() {
        let source = chain(&[("mixamorig:Hips", Vec3::ZERO), ("mixamorig:LeftArm", Vec3::new(1.0, 0.0, 0.0))]);
        let target = chain(&[
            ("SKEL_ROOT", Vec3::ZERO),
            ("SKEL_Pelvis", Vec3::new(0.0, 1.0, 0.0)),
            ("SKEL_L_Finger00", Vec3::new(0.2, 0.0, 0.0)),
        ]);
        let mapping = BoneMapping::humanoid(&source, &target);
        let locals: Vec<Transform> = source.bones.iter().map(|b| b.bind_local).collect();
        let retargeted = retarget_pose(&source, &locals, &target, &mapping, 1.0);
        assert_eq!(retargeted[2].rotation, target.bones[2].bind_local.rotation);
        assert_eq!(retargeted[2].position, target.bones[2].bind_local.position);
    }

    #[test]
    fn root_motion_is_scaled() {
        let source = chain(&[("mixamorig:Hips", Vec3::ZERO)]);
        let target = chain(&[("SKEL_Pelvis", Vec3::new(0.0, 1.0, 0.0))]);
        let mapping = BoneMapping::humanoid(&source, &target);
        let mut locals: Vec<Transform> = source.bones.iter().map(|b| b.bind_local).collect();
        locals[0].position = Vec3::new(2.0, 0.0, 0.0);
        let retargeted = retarget_pose(&source, &locals, &target, &mapping, 0.5);
        assert!((retargeted[0].position - Vec3::new(1.0, 1.0, 0.0)).length() < 1.0e-5);
    }
}
