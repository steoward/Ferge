//! Bone hierarchy.
//!
//! A skeleton is a flat array of bones with parent indices, which keeps the
//! data cache-friendly and lets GPU-side skinning consume it directly.

use ow_math::{Quat, Vec3, Transform};

/// Bones are referenced by index; a parent of `u16::MAX` means "root".
///
/// The sentinel is also why a skeleton holds at most `u16::MAX` bones: index
/// `u16::MAX` itself cannot be a bone without becoming indistinguishable from
/// "no parent".
pub const NO_PARENT: u16 = u16::MAX;

/// Per-bone metadata.
#[derive(Debug, Clone)]
pub struct Bone {
    pub name: String,
    pub parent: u16,
    /// Bind-pose transform in model space (also known as the inverse bind pose
    /// inverted: this is the bone's rest transform).
    pub bind_local: Transform,
    /// Bind-pose transform in model space.
    pub bind_model: Transform,
    /// Inverse of `bind_model`, used to carry vertices from model space into
    /// bind-pose bone space for skinning.
    pub inverse_bind: Transform,
    pub flags: BoneFlags,
}

impl Bone {
    pub fn new(name: impl Into<String>, parent: u16) -> Self {
        Self {
            name: name.into(),
            parent,
            bind_local: Transform::identity(),
            bind_model: Transform::identity(),
            inverse_bind: Transform::identity(),
            flags: BoneFlags::empty(),
        }
    }

    pub fn with_bind_local(mut self, t: Transform) -> Self {
        self.bind_local = t;
        self
    }

    /// Sets the model-space bind transform and derives `inverse_bind` from it.
    ///
    /// The rotation is sanitised the same way [`Skeleton::recompute_bind_pose`]
    /// does: a finite quaternion is normalised and a zero or non-finite one
    /// becomes the identity, so `inverse_bind` is the inverse of a rigid
    /// transform instead of a `|q|^2`-scaled one.
    pub fn with_bind_model(mut self, t: Transform) -> Self {
        let rigid = Transform::new(t.position, sanitize_rotation(t.rotation), t.scale);
        self.bind_model = rigid;
        self.inverse_bind = rigid.inverse();
        self
    }

    pub fn is_root(&self) -> bool {
        self.parent == NO_PARENT
    }
}

/// A set of boolean bone properties. `bitflags` would be the usual choice;
/// a hand-rolled bitmask keeps the dependency list at zero while offering the
/// same ergonomics.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Hash)]
pub struct BoneFlags(pub u8);

impl BoneFlags {
    pub const NONE: Self = Self(0);
    /// This bone and its subtree are ignored by skinning.
    pub const SKIP_MESH: Self = Self(1 << 0);
    /// This bone is a procedural/IK target rather than a real joint.
    pub const IKTARGET: Self = Self(1 << 1);
    /// This bone should not be rotated by procedural animation.
    pub const LOCK_ROTATION: Self = Self(1 << 2);

    pub const fn empty() -> Self {
        Self(0)
    }

    pub const fn contains(&self, other: Self) -> bool {
        (self.0 & other.0) == other.0
    }

    pub fn insert(&mut self, other: Self) {
        self.0 |= other.0;
    }

    pub fn remove(&mut self, other: Self) {
        self.0 &= !other.0;
    }

    pub fn set(&mut self, other: Self, value: bool) {
        if value {
            self.insert(other);
        } else {
            self.remove(other);
        }
    }

    pub fn is_empty(&self) -> bool {
        self.0 == 0
    }
}

/// A complete skeleton: an ordered list of bones where every parent precedes
/// its children, so a single forward pass can compute model-space transforms.
///
/// A well-formed skeleton holds at most [`NO_PARENT`] bones: the parent field
/// is a `u16` whose sentinel must not collide with a real bone index.
#[derive(Debug, Clone)]
pub struct Skeleton {
    pub bones: Vec<Bone>,
}

impl Skeleton {
    pub fn new() -> Self {
        Self { bones: Vec::new() }
    }

    /// Appends a root bone.
    pub fn add_root(&mut self, name: impl Into<String>) -> usize {
        self.add_bone(name, NO_PARENT)
    }

