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
//!
//! ## Matching policy
//!
//! Only core skeleton bones are matched. GTA helper/attachment families
//! (`IK_*`, `FACIAL_*`, `RB_*`, `PH_*`, `MH_*`, `SM_*`, `SPR_*`, `TRAP_*`,
//! `FX_*`, `Bag*`, `Harness_*`) often repeat a humanoid word in their names
//! (`IK_Head`, `RB_Neck_1`), but they are targets/attachments rather than the
//! joints the mesh is skinned to, so they never resolve to a humanoid identity.
//! When a skeleton contains several core bones for one identity, `SKEL_*`
//! wins over `mixamorig:*`, which wins over a generic name, and the rig's
//! primary spelling wins over an alias (e.g. `SKEL_Neck_1` over `SKEL_Neck`).
//!
//! ## Coverage gaps
//!
//! Mixamo has no root joint (its hierarchy starts at `Hips`, which maps to
//! [`HumanoidBone::Pelvis`]) and only three spine bones (`Spine`, `Spine1`,
//! `Spine2`). GTA has `SKEL_ROOT` and four spine bones. When a Mixamo clip is
//! retargeted onto a GTA skeleton:
//!
//! - `Root` has no source bone and keeps its bind transform.
//! - `Spine3` has no source bone and keeps its bind transform; the Mixamo
//!   chest rotation is applied at `Spine2` and still propagates to the neck
//!   through the hierarchy.
//!
//! Both are deliberate one-to-one matches rather than guesses. A source rig
//! that does provide `Root` or `Spine3` is matched normally.

use std::collections::hash_map::Entry;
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
    canonical_candidate(name).map(|(bone, _)| bone)
}

/// Resolves a bone name to its identity plus a family preference rank.
///
/// Lower ranks win when several bones resolve to the same identity:
/// `0` = GTA core (`SKEL_*`), `1` = Mixamo (`mixamorig:*`), `2` = generic.
/// Helper families are rejected before matching.
fn canonical_candidate(name: &str) -> Option<(HumanoidBone, BoneRank)> {
    let lower = name.to_ascii_lowercase();
    if is_helper_family(&lower) {
        return None;
    }
    let (bone, family) = if lower.starts_with("skel_") {
        (canonical_gta(&lower)?, 0)
    } else if lower.starts_with("mixamorig:") {
        (canonical_mixamo(&lower)?, 1)
    } else {
        (canonical_mixamo(&lower)?, 2)
    };
    Some((
        bone,
        BoneRank {
            family,
            variant: bone_variant(&lower),
        },
    ))
}

/// Ordering key for bones that resolve to the same humanoid identity.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct BoneRank {
    /// Lower is better: GTA core, then Mixamo, then a generic name.
    family: u8,
    /// Lower is better: the rig's primary spelling of a joint beats an alias.
    variant: u8,
}

/// Within a family, prefer the joint spelling the real rigs use.
///
/// GTA names its deforming neck joint `SKEL_Neck_1`; the bare `SKEL_Neck` is
/// only an alias. Every other joint has a single spelling today.
fn bone_variant(lower: &str) -> u8 {
    if lower == "skel_neck" {
        1
    } else {
        0
    }
}

