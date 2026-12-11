use crate::vec::Vec3;
use crate::quat::Quat;
use crate::mat::Mat4;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Transform {
    pub position: Vec3,
    pub rotation: Quat,
    pub scale: Vec3,
}

impl Transform {
    pub const fn new(position: Vec3, rotation: Quat, scale: Vec3) -> Self {
        Self {
            position,
            rotation,
            scale,
        }
    }

    pub const fn identity() -> Self {
        Self {
            position: Vec3::ZERO,
            rotation: Quat::IDENTITY,
            scale: Vec3::ONE,
        }
    }

    pub fn to_mat4(&self) -> Mat4 {
        let mut mat = Mat4::identity();
        mat = mat.translate(self.position);
        mat = mat.rotate(self.rotation);
        mat = mat.scale(self.scale);
        mat
    }

    /// Composes two transforms: `child` is applied first, then `self`.
    ///
    /// `self` is the parent and `child` is nested inside it, matching
    /// `self.to_mat4() * child.to_mat4()` when the parent scale is uniform (a
    /// non-uniform parent scale combined with a rotated child produces a shear
    /// that `T*R*S` cannot represent, so the result is then an approximation).
    /// The resulting scale accumulates multiplicatively; the rotation is the
    /// concatenation `self * child` (child first when acting on a vector); the
    /// translation is carried through the parent's rotation and scale.
    pub fn compose(&self, child: &Transform) -> Transform {
        let rotated_position = self.rotation.rotate_vector(Vec3::new(
            child.position.x * self.scale.x,
            child.position.y * self.scale.y,
            child.position.z * self.scale.z,
        ));
        Transform {
            position: Vec3::new(
                self.position.x + rotated_position.x,
                self.position.y + rotated_position.y,
                self.position.z + rotated_position.z,
            ),
            // `q_parent * q_child` applies the child first, which is the
            // nesting order; `child * parent` would apply the parent first.
            rotation: (self.rotation * child.rotation).normalize(),
            scale: Vec3::new(
                self.scale.x * child.scale.x,
                self.scale.y * child.scale.y,
                self.scale.z * child.scale.z,
            ),
        }
    }

    /// The inverse transform, such that `t.compose(&t.inverse())` is the
    /// identity for any transform whose scale components have representable
    /// reciprocals (a zero, subnormal-at-the-edge or non-finite component is
    /// mapped to zero instead of infinity).
    pub fn inverse(&self) -> Transform {
        let inv_rot = self.rotation.conjugate();
        // Keep every reciprocal that f32 can represent; only fall back to zero
        // when it would overflow (zero, tiny subnormal) or the input is not
        // finite. A fixed cutoff would wrongly discard small-but-usable
        // scales such as 1e-13.
        let invert = |scale: f32| {
            let inverse = 1.0 / scale;
            if inverse.is_finite() { inverse } else { 0.0 }
        };
        let inv_scale = Vec3::new(
            invert(self.scale.x),
            invert(self.scale.y),
            invert(self.scale.z),
        );
        let back = inv_rot.rotate_vector(Vec3::new(
            -self.position.x,
            -self.position.y,
            -self.position.z,
        ));
        Transform {
            position: Vec3::new(
                back.x * inv_scale.x,
                back.y * inv_scale.y,
                back.z * inv_scale.z,
            ),
            rotation: inv_rot,
            scale: inv_scale,
        }
    }

    pub fn forward(&self) -> Vec3 {
        self.rotation.rotate_vector(Vec3::FORWARD)
    }

    pub fn right(&self) -> Vec3 {
        self.rotation.rotate_vector(Vec3::RIGHT)
    }

    pub fn up(&self) -> Vec3 {
        self.rotation.rotate_vector(Vec3::UP)
    }

    pub fn translate(&mut self, translation: Vec3) {
        self.position += translation;
    }

    pub fn rotate(&mut self, rotation: Quat) {
        self.rotation = (rotation * self.rotation).normalize();
    }

    pub fn scale_by(&mut self, scale: Vec3) {
        self.scale = Vec3::new(
            self.scale.x * scale.x,
            self.scale.y * scale.y,
            self.scale.z * scale.z,
        );
    }