    /// Appends a child bone of `parent`.
    ///
    /// # Panics
    /// If `parent` is not an existing bone, or if it is not representable in
    /// the `u16` parent field (an index at or past [`NO_PARENT`]).
    pub fn add_child(&mut self, name: impl Into<String>, parent: usize) -> usize {
        assert!(
            parent < NO_PARENT as usize,
            "parent index {parent} is not representable: NO_PARENT is the root sentinel"
        );
        assert!(parent < self.bones.len(), "parent index out of range");
        self.add_bone(name, parent as u16)
    }

    fn add_bone(&mut self, name: impl Into<String>, parent: u16) -> usize {
        assert!(
            self.bones.len() < NO_PARENT as usize,
            "a skeleton cannot hold more than NO_PARENT bones: the parent sentinel would alias a bone index"
        );
        let index = self.bones.len();
        self.bones.push(Bone::new(name, parent));
        index
    }

    /// The first bone with this name.
    ///
    /// Names are not required to be unique; a duplicate resolves to the
    /// earliest bone, matching a linear search over the hierarchy order.
    pub fn bone_index(&self, name: &str) -> Option<usize> {
        self.bones.iter().position(|b| b.name == name)
    }

    pub fn bone(&self, index: usize) -> Option<&Bone> {
        self.bones.get(index)
    }

    pub fn len(&self) -> usize {
        self.bones.len()
    }

    pub fn is_empty(&self) -> bool {
        self.bones.is_empty()
    }

    /// Recomputes every bone's `bind_model` and `inverse_bind` from the
    /// per-bone `bind_local` transforms, walking parents before children.
    ///
    /// A parent that does not precede its child (out of range, self-referential
    /// or forward) is treated as a root, so the pass terminates on any
    /// hierarchy and repeating it gives the same result; [`Skeleton::is_valid`]
    /// is the check that reports such a hierarchy.
    ///
    /// Rotations are sanitised on the way: a finite quaternion is normalised
    /// (a non-unit bind rotation would otherwise scale `inverse_bind` by
    /// `|q|^2`) and a zero or non-finite one becomes the identity. Position and
    /// scale are used as authored.
    pub fn recompute_bind_pose(&mut self) {
        for i in 0..self.bones.len() {
            let parent = self.bones[i].parent;
            let local = Transform::new(
                self.bones[i].bind_local.position,
                sanitize_rotation(self.bones[i].bind_local.rotation),
                self.bones[i].bind_local.scale,
            );
            let model = if parent == NO_PARENT || parent as usize >= i {
                local
            } else {
                self.bones[parent as usize].bind_model * local
            };
            self.bones[i].bind_model = model;
            self.bones[i].inverse_bind = model.inverse();
        }
    }

    /// The bind-pose skinning matrices, `bind_model * inverse_bind` per bone.
    ///
    /// For a consistent bind pose this is the identity; a non-identity entry
    /// is the residual between the skeleton's rest pose and the inverse binds
    /// the skin carries. The product is composed as transforms, so it matches
    /// [`compute_skinning_matrices`](crate::skinning::compute_skinning_matrices)
    /// up to the `Transform::compose` approximation for non-uniform scale.
    pub fn bind_pose_matrices(&self) -> Vec<ow_math::Mat4> {
        self.bones
            .iter()
            .map(|b| (b.bind_model * b.inverse_bind).to_mat4())
            .collect()
    }

    /// Depth of each bone below its root. Roots have depth 0.
    ///
    /// The walk is bounded by the bone count, so a malformed hierarchy does not
    /// hang: an out-of-range parent stops the walk for that bone, and a cycle
    /// stops once the bound is reached. [`Skeleton::is_valid`] is the check
    /// that reports such hierarchies; this method never panics on them.
    pub fn depths(&self) -> Vec<usize> {
        self.bones
            .iter()
            .map(|bone| {
                let mut depth = 0;
                let mut current = bone.parent;
                while current != NO_PARENT && depth < self.bones.len() {
                    match self.bones.get(current as usize) {
                        Some(parent) => current = parent.parent,
                        None => break,
                    }
                    depth += 1;
                }
                depth
            })
            .collect()
    }