/// Whether `lower` belongs to a GTA helper/attachment family rather than the
/// deforming core skeleton.
///
/// These bones may share a joint word with the core skeleton (`IK_Head`,
/// `RB_Neck_1`, `FACIAL_*`) but are never the joint a mesh is skinned to.
fn is_helper_family(lower: &str) -> bool {
    const HELPER_PREFIXES: [&str; 11] = [
        "facial_", "ik_", "ph_", "mh_", "sm_", "spr_", "rb_", "trap_", "fx_", "bag", "harness_",
    ];
    HELPER_PREFIXES
        .iter()
        .any(|prefix| lower.starts_with(prefix))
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
    if lower == "root" || lower.ends_with(":root") || lower.ends_with("|root") {
        return Some(HumanoidBone::Root);
    }
    if lower.contains("hips") {
        return Some(HumanoidBone::Pelvis);
    }
    if lower.contains("spine") {
        // Mixamo has Spine, Spine1, Spine2; GTA has four spine bones, so the
        // third Mixamo spine drives GTA Spine2 and Spine3 keeps its bind
        // pose. A longer source chain drives Spine3 directly.
        let index = lower
            .chars()
            .rfind(|c| c.is_ascii_digit())
            .and_then(|c| c.to_digit(10))
            .unwrap_or(0) as usize;
        return Some(match index {
            0 => HumanoidBone::Spine0,
            1 => HumanoidBone::Spine1,
            2 => HumanoidBone::Spine2,
            _ => HumanoidBone::Spine3,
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
    ///
    /// Each identity is paired at most once. Helper bones are ignored, and
    /// when several core bones share an identity the best family wins
    /// (`SKEL_*` over `mixamorig:*` over a generic name), then the preferred
    /// spelling, regardless of the order the bones appear in.
    pub fn humanoid(source: &Skeleton, target: &Skeleton) -> Self {
        let sources = best_humanoid_bones(source);
        let targets = best_humanoid_bones(target);
        let mut pairs: Vec<(usize, usize)> = sources
            .iter()
            .filter_map(|(joint, &source_index)| {
                targets
                    .get(joint)
                    .map(|&target_index| (source_index, target_index))
            })
            .collect();
        pairs.sort_by_key(|pair| pair.1);
        Self { pairs }
    }

    pub fn len(&self) -> usize {
        self.pairs.len()
    }

    pub fn is_empty(&self) -> bool {
        self.pairs.is_empty()
    }
}

/// The preferred bone index for every humanoid identity in `skeleton`.
///
/// Candidates are ordered by [`BoneRank`], then by name, then by bone index,
/// so the choice does not depend on the order the skeleton lists its bones.
/// Helper families can never win over core bones.
fn best_humanoid_bones(skeleton: &Skeleton) -> HashMap<HumanoidBone, usize> {
    let mut best: HashMap<HumanoidBone, (BoneRank, &str, usize)> = HashMap::new();
    for (index, bone) in skeleton.bones.iter().enumerate() {
        let Some((joint, rank)) = canonical_candidate(&bone.name) else {
            continue;
        };
        let candidate = (rank, bone.name.as_str(), index);
        match best.entry(joint) {
            Entry::Vacant(entry) => {
                entry.insert(candidate);
            }
            Entry::Occupied(mut entry) => {
                if candidate < *entry.get() {
                    entry.insert(candidate);
                }
            }
        }
    }
    best.into_iter()
        .map(|(joint, (_, _, index))| (joint, index))
        .collect()
}

/// Transfers a source pose onto the target rig.
///
/// Unmapped target bones keep their bind local transform. Root translation is
/// carried over scaled by `root_motion_scale`; a non-finite scale is treated as
/// `1.0`, because a NaN there would poison the root position and every child
/// transform through the parent chain.
pub fn retarget_pose(
    source: &Skeleton,
    source_locals: &[Transform],
    target: &Skeleton,
    mapping: &BoneMapping,
    root_motion_scale: f32,
) -> Vec<Transform> {
    let root_motion_scale = if root_motion_scale.is_finite() {
        root_motion_scale
    } else {
        1.0
    };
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

    /// Name of the target bone paired with `source_name`, if any.
    fn mapped_target_name(
        source: &Skeleton,
        target: &Skeleton,
        source_name: &str,
    ) -> Option<String> {
        let mapping = BoneMapping::humanoid(source, target);
        let source_index = source.bone_index(source_name)?;
        let &(_, target_index) = mapping
            .pairs
            .iter()
            .find(|&&(index, _)| index == source_index)?;
        Some(target.bones[target_index].name.clone())
    }

    #[test]
    fn helper_bone_families_are_never_humanoid() {
        for name in [
            "IK_Head",
            "IK_L_Hand",
            "FACIAL_JAW",
            "FACIAL_L_EyelidUpper",
            "RB_Neck_1",
            "RB_Neck",
            "PH_Head",
            "MH_Head",
            "SM_Head",
            "SPR_Head",
            "TRAP_Head",
            "FX_Head",
            "Bag_Head",
            "Harness_Head",
        ] {
            assert_eq!(canonical_bone(name), None, "{name}");
            assert_eq!(canonical_bone(&name.to_ascii_lowercase()), None, "{name}");
        }

        // Core bones with the same joint word still resolve.
        assert_eq!(canonical_bone("SKEL_Head"), Some(HumanoidBone::Head));
        assert_eq!(canonical_bone("mixamorig:Head"), Some(HumanoidBone::Head));
    }

    #[test]
    fn duplicate_targets_prefer_core_bones_regardless_of_order() {
        let source = chain(&[
            ("mixamorig:Hips", Vec3::ZERO),
            ("mixamorig:Neck", Vec3::new(0.0, 0.2, 0.0)),
            ("mixamorig:Head", Vec3::new(0.0, 0.1, 0.0)),
        ]);

        let helper_first = chain(&[
            ("IK_Head", Vec3::ZERO),
            ("RB_Neck_1", Vec3::new(0.0, 0.1, 0.0)),
            ("RB_Neck", Vec3::new(0.0, 0.1, 0.0)),
            ("FACIAL_JAW", Vec3::new(0.0, 0.1, 0.0)),
            ("SKEL_ROOT", Vec3::ZERO),
            ("SKEL_Pelvis", Vec3::new(0.0, 1.0, 0.0)),
            ("SKEL_Neck_1", Vec3::new(0.0, 0.2, 0.0)),
            ("SKEL_Head", Vec3::new(0.0, 0.1, 0.0)),
        ]);
        let core_first = chain(&[
            ("SKEL_ROOT", Vec3::ZERO),
            ("SKEL_Pelvis", Vec3::new(0.0, 1.0, 0.0)),
            ("SKEL_Neck_1", Vec3::new(0.0, 0.2, 0.0)),
            ("SKEL_Head", Vec3::new(0.0, 0.1, 0.0)),
            ("IK_Head", Vec3::new(0.0, 0.1, 0.0)),
            ("RB_Neck_1", Vec3::new(0.0, 0.1, 0.0)),
            ("RB_Neck", Vec3::new(0.0, 0.1, 0.0)),
            ("FACIAL_JAW", Vec3::new(0.0, 0.1, 0.0)),
        ]);

        for target in [&helper_first, &core_first] {
            assert_eq!(
                mapped_target_name(&source, target, "mixamorig:Head").as_deref(),
                Some("SKEL_Head")
            );
            assert_eq!(
                mapped_target_name(&source, target, "mixamorig:Neck").as_deref(),
                Some("SKEL_Neck_1")
            );

            // Helper bones never appear on either side of a pair.
            let mapping = BoneMapping::humanoid(&source, target);
            for &(source_index, target_index) in &mapping.pairs {
                assert!(
                    canonical_bone(&source.bones[source_index].name).is_some(),
                    "helper source {}",
                    source.bones[source_index].name
                );
                assert!(
                    canonical_bone(&target.bones[target_index].name).is_some(),
                    "helper target {}",
                    target.bones[target_index].name
                );
            }
        }

        // A helper-only source provides no humanoid bones at all.
        let helper_only = chain(&[
            ("IK_Head", Vec3::ZERO),
            ("RB_Neck", Vec3::new(0.0, 0.1, 0.0)),
        ]);
        assert!(BoneMapping::humanoid(&helper_only, &helper_first).is_empty());

        // Same-family duplicates are order independent too: the primary
        // spelling SKEL_Neck_1 wins over the SKEL_Neck alias in both orders.
        let alias_after = chain(&[
            ("SKEL_Pelvis", Vec3::ZERO),
            ("SKEL_Neck_1", Vec3::new(0.0, 0.1, 0.0)),
            ("SKEL_Neck", Vec3::new(0.0, 0.1, 0.0)),
        ]);
        let alias_before = chain(&[
            ("SKEL_Pelvis", Vec3::ZERO),
            ("SKEL_Neck", Vec3::new(0.0, 0.1, 0.0)),
            ("SKEL_Neck_1", Vec3::new(0.0, 0.1, 0.0)),
        ]);
        for target in [&alias_after, &alias_before] {
            assert_eq!(
                mapped_target_name(&source, target, "mixamorig:Neck").as_deref(),
                Some("SKEL_Neck_1")
            );
        }
    }

    #[test]
    fn mixamo_source_leaves_gta_root_and_spine3_undriven() {
        let source = chain(&[
            ("mixamorig:Hips", Vec3::ZERO),
            ("mixamorig:Spine", Vec3::new(0.0, 0.1, 0.0)),
            ("mixamorig:Spine1", Vec3::new(0.0, 0.1, 0.0)),
            ("mixamorig:Spine2", Vec3::new(0.0, 0.1, 0.0)),
            ("mixamorig:Neck", Vec3::new(0.0, 0.1, 0.0)),
            ("mixamorig:Head", Vec3::new(0.0, 0.1, 0.0)),
        ]);
        let target = chain(&[
            ("SKEL_ROOT", Vec3::ZERO),
            ("SKEL_Pelvis", Vec3::new(0.0, 1.0, 0.0)),
            ("SKEL_Spine0", Vec3::new(0.0, 0.1, 0.0)),
            ("SKEL_Spine1", Vec3::new(0.0, 0.1, 0.0)),
            ("SKEL_Spine2", Vec3::new(0.0, 0.1, 0.0)),
            ("SKEL_Spine3", Vec3::new(0.0, 0.1, 0.0)),
            ("SKEL_Neck_1", Vec3::new(0.0, 0.1, 0.0)),
            ("SKEL_Head", Vec3::new(0.0, 0.1, 0.0)),
        ]);

        let mapping = BoneMapping::humanoid(&source, &target);
        let mapped: std::collections::HashSet<usize> =
            mapping.pairs.iter().map(|&(_, target)| target).collect();
        let root = target.bone_index("SKEL_ROOT").expect("root");
        let spine3 = target.bone_index("SKEL_Spine3").expect("spine3");
        for name in [
            "SKEL_Pelvis",
            "SKEL_Spine0",
            "SKEL_Spine1",
            "SKEL_Spine2",
            "SKEL_Neck_1",
            "SKEL_Head",
        ] {
            assert!(
                mapped.contains(&target.bone_index(name).expect(name)),
                "missing {name}"
            );
        }
        assert!(!mapped.contains(&root), "Mixamo has no root source");
        assert!(!mapped.contains(&spine3), "Mixamo has only three spines");

        // Unmapped bones keep their bind locals through a retarget.
        let mut locals: Vec<Transform> = source.bones.iter().map(|b| b.bind_local).collect();
        locals[5].rotation = Quat::from_axis_angle(Vec3::new(0.0, 0.0, 1.0), 0.4);
        let retargeted = retarget_pose(&source, &locals, &target, &mapping, 1.0);
        assert_eq!(retargeted[root], target.bones[root].bind_local);
        assert_eq!(retargeted[spine3], target.bones[spine3].bind_local);

        // A source that does provide a root and a fourth spine is matched.
        let four_spine_source = chain(&[
            ("Root", Vec3::ZERO),
            ("mixamorig:Hips", Vec3::new(0.0, 1.0, 0.0)),
            ("mixamorig:Spine", Vec3::new(0.0, 0.1, 0.0)),
            ("mixamorig:Spine1", Vec3::new(0.0, 0.1, 0.0)),
            ("mixamorig:Spine2", Vec3::new(0.0, 0.1, 0.0)),
            ("mixamorig:Spine3", Vec3::new(0.0, 0.1, 0.0)),
        ]);
        let mapping = BoneMapping::humanoid(&four_spine_source, &target);
        let mapped: std::collections::HashSet<usize> =
            mapping.pairs.iter().map(|&(_, target)| target).collect();
        assert!(mapped.contains(&root));
        assert!(mapped.contains(&spine3));
    }

    fn assert_finite_pose(pose: &[Transform], context: &str) {
        for (index, local) in pose.iter().enumerate() {
            assert!(
                local.position.x.is_finite()
                    && local.position.y.is_finite()
                    && local.position.z.is_finite(),
                "{context}: bone {index} position {:?}",
                local.position
            );
            assert!(
                local.rotation.x.is_finite()
                    && local.rotation.y.is_finite()
                    && local.rotation.z.is_finite()
                    && local.rotation.w.is_finite(),
                "{context}: bone {index} rotation {:?}",
                local.rotation
            );
        }
    }

    #[test]
    fn retarget_pose_sanitizes_a_non_finite_root_motion_scale() {
        let source = chain(&[
            ("SKEL_Pelvis", Vec3::ZERO),
            ("SKEL_Spine", Vec3::new(0.0, 0.2, 0.0)),
        ]);
        let target = chain(&[
            ("SKEL_Pelvis", Vec3::ZERO),
            ("SKEL_Spine", Vec3::new(0.0, 0.2, 0.0)),
        ]);
        let mapping = BoneMapping::humanoid(&source, &target);
        assert!(!mapping.is_empty(), "the fixture must pair the pelvis");

        let mut locals: Vec<Transform> = source.bones.iter().map(|b| b.bind_local).collect();
        locals[0].position = Vec3::new(0.5, 1.5, 0.0);

        for scale in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            let pose = retarget_pose(&source, &locals, &target, &mapping, scale);
            assert_finite_pose(&pose, &format!("root_motion_scale {scale}"));
        }
    }

    #[test]
    fn retarget_pose_survives_a_degenerate_source_rotation() {
        let source = chain(&[
            ("SKEL_Pelvis", Vec3::ZERO),
            ("SKEL_Spine", Vec3::new(0.0, 0.2, 0.0)),
        ]);
        let target = chain(&[
            ("SKEL_Pelvis", Vec3::ZERO),
            ("SKEL_Spine", Vec3::new(0.0, 0.2, 0.0)),
        ]);
        let mapping = BoneMapping::humanoid(&source, &target);
        assert!(!mapping.is_empty(), "the fixture must pair the pelvis");

        let mut locals: Vec<Transform> = source.bones.iter().map(|b| b.bind_local).collect();
        // A zero-length quaternion cannot be normalised; a bad clip can carry one.
        locals[0].rotation = Quat::new(0.0, 0.0, 0.0, 0.0);
        locals[1].rotation = Quat::new(f32::NAN, 0.0, 0.0, 1.0);

        let pose = retarget_pose(&source, &locals, &target, &mapping, 1.0);
        assert_finite_pose(&pose, "degenerate source rotation");
    }
}
