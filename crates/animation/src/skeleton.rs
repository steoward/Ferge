//! Bone hierarchy.
//!
//! A skeleton is a flat array of bones with parent indices, which keeps the
//! data cache-friendly and lets GPU-side skinning consume it directly.

use ow_math::{Quat, Vec3, Transform};

/// Bones are referenced by index; a parent of `u16::MAX` means "root".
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

    pub fn with_bind_model(mut self, t: Transform) -> Self {
        self.bind_model = t;
        self.inverse_bind = t.inverse();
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
    pub fn add_child(&mut self, name: impl Into<String>, parent: usize) -> usize {
        assert!(parent < self.bones.len(), "parent index out of range");
        self.add_bone(name, parent as u16)
    }

    fn add_bone(&mut self, name: impl Into<String>, parent: u16) -> usize {
        let index = self.bones.len();
        self.bones.push(Bone::new(name, parent));
        index
    }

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
    pub fn recompute_bind_pose(&mut self) {
        for i in 0..self.bones.len() {
            let parent = self.bones[i].parent;
            let local = self.bones[i].bind_local;
            let model = if parent == NO_PARENT {
                local
            } else {
                self.bones[parent as usize].bind_model * local
            };
            self.bones[i].bind_model = model;
            self.bones[i].inverse_bind = model.inverse();
        }
    }

    /// The rest-pose model-space transforms, which are the identity of the
    /// skinning problem.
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
    /// child). Malformed skeletons silently corrupt model-space transforms, so
    /// this is worth validating after loading.
    pub fn is_valid(&self) -> bool {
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
    pub fn children(&self, bone: usize) -> Vec<usize> {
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
}