    /// Whether the hierarchy is a forest (no cycles, every parent precedes its
    /// child) and the parent sentinel is unambiguous (at most [`NO_PARENT`]
    /// bones). Malformed skeletons silently corrupt model-space transforms, so
    /// this is worth validating after loading.
    pub fn is_valid(&self) -> bool {
        if self.bones.len() > NO_PARENT as usize {
            return false;
        }
        for (i, bone) in self.bones.iter().enumerate() {
            if bone.parent == NO_PARENT {
                continue;
            }
            if bone.parent as usize >= i {
                return false;
            }
        }
        true
    }

    /// Direct child indices of bone `bone`.
    ///
    /// An index that is not a bone has no children; in particular
    /// [`NO_PARENT`] is a marker, not an index, so the roots are not its
    /// children.
    pub fn children(&self, bone: usize) -> Vec<usize> {
        if bone >= self.bones.len() || bone == NO_PARENT as usize {
            return Vec::new();
        }
        self.bones
            .iter()
            .enumerate()
            .filter(|(i, b)| *i != bone && b.parent as usize == bone)
            .map(|(i, _)| i)
            .collect()
    }
}

impl Default for Skeleton {
    fn default() -> Self {
        Self::new()
    }
}

/// A rotation safe to store in a bind pose: a finite quaternion is normalised
/// (rotation matrices assume unit length) and a zero or non-finite one falls
/// back to the identity, so one bad bone cannot poison the pose.
fn sanitize_rotation(rotation: Quat) -> Quat {
    let normalized = rotation.normalize();
    let finite = normalized.x.is_finite()
        && normalized.y.is_finite()
        && normalized.z.is_finite()
        && normalized.w.is_finite();
    if finite && normalized.length() > 0.0 {
        normalized
    } else {
        Quat::IDENTITY
    }
}

/// Convenience: forward kinematics — turn per-bone local transforms into
/// model-space transforms.
pub fn local_to_model(skeleton: &Skeleton, locals: &[Transform]) -> Vec<Transform> {
    let mut model: Vec<Transform> = Vec::with_capacity(locals.len());
    local_to_model_into(skeleton, locals, &mut model);
    model
}

/// Allocation-free variant of [`local_to_model`]: clears `out` and refills it
/// with model-space transforms, reusing its capacity across frames.
///
/// The hierarchy is walked for `min(locals.len(), skeleton.len())` bones:
/// locals with no matching bone are ignored, and a skeleton longer than
/// `locals` is truncated exactly like [`local_to_model`]. For a valid forest
/// ([`Skeleton::is_valid`]) the result is a complete prefix.
///
/// Locals are used as supplied: composition normalises a child's rotation,
/// while a root's local transform is copied verbatim, so callers should pass
/// unit quaternions.
///
/// # Panics
/// Debug builds reject invalid skeletons. In release builds a parent that
/// does not precede its child can panic after partially filling `out`.
pub fn local_to_model_into(
    skeleton: &Skeleton,
    locals: &[Transform],
    out: &mut Vec<Transform>,
) {
    out.clear();
    debug_assert!(
        skeleton.is_valid(),
        "forward kinematics needs a forest whose parents precede their children"
    );
    let count = locals.len().min(skeleton.bones.len());
    out.reserve(count);
    for (i, local) in locals.iter().take(count).enumerate() {
        let parent = skeleton.bones[i].parent;
        let m = if parent == NO_PARENT {
            *local
        } else {
            out[parent as usize] * *local
        };
        out.push(m);
    }
}