    pub fn lerp(&self, other: &Self, t: f32) -> Self {
        Self {
            position: self.position.lerp(&other.position, t),
            rotation: self.rotation.slerp(&other.rotation, t),
            scale: self.scale.lerp(&other.scale, t),
        }
    }
}

impl std::ops::Mul<Transform> for Transform {
    type Output = Transform;
    /// Composes two transforms: `self` is the parent, `child` is applied
    /// inside it. This is the operation forward kinematics performs.
    fn mul(self, child: Transform) -> Transform {
        self.compose(&child)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn assert_close(actual: Vec3, expected: Vec3, epsilon: f32) {
        assert!(
            (actual - expected).length() <= epsilon,
            "expected {expected:?}, got {actual:?}"
        );
    }

    fn assert_identity(t: Transform) {
        assert_close(t.position, Vec3::ZERO, 1e-5);
        assert_close(t.scale, Vec3::ONE, 1e-5);
        assert!(
            (t.rotation.dot(&Quat::IDENTITY).abs() - 1.0).abs() < 1e-5,
            "rotation is not identity: {:?}",
            t.rotation
        );
    }

    fn sample() -> Transform {
        Transform::new(
            Vec3::new(3.0, -2.0, 0.5),
            Quat::from_euler(0.4, -1.2, 0.3),
            Vec3::new(2.0, 0.5, -1.5),
        )
    }

    #[test]
    fn inverse_composes_back_to_identity() {
        // `compose` is not symmetric, so only the documented order is a
        // guaranteed identity: `t.compose(&t.inverse())`.
        let t = sample();
        assert_identity(t.compose(&t.inverse()));
    }

    #[test]
    fn inverse_matches_inverting_the_matrix_for_uniform_scale() {
        // With a uniform scale the T*R*S representation can express the true
        // matrix inverse; with a non-uniform scale only the compositional
        // inverse is representable, which `inverse_composes_back_to_identity`
        // covers.
        let t = Transform::new(
            Vec3::new(3.0, -2.0, 0.5),
            Quat::from_euler(0.4, -1.2, 0.3),
            Vec3::splat(1.5),
        );
        let via_transform = t.inverse().to_mat4();
        let via_matrix = t.to_mat4().inverse().expect("uniform scale is invertible");
        for (index, (lhs, rhs)) in via_transform.m.iter().zip(via_matrix.m.iter()).enumerate() {
            assert!(
                (lhs - rhs).abs() < 1e-4,
                "element {index}: {lhs} vs {rhs}"
            );
        }
    }

    #[test]
    fn inverse_of_degenerate_scale_is_finite() {
        let t = Transform::new(
            Vec3::new(1.0, 2.0, 3.0),
            Quat::IDENTITY,
            Vec3::new(0.0, 1.0, -2.0),
        );
        let inverse = t.inverse();
        assert!(inverse.position.x.is_finite());
        assert_eq!(inverse.scale.x, 0.0);
        assert_eq!(inverse.scale.y, 1.0);
        assert_eq!(inverse.scale.z, -0.5);
    }

    #[test]
    fn basis_vectors_are_orthonormal() {
        let t = sample();
        let (forward, right, up) = (t.forward(), t.right(), t.up());
        for v in [forward, right, up] {
            assert!((v.length() - 1.0).abs() < 1e-5);
        }
        assert!(forward.dot(&right).abs() < 1e-5);
        assert!(forward.dot(&up).abs() < 1e-5);
        assert!(right.dot(&up).abs() < 1e-5);
    }

    #[test]
    fn compose_applies_parent_scale_and_rotation_to_child_position() {
        let parent = Transform::new(
            Vec3::new(10.0, 0.0, 0.0),
            Quat::from_axis_angle(Vec3::UP, std::f32::consts::FRAC_PI_2),
            Vec3::splat(2.0),
        );
        let child = Transform::new(Vec3::new(1.0, 0.0, 0.0), Quat::IDENTITY, Vec3::ONE);
        let composed = parent.compose(&child);
        // Child offset (1,0,0) is scaled to (2,0,0), rotated 90° about Y to
        // (0,0,-2), then translated.
        assert_close(composed.position, Vec3::new(10.0, 0.0, -2.0), 1e-5);
        assert_close(composed.scale, Vec3::splat(2.0), 1e-6);
    }

    #[test]
    fn lerp_hits_both_endpoints() {
        let a = sample();
        let b = Transform::new(
            Vec3::new(-2.0, 4.0, 1.0),
            Quat::from_euler(-0.9, 0.1, 2.2),
            Vec3::new(1.0, 3.0, 0.25),
        );
        let start = a.lerp(&b, 0.0);
        assert_close(start.position, a.position, 1e-5);
        assert_close(start.scale, a.scale, 1e-5);
        let end = a.lerp(&b, 1.0);
        assert_close(end.position, b.position, 1e-5);
        assert_close(end.scale, b.scale, 1e-5);
        assert!((end.rotation.dot(&b.rotation).abs() - 1.0).abs() < 1e-5);
    }

    #[test]
    fn compose_applies_child_rotation_before_parent() {
        // Regression: the rotations were concatenated as `child * parent`,
        // which applies the parent first - the opposite of the documented
        // parent/child nesting and of the matrix product.
        let parent = Transform::new(
            Vec3::ZERO,
            Quat::from_axis_angle(Vec3::UP, 0.7),
            Vec3::ONE,
        );
        let child = Transform::new(
            Vec3::ZERO,
            Quat::from_axis_angle(Vec3::RIGHT, 0.4),
            Vec3::ONE,
        );
        let v = Vec3::new(1.0, 2.0, 3.0);
        assert_close(
            parent.compose(&child).rotation.rotate_vector(v),
            parent.rotation.rotate_vector(child.rotation.rotate_vector(v)),
            1e-5,
        );
    }

    #[test]
    fn compose_matches_the_matrix_product() {
        // With a uniform parent scale the T*R*S decomposition is exact, so
        // compose must agree with the matrix product element by element.
        let parent = Transform::new(
            Vec3::new(1.0, 2.0, 3.0),
            Quat::from_euler(0.3, -0.8, 1.1),
            Vec3::splat(2.0),
        );
        let child = Transform::new(
            Vec3::new(-1.0, 0.4, 2.0),
            Quat::from_euler(-0.6, 0.9, -0.2),
            Vec3::new(0.5, 2.0, 1.0),
        );
        let actual = parent.compose(&child).to_mat4();
        let expected = parent.to_mat4() * child.to_mat4();
        for (index, (lhs, rhs)) in actual.m.iter().zip(expected.m.iter()).enumerate() {
            assert!(
                (lhs - rhs).abs() < 1e-4,
                "element {index}: {lhs} vs {rhs}"
            );
        }
    }

    #[test]
    fn inverse_handles_tiny_but_representable_scale() {
        // Regression: scales below the old 1e-12 cutoff were inverted to zero,
        // so `compose(&inverse())` produced a zero scale instead of identity.
        let t = Transform::new(
            Vec3::new(1.0, -2.0, 0.5),
            Quat::from_euler(0.2, 0.3, -0.4),
            Vec3::new(1e-13, 2e-13, -5e-13),
        );
        assert_identity(t.compose(&t.inverse()));
    }

    #[test]
    fn lerp_is_stable_for_extreme_values() {
        let a = Transform::new(
            Vec3::new(3e38, 0.0, 0.0),
            Quat::IDENTITY,
            Vec3::new(3e38, 1.0, 0.0),
        );
        let b = Transform::new(
            Vec3::new(-3e38, 0.0, 0.0),
            Quat::IDENTITY,
            Vec3::new(-3e38, 2.0, 0.0),
        );
        let mid = a.lerp(&b, 0.5);
        assert_eq!(mid.position, Vec3::ZERO);
        assert_eq!(mid.scale, Vec3::new(0.0, 1.5, 0.0));
        assert_eq!(a.lerp(&b, 1.0).position, b.position);
    }

    #[test]
    fn mutators_update_all_fields() {
        let mut t = Transform::identity();
        t.translate(Vec3::new(1.0, 2.0, 3.0));
        t.rotate(Quat::from_axis_angle(Vec3::UP, 0.5));
        t.scale_by(Vec3::new(2.0, 3.0, 4.0));
        assert_close(t.position, Vec3::new(1.0, 2.0, 3.0), 1e-6);
        assert_close(t.scale, Vec3::new(2.0, 3.0, 4.0), 1e-6);
        assert!((t.rotation.length() - 1.0).abs() < 1e-5);
    }
}