/// Quaternion-only forward kinematics, for when scale is known to be uniform.
///
/// Walks `min(positions.len(), rotations.len(), skeleton.len())` joints: joints
/// past the end of any of the three inputs are dropped rather than panicking,
/// the same truncation contract as [`local_to_model_into`]. A retargeted clip
/// whose bone count differs from the rig's therefore degrades to a prefix.
///
/// Rotations are multiplied as supplied, with no normalisation: callers should
/// pass unit quaternions.
///
/// # Panics
/// Debug builds reject invalid skeletons. In release builds a parent that does
/// not precede its child can panic after partially filling the output.
pub fn local_to_model_quat(
    skeleton: &Skeleton,
    positions: &[Vec3],
    rotations: &[Quat],
) -> (Vec<Vec3>, Vec<Quat>) {
    debug_assert!(
        skeleton.is_valid(),
        "forward kinematics needs a forest whose parents precede their children"
    );
    let count = positions.len().min(rotations.len()).min(skeleton.bones.len());
    let mut out_pos: Vec<Vec3> = Vec::with_capacity(count);
    let mut out_rot: Vec<Quat> = Vec::with_capacity(count);

    for i in 0..count {
        let parent = skeleton.bones[i].parent;
        let (p, r) = if parent == NO_PARENT {
            (positions[i], rotations[i])
        } else {
            let parent_index = parent as usize;
            let pp: Vec3 = out_pos[parent_index];
            let pr: Quat = out_rot[parent_index];
            (pp + pr.rotate_vector(positions[i]), pr * rotations[i])
        };
        out_pos.push(p);
        out_rot.push(r);
    }
    (out_pos, out_rot)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ow_math::{Quat, Vec3};

    #[test]
    fn local_to_model_into_matches_allocating_version() {
        let mut skeleton = Skeleton::new();
        let root = skeleton.add_root("root");
        let child = skeleton.add_child("child", root);
        let _hand = skeleton.add_child("hand", child);

        let locals = vec![
            Transform::new(Vec3::new(1.0, 2.0, 3.0), Quat::from_euler(0.1, 0.2, 0.3), Vec3::ONE),
            Transform::new(Vec3::new(0.0, 1.0, 0.0), Quat::from_euler(-0.4, 0.5, 0.6), Vec3::ONE),
            Transform::new(Vec3::new(0.0, 0.0, 2.0), Quat::from_euler(0.7, -0.8, 0.9), Vec3::ONE),
        ];

        let expected = local_to_model(&skeleton, &locals);

        // Pretend a previous, longer frame left stale data in the buffer.
        let mut buffer = vec![Transform::identity(); 8];
        let capacity = buffer.capacity();
        local_to_model_into(&skeleton, &locals, &mut buffer);

        assert_eq!(buffer, expected);
        assert_eq!(buffer.capacity(), capacity, "caller capacity should be reused");
    }

    #[test]
    fn local_to_model_into_is_total_for_length_mismatches() {
        let mut skeleton = Skeleton::new();
        let root = skeleton.add_root("root");
        skeleton.add_child("child", root);

        let locals = vec![
            Transform::new(Vec3::new(1.0, 0.0, 0.0), Quat::IDENTITY, Vec3::ONE),
            Transform::new(Vec3::new(0.0, 2.0, 0.0), Quat::IDENTITY, Vec3::ONE),
            Transform::new(Vec3::new(9.0, 9.0, 9.0), Quat::IDENTITY, Vec3::ONE),
        ];

        // More locals than bones: the extra locals have no bone to inherit
        // from and are ignored instead of panicking midway.
        let mut out = Vec::new();
        local_to_model_into(&skeleton, &locals, &mut out);
        assert_eq!(out.len(), 2);
        assert_eq!(out[1].position, Vec3::new(1.0, 2.0, 0.0));

        // Fewer locals than bones: the result is the complete supplied prefix.
        let mut out = Vec::new();
        local_to_model_into(&skeleton, &locals[..1], &mut out);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].position, Vec3::new(1.0, 0.0, 0.0));
    }

    #[test]
    fn depths_survives_a_malformed_parent_index() {
        // `bones` is public and `Bone::new` takes any parent index, so a
        // skeleton can arrive here without being a forest: `is_valid` reports
        // it, but the depth walk must not panic or hang on it.
        let mut out_of_range = Skeleton::new();
        out_of_range.bones.push(Bone::new("root", 3));
        assert!(!out_of_range.is_valid(), "the fixture must be malformed");
        assert_eq!(out_of_range.depths(), vec![0]);

        // A two-bone cycle: each bone claims the other as its parent.
        let mut cycle = Skeleton::new();
        cycle.bones.push(Bone::new("a", 1));
        cycle.bones.push(Bone::new("b", 0));
        assert!(!cycle.is_valid());
        let depths = cycle.depths();
        assert_eq!(depths.len(), 2);
        assert!(
            depths.iter().all(|depth| *depth <= cycle.len()),
            "a cycle must not walk forever: {depths:?}"
        );
    }

    #[test]
    fn local_to_model_quat_is_total_for_length_mismatches() {
        let mut skeleton = Skeleton::new();
        let root = skeleton.add_root("root");
        skeleton.add_child("child", root);

        let positions = vec![
            Vec3::new(1.0, 0.0, 0.0),
            Vec3::new(0.0, 2.0, 0.0),
            Vec3::splat(9.0),
        ];
        let rotations = vec![Quat::IDENTITY; 3];

        // More joints than bones: the extra ones have no bone to inherit from
        // and are ignored instead of panicking (same contract as `_into`).
        let (out_pos, out_rot) = local_to_model_quat(&skeleton, &positions, &rotations);
        assert_eq!(out_pos.len(), 2);
        assert_eq!(out_rot.len(), 2);
        assert_eq!(out_pos[1], Vec3::new(1.0, 2.0, 0.0));

        // Fewer rotations than positions: the result is the supplied prefix.
        let (out_pos, out_rot) = local_to_model_quat(&skeleton, &positions[..1], &[]);
        assert!(out_pos.is_empty() && out_rot.is_empty());
    }

    /// A skeleton with one bone more than the parent sentinel can represent:
    /// bone `NO_PARENT` exists, so the sentinel is ambiguous.
    fn skeleton_past_the_parent_sentinel() -> Skeleton {
        let mut skeleton = Skeleton::new();
        skeleton.bones.extend(
            (0..=NO_PARENT as usize).map(|index| Bone::new(format!("bone_{index}"), NO_PARENT)),
        );
        skeleton
    }

    #[test]
    fn is_valid_rejects_a_skeleton_past_the_parent_sentinel() {
        let skeleton = skeleton_past_the_parent_sentinel();
        assert_eq!(skeleton.len(), NO_PARENT as usize + 1);
        assert!(
            !skeleton.is_valid(),
            "with a bone at index NO_PARENT, a root and its child are the same bits"
        );
    }

    #[test]
    fn the_root_sentinel_is_not_a_bone_index_for_children() {
        let skeleton = skeleton_past_the_parent_sentinel();
        assert!(
            skeleton.children(NO_PARENT as usize).is_empty(),
            "the roots must not be reported as children of the sentinel"
        );
    }

    #[test]
    #[should_panic(expected = "not representable")]
    fn add_child_rejects_an_unrepresentable_parent() {
        let mut skeleton = skeleton_past_the_parent_sentinel();
        skeleton.add_child("aliased", NO_PARENT as usize);
    }

    #[test]
    #[should_panic(expected = "cannot hold more than")]
    fn constructors_stop_at_the_parent_sentinel() {
        let mut skeleton = skeleton_past_the_parent_sentinel();
        skeleton.add_root("one_too_many");
    }

    #[test]
    fn recompute_bind_pose_treats_a_dangling_parent_as_a_root() {
        let mut skeleton = Skeleton::new();
        skeleton.bones.push(Bone::new("dangling", 9));
        let local = Transform::new(
            Vec3::new(1.0, 2.0, 3.0),
            Quat::IDENTITY,
            Vec3::new(2.0, 2.0, 2.0),
        );
        skeleton.bones[0].bind_local = local;
        assert!(!skeleton.is_valid(), "the fixture must be malformed");

        skeleton.recompute_bind_pose();

        assert_eq!(skeleton.bones[0].bind_model, local);
        assert_eq!(skeleton.bones[0].inverse_bind, local.inverse());
    }

    #[test]
    fn recompute_bind_pose_is_idempotent_on_a_cyclic_hierarchy() {
        let mut cycle = Skeleton::new();
        cycle.bones.push(Bone::new("a", 1));
        cycle.bones.push(Bone::new("b", 0));
        cycle.bones[0].bind_local =
            Transform::new(Vec3::new(1.0, 0.0, 0.0), Quat::IDENTITY, Vec3::ONE);
        cycle.bones[1].bind_local =
            Transform::new(Vec3::new(0.0, 2.0, 0.0), Quat::IDENTITY, Vec3::ONE);
        assert!(!cycle.is_valid(), "the fixture must be malformed");

        cycle.recompute_bind_pose();
        let first: Vec<Transform> = cycle.bones.iter().map(|bone| bone.bind_model).collect();
        cycle.recompute_bind_pose();
        let second: Vec<Transform> = cycle.bones.iter().map(|bone| bone.bind_model).collect();

        assert_eq!(first, second, "a cycle must not inherit the previous pass");
    }

    #[test]
    fn bind_pose_skinning_is_identity_for_a_non_unit_root_rotation() {
        let mut skeleton = Skeleton::new();
        let root = skeleton.add_root("root");
        let child = skeleton.add_child("child", root);
        skeleton.bones[root].bind_local = Transform::new(
            Vec3::new(1.0, -2.0, 0.5),
            Quat::from_axis_angle(Vec3::UP, 0.7) * 2.0,
            Vec3::ONE,
        );
        skeleton.bones[child].bind_local = Transform::new(
            Vec3::new(0.0, 1.0, 0.0),
            Quat::from_axis_angle(Vec3::RIGHT, -0.3),
            Vec3::ONE,
        );

        skeleton.recompute_bind_pose();

        let root_rotation = skeleton.bones[root].bind_model.rotation;
        assert!(
            (root_rotation.length() - 1.0).abs() < 1e-5,
            "a bind rotation must be unit length, got {}",
            root_rotation.length()
        );

        let models: Vec<Transform> = skeleton.bones.iter().map(|bone| bone.bind_model).collect();
        let inverses: Vec<Transform> = skeleton.bones.iter().map(|bone| bone.inverse_bind).collect();
        let matrices = crate::skinning::compute_skinning_matrices(&models, &inverses);
        for (bone, matrix) in matrices.iter().enumerate() {
            for (element, expected) in matrix.m.iter().zip(ow_math::Mat4::identity().m.iter()) {
                assert!(
                    (element - expected).abs() < 1e-4,
                    "bone {bone} is not rigid at bind pose: {element} vs {expected}"
                );
            }
        }
    }

    #[test]
    fn bind_pose_falls_back_to_identity_for_a_non_finite_rotation() {
        let mut skeleton = Skeleton::new();
        skeleton.add_root("root");
        skeleton.bones[0].bind_local = Transform::new(
            Vec3::new(1.0, 2.0, 3.0),
            Quat::new(f32::NAN, 0.0, 0.0, 1.0),
            Vec3::ONE,
        );

        skeleton.recompute_bind_pose();

        let bone = &skeleton.bones[0];
        let components = [
            bone.bind_model.position.x,
            bone.bind_model.position.y,
            bone.bind_model.position.z,
            bone.bind_model.rotation.x,
            bone.bind_model.rotation.y,
            bone.bind_model.rotation.z,
            bone.bind_model.rotation.w,
            bone.inverse_bind.position.x,
            bone.inverse_bind.position.y,
            bone.inverse_bind.position.z,
            bone.inverse_bind.rotation.x,
            bone.inverse_bind.rotation.y,
            bone.inverse_bind.rotation.z,
            bone.inverse_bind.rotation.w,
        ];
        assert!(
            components.iter().all(|component| component.is_finite()),
            "one bad rotation must not poison the bind pose"
        );
    }

    #[test]
    fn with_bind_model_stores_a_rigid_transform() {
        let bone = Bone::new("b", NO_PARENT).with_bind_model(Transform::new(
            Vec3::new(0.5, -1.0, 2.0),
            Quat::from_axis_angle(Vec3::UP, -1.1) * 3.0,
            Vec3::ONE,
        ));
        assert!((bone.bind_model.rotation.length() - 1.0).abs() < 1e-5);
        let matrix = bone.bind_model.to_mat4() * bone.inverse_bind.to_mat4();
        for (element, expected) in matrix.m.iter().zip(ow_math::Mat4::identity().m.iter()) {
            assert!((element - expected).abs() < 1e-4, "{element} vs {expected}");
        }
    }
}
