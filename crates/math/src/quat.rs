use crate::vec::Vec3;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Quat {
    pub x: f32,
    pub y: f32,
    pub z: f32,
    pub w: f32,
}

impl Quat {
    pub const fn new(x: f32, y: f32, z: f32, w: f32) -> Self {
        Self { x, y, z, w }
    }

    pub const IDENTITY: Self = Self::new(0.0, 0.0, 0.0, 1.0);

    pub fn from_axis_angle(axis: Vec3, angle: f32) -> Self {
        let axis = axis.normalize();
        // A zero axis has no direction to rotate about, so the rotation is the
        // identity. Returning just the half-angle cosine would produce a
        // non-unit quaternion and break the rotation invariants of every
        // consumer (`dot`, `slerp`, multiplication).
        if axis == Vec3::ZERO {
            return Self::IDENTITY;
        }
        let half_angle = angle * 0.5;
        let s = half_angle.sin();
        Self::new(axis.x * s, axis.y * s, axis.z * s, half_angle.cos())
    }

    pub fn from_euler(roll: f32, pitch: f32, yaw: f32) -> Self {
        let cy = (yaw * 0.5).cos();
        let sy = (yaw * 0.5).sin();
        let cp = (pitch * 0.5).cos();
        let sp = (pitch * 0.5).sin();
        let cr = (roll * 0.5).cos();
        let sr = (roll * 0.5).sin();

        Self::new(
            sr * cp * cy - cr * sp * sy,
            cr * sp * cy + sr * cp * sy,
            cr * cp * sy - sr * sp * cy,
            cr * cp * cy + sr * sp * sy,
        )
    }

    /// Extracts `(roll, pitch, yaw)` in radians; the inverse of [`Self::from_euler`].
    ///
    /// Uses the same convention as `from_euler`: `roll` rotates about X,
    /// `pitch` about Y and `yaw` about Z, composed as `yaw * pitch * roll`.
    /// `pitch` is always in `-π/2..=π/2` and `roll`/`yaw` are wrapped to
    /// `[-π, π]`. At the exact poles (gimbal lock) the decomposition is not
    /// unique: the twist is carried by `yaw` and `roll` may be arbitrary
    /// (near a pole `roll` can be noisy), but the triple always reconstructs
    /// the original rotation. A zero or non-finite quaternion has no rotation
    /// to report and yields `(0.0, 0.0, 0.0)`.
    pub fn to_euler(&self) -> (f32, f32, f32) {
        if ![self.x, self.y, self.z, self.w]
            .iter()
            .all(|component| component.is_finite())
        {
            return (0.0, 0.0, 0.0);
        }
        let q = self.normalize();
        let (x, y, z, w) = (q.x, q.y, q.z, q.w);

        // R[2][0] = -sin(pitch) and hypot(R[0][0], R[1][0]) = |cos(pitch)|.
        // Deriving cos from the matrix and using atan2 keeps the pitch accurate
        // near the poles, where asin(sin) quantises badly in f32.
        let sin_pitch = (2.0 * (w * y - z * x)).clamp(-1.0, 1.0);
        let cos_pitch =
            (1.0 - 2.0 * (y * y + z * z)).hypot(2.0 * (x * y + w * z));
        let pitch = sin_pitch.atan2(cos_pitch);

        // Roll comes from its own atan2 pair. Near the poles that pair shrinks
        // and its angle gets noisy, so yaw is not read from the equally tiny
        // pair: the combined angle `delta = yaw - phi(roll, pitch)` is
        // well-conditioned (it comes from O(1) matrix entries), and the exact
        // relation `yaw = delta + phi` with `phi = atan2(sin(pitch)·sin(roll),
        // cos(roll))` turns roll noise into a common shift of both angles,
        // which cancels in the reconstructed rotation to first order.
        let roll = (2.0 * (w * x + y * z)).atan2(1.0 - 2.0 * (x * x + y * y));
        let delta = (2.0 * (w * z - x * y)).atan2(1.0 - 2.0 * (x * x + z * z));
        let phi = (sin_pitch * roll.sin()).atan2(roll.cos());
        // Keep yaw canonical even though delta + phi can exceed π.
        let yaw = (delta + phi + std::f32::consts::PI).rem_euclid(std::f32::consts::TAU)
            - std::f32::consts::PI;
        (roll, pitch, yaw)
    }

    pub fn length(&self) -> f32 {
        (self.x as f64)
            .hypot(self.y as f64)
            .hypot(self.z as f64)
            .hypot(self.w as f64) as f32
    }

    pub fn normalize(&self) -> Self {
        // Scale by the largest component first: squaring 1e20 (or 1e-30)
        // directly would overflow (underflow) and collapse the quaternion.
        let largest = self
            .x
            .abs()
            .max(self.y.abs())
            .max(self.z.abs())
            .max(self.w.abs());
        if largest == 0.0 || !largest.is_finite() {
            return *self;
        }
        let scaled = Self::new(
            self.x / largest,
            self.y / largest,
            self.z / largest,
            self.w / largest,
        );
        let len = scaled.length();
        if len > 0.0 {
            scaled * (1.0 / len)
        } else {
            *self
        }
    }

    pub fn conjugate(&self) -> Self {
        Self::new(-self.x, -self.y, -self.z, self.w)
    }

    /// Dot product. Accumulated in `f32`, so it overflows to `inf` (or `NaN`)
    /// for very large quaternions; [`Self::normalize`] them first when scale is
    /// not under control.
    pub fn dot(&self, other: &Self) -> f32 {
        self.x * other.x + self.y * other.y + self.z * other.z + self.w * other.w
    }

    pub fn slerp(&self, other: &Self, t: f32) -> Self {
        let mut other = *other;
        // Accumulate the dot product in f64: the f32 sum overflows to inf (or
        // inf - inf = NaN) for large quaternions, and a NaN would poison
        // `acos` below and turn the whole interpolation into NaN.
        let mut dot = (self.x as f64 * other.x as f64
            + self.y as f64 * other.y as f64
            + self.z as f64 * other.z as f64
            + self.w as f64 * other.w as f64) as f32;

        // Take the short arc: if the quaternions point in opposite hemispheres
        // the direct path is the long way round.
        if dot < 0.0 {
            other = other * -1.0;
            dot = -dot;
        }

        // Below this threshold the quaternions are nearly identical and linear
        // interpolation is both cheaper and numerically better behaved.
        if dot > 0.9995 {
            return (*self + (other - *self) * t).normalize();
        }

        let theta_0 = dot.acos();
        let theta = theta_0 * t;

        // The unambiguous form of the two weights: sin((1-t)θ) and sin(tθ)
        // both over sin(θ). Written this way the result is guaranteed to lie on
        // the unit sphere and to interpolate the arc rather than the chord.
        let sin_0 = (theta_0 - theta).sin();
        let sin_1 = theta.sin();
        let sin_denom = theta_0.sin();

        if sin_denom.abs() < 1e-8 {
            return (*self + (other - *self) * t).normalize();
        }

        let s0 = sin_0 / sin_denom;
        let s1 = sin_1 / sin_denom;

        (*self * s0 + other * s1).normalize()
    }

    /// Rotation matrix for this quaternion.
    ///
    /// Expects a unit quaternion; a scaled quaternion produces a scaled
    /// (non-rotation) matrix.
    pub fn to_mat3(&self) -> [f32; 9] {
        let x2 = self.x * self.x;
        let y2 = self.y * self.y;
        let z2 = self.z * self.z;
        let xy = self.x * self.y;
        let xz = self.x * self.z;
        let yz = self.y * self.z;
        let wx = self.w * self.x;
        let wy = self.w * self.y;
        let wz = self.w * self.z;

        [
            1.0 - 2.0 * (y2 + z2), 2.0 * (xy - wz), 2.0 * (xz + wy),
            2.0 * (xy + wz), 1.0 - 2.0 * (x2 + z2), 2.0 * (yz - wx),
            2.0 * (xz - wy), 2.0 * (yz + wx), 1.0 - 2.0 * (x2 + y2),
        ]
    }

    pub fn rotate_vector(&self, v: Vec3) -> Vec3 {
        let qv = Vec3::new(self.x, self.y, self.z);
        let uv = qv.cross(v);
        let uuv = qv.cross(uv);
        v + (uv * self.w + uuv) * 2.0
    }
}

impl Default for Quat {
    fn default() -> Self {
        Self::IDENTITY
    }
}

impl std::ops::Mul for Quat {
    type Output = Self;
    fn mul(self, other: Self) -> Self {
        Self::new(
            self.w * other.x + self.x * other.w + self.y * other.z - self.z * other.y,
            self.w * other.y - self.x * other.z + self.y * other.w + self.z * other.x,
            self.w * other.z + self.x * other.y - self.y * other.x + self.z * other.w,
            self.w * other.w - self.x * other.x - self.y * other.y - self.z * other.z,
        )
    }
}

impl std::ops::Mul<f32> for Quat {
    type Output = Self;
    fn mul(self, scalar: f32) -> Self {
        Self::new(
            self.x * scalar,
            self.y * scalar,
            self.z * scalar,
            self.w * scalar,
        )
    }
}

impl std::ops::Add for Quat {
    type Output = Self;
    fn add(self, other: Self) -> Self {
        Self::new(
            self.x + other.x,
            self.y + other.y,
            self.z + other.z,
            self.w + other.w,
        )
    }
}

impl std::ops::Sub for Quat {
    type Output = Self;
    fn sub(self, other: Self) -> Self {
        Self::new(
            self.x - other.x,
            self.y - other.y,
            self.z - other.z,
            self.w - other.w,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn assert_close(a: Vec3, b: Vec3) {
        assert!((a - b).length() < 1e-5, "expected {b:?}, got {a:?}");
    }

    fn assert_mat3_close(a: [f32; 9], b: [f32; 9]) {
        for (index, (lhs, rhs)) in a.iter().zip(b.iter()).enumerate() {
            assert!(
                (lhs - rhs).abs() < 1e-5,
                "element {index} differs: {lhs} vs {rhs}"
            );
        }
    }

    #[test]
    fn axis_angle_rotates_vectors() {
        let quarter_turn = Quat::from_axis_angle(Vec3::UP, std::f32::consts::FRAC_PI_2);
        assert_close(quarter_turn.rotate_vector(Vec3::FORWARD), Vec3::RIGHT);
        assert_close(quarter_turn.rotate_vector(Vec3::RIGHT), Vec3::BACKWARD);

        let full_turn = Quat::from_axis_angle(Vec3::UP, std::f32::consts::TAU);
        assert_close(full_turn.rotate_vector(Vec3::FORWARD), Vec3::FORWARD);
    }

    #[test]
    fn from_axis_angle_with_zero_axis_is_identity() {
        // Regression: a zero axis used to return `(0, 0, 0, cos(angle/2))`, a
        // non-unit quaternion that broke `dot`/`slerp`/multiplication.
        let q = Quat::from_axis_angle(Vec3::ZERO, 1.0);
        assert_eq!(q, Quat::IDENTITY);
        assert!((q.length() - 1.0).abs() < 1e-6);
        assert_close(q.rotate_vector(Vec3::new(1.0, 2.0, 3.0)), Vec3::new(1.0, 2.0, 3.0));

        // A non-unit but nonzero axis is still a valid direction.
        let q = Quat::from_axis_angle(Vec3::UP * 1e30, std::f32::consts::FRAC_PI_2);
        assert!((q.length() - 1.0).abs() < 1e-6);
        assert_close(q.rotate_vector(Vec3::FORWARD), Vec3::RIGHT);
    }

    #[test]
    fn rotate_vector_matches_rotation_matrix() {
        let q = Quat::from_euler(0.3, -0.6, 1.2);
        let v = Vec3::new(0.4, -1.3, 2.1);
        // `to_mat3` is row-major: m[row * 3 + col].
        let m = q.to_mat3();
        let expected = Vec3::new(
            m[0] * v.x + m[1] * v.y + m[2] * v.z,
            m[3] * v.x + m[4] * v.y + m[5] * v.z,
            m[6] * v.x + m[7] * v.y + m[8] * v.z,
        );
        assert_close(q.rotate_vector(v), expected);
    }

    #[test]
    fn multiplication_composes_in_application_order() {
        let first = Quat::from_axis_angle(Vec3::UP, 0.4);
        let second = Quat::from_axis_angle(Vec3::RIGHT, -0.9);
        let v = Vec3::new(1.0, 2.0, 3.0);
        // `second * first` applies `first` first, then `second`.
        assert_close(
            (second * first).rotate_vector(v),
            second.rotate_vector(first.rotate_vector(v)),
        );
    }

    #[test]
    fn conjugate_undoes_rotation() {
        let q = Quat::from_euler(0.2, 0.5, -0.7);
        let v = Vec3::new(-1.0, 0.5, 2.0);
        assert_close(q.conjugate().rotate_vector(q.rotate_vector(v)), v);
    }

    #[test]
    fn normalize_zero_quaternion_is_unchanged() {
        let zero = Quat::new(0.0, 0.0, 0.0, 0.0);
        assert_eq!(zero.normalize(), zero);
        assert!((Quat::from_euler(1.0, 2.0, 3.0).normalize().length() - 1.0).abs() < 1e-6);
    }

    #[test]
    fn slerp_interpolates_the_short_arc() {
        let start = Quat::IDENTITY;
        let end = Quat::from_axis_angle(Vec3::UP, std::f32::consts::FRAC_PI_2);
        let mid = start.slerp(&end, 0.5);
        assert!((mid.length() - 1.0).abs() < 1e-5);
        assert_close(mid.rotate_vector(Vec3::FORWARD), Vec3::new(0.70710677, 0.0, 0.70710677));

        // Endpoints are exact.
        assert_close(start.slerp(&end, 0.0).rotate_vector(Vec3::FORWARD), Vec3::FORWARD);
        assert_close(end.slerp(&start, 0.0).rotate_vector(Vec3::FORWARD), Vec3::RIGHT);
    }

    #[test]
    fn slerp_takes_the_short_way_for_opposite_hemispheres() {
        let start = Quat::from_axis_angle(Vec3::UP, 0.2);
        let end = Quat::from_axis_angle(Vec3::UP, 0.6) * -1.0;
        let mid = start.slerp(&end, 0.5);
        let expected = Quat::from_axis_angle(Vec3::UP, 0.4);
        assert!((mid.dot(&expected).abs() - 1.0).abs() < 1e-5);
    }

    #[test]
    fn slerp_survives_an_overflowing_dot_product() {
        // Regression: the f32 dot product of these quaternions is
        // `inf - inf = NaN`, which used to make `acos` and the whole result
        // NaN. The two rotations are orthogonal quarter turns about
        // (x, y) and (x, -y); their midpoint is a half turn about x.
        let a = Quat::new(1e20, 1e20, 0.0, 0.0);
        let b = Quat::new(1e20, -1e20, 0.0, 0.0);
        assert!(a.dot(&b).is_nan(), "precondition: the f32 dot overflows");
        let mid = a.slerp(&b, 0.5);
        assert!(
            mid.x.is_finite() && mid.y.is_finite() && mid.z.is_finite() && mid.w.is_finite(),
            "slerp returned a non-finite quaternion: {mid:?}"
        );
        assert!((mid.length() - 1.0).abs() < 1e-5);
        assert!((mid.x.abs() - 1.0).abs() < 1e-5, "expected a half turn about x, got {mid:?}");
        assert!(mid.y.abs() < 1e-5 && mid.z.abs() < 1e-5 && mid.w.abs() < 1e-5);

        // Exactly opposite huge quaternions still interpolate to a unit quat.
        let opposite = a * -1.0;
        let mid = a.slerp(&opposite, 0.5);
        assert!((mid.length() - 1.0).abs() < 1e-5, "got {mid:?}");
    }

    #[test]
    fn euler_round_trips_through_from_euler() {
        for (roll, pitch, yaw) in [
            (0.0, 0.0, 0.0),
            (0.3, 0.7, -1.1),
            (-1.2, 0.4, 2.0),
            (2.5, -0.8, -0.2),
        ] {
            let (r, p, y) = Quat::from_euler(roll, pitch, yaw).to_euler();
            assert_mat3_close(
                Quat::from_euler(r, p, y).to_mat3(),
                Quat::from_euler(roll, pitch, yaw).to_mat3(),
            );
        }
    }

    #[test]
    fn to_euler_recovers_single_axis_rotations() {
        let (roll, pitch, yaw) =
            Quat::from_axis_angle(Vec3::RIGHT, 0.9).to_euler();
        assert!((roll - 0.9).abs() < 1e-5);
        assert!(pitch.abs() < 1e-5);
        assert!(yaw.abs() < 1e-5);

        let (roll, pitch, yaw) = Quat::from_axis_angle(Vec3::UP, -0.4).to_euler();
        assert!(roll.abs() < 1e-5);
        assert!((pitch + 0.4).abs() < 1e-5);
        assert!(yaw.abs() < 1e-5);

        let (roll, pitch, yaw) = Quat::from_axis_angle(Vec3::FORWARD, 1.7).to_euler();
        assert!(roll.abs() < 1e-5);
        assert!(pitch.abs() < 1e-5);
        assert!((yaw - 1.7).abs() < 1e-5);
    }

    #[test]
    fn to_euler_is_stable_at_gimbal_lock() {
        for pitch in [std::f32::consts::FRAC_PI_2, -std::f32::consts::FRAC_PI_2] {
            let original = Quat::from_euler(0.8, pitch, -0.5);
            let (roll, recovered_pitch, yaw) = original.to_euler();
            assert_mat3_close(
                Quat::from_euler(roll, recovered_pitch, yaw).to_mat3(),
                original.to_mat3(),
            );
        }
    }

    #[test]
    fn to_euler_stays_accurate_near_the_poles() {
        for pole in [std::f32::consts::FRAC_PI_2, -std::f32::consts::FRAC_PI_2] {
            for offset in [1e-6f32, 1e-5, 1e-4, 1e-3, 1e-2] {
                let pitch = pole - pole.signum() * offset;
                for (roll, yaw) in [(0.8, -0.5), (std::f32::consts::PI, 0.0), (-2.0, 1.3)] {
                    let original = Quat::from_euler(roll, pitch, yaw);
                    let (r, p, y) = original.to_euler();
                    assert_mat3_close(
                        Quat::from_euler(r, p, y).to_mat3(),
                        original.to_mat3(),
                    );
                }
            }
        }

        // The worst case from the adversarial sweep.
        let original = Quat::from_euler(std::f32::consts::PI, -1.57, 0.0);
        let (roll, pitch, yaw) = original.to_euler();
        assert_mat3_close(
            Quat::from_euler(roll, pitch, yaw).to_mat3(),
            original.to_mat3(),
        );
    }

    #[test]
    fn to_euler_sanitizes_invalid_and_extreme_quaternions() {
        assert_eq!(Quat::new(0.0, 0.0, 0.0, 0.0).to_euler(), (0.0, 0.0, 0.0));
        assert_eq!(Quat::new(f32::NAN, 0.0, 0.0, 1.0).to_euler(), (0.0, 0.0, 0.0));
        assert_eq!(
            Quat::new(f32::INFINITY, 0.0, 0.0, 1.0).to_euler(),
            (0.0, 0.0, 0.0)
        );
        assert_eq!(Quat::from_euler(f32::NAN, 0.0, 0.0).to_euler(), (0.0, 0.0, 0.0));

        let reference = Quat::from_euler(0.3, 0.7, -1.1);
        for scale in [17.0f32, 1e20, 1e30, 1e-20, 1e-30] {
            let (roll, pitch, yaw) = (reference * scale).to_euler();
            assert_mat3_close(
                Quat::from_euler(roll, pitch, yaw).to_mat3(),
                reference.to_mat3(),
            );
        }
    }

    #[test]
    fn to_euler_angles_are_in_canonical_range() {
        use std::f32::consts::{FRAC_PI_2, PI};

        for (roll, pitch, yaw) in [
            (0.8, FRAC_PI_2, -0.5),
            (2.0, FRAC_PI_2, 1.0),
            (-2.0, -FRAC_PI_2, 1.3),
            (PI + 0.1, 0.2, -PI + 0.2),
            (7.0, -1.57, 6.0),
            (-3.0, 0.4, 3.0),
        ] {
            let original = Quat::from_euler(roll, pitch, yaw);
            let (r, p, y) = original.to_euler();
            assert!((-PI..=PI).contains(&r), "roll {r} out of range");
            assert!((-FRAC_PI_2..=FRAC_PI_2).contains(&p), "pitch {p} out of range");
            assert!((-PI..=PI).contains(&y), "yaw {y} out of range");
            assert_mat3_close(Quat::from_euler(r, p, y).to_mat3(), original.to_mat3());
        }
    }

    #[test]
    fn to_euler_reconstructs_a_wide_random_sweep() {
        // Broad sweep over the whole euler domain plus pitch within 1e-2 of
        // both poles: the old asin/sqrt decomposition lost ~1e-3 of rotation
        // in that band (qa-math-platform F6), so keep the whole neighbourhood
        // pinned, not just the three sampled combinations.
        let mut state = 0x1234_5678_9abc_def0u64;
        let mut next = || {
            state = state.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            ((state >> 40) as f32) / ((1u64 << 24) as f32)
        };
        let mut worst = 0.0f32;
        let mut worst_input = (0.0f32, 0.0f32, 0.0f32);
        for _ in 0..20000 {
            let roll = (next() * 2.0 - 1.0) * std::f32::consts::PI;
            let yaw = (next() * 2.0 - 1.0) * std::f32::consts::PI;
            let pitch = if next() < 0.5 {
                (next() * 2.0 - 1.0) * std::f32::consts::FRAC_PI_2
            } else {
                let pole = if next() < 0.5 { -1.0 } else { 1.0 } * std::f32::consts::FRAC_PI_2;
                pole - pole.signum() * next() * 1e-2
            };
            let original = Quat::from_euler(roll, pitch, yaw);
            let (r, p, y) = original.to_euler();
            let a = original.to_mat3();
            let b = Quat::from_euler(r, p, y).to_mat3();
            let error = a.iter().zip(b.iter()).map(|(x, y)| (x - y).abs()).fold(0.0f32, f32::max);
            if error > worst {
                worst = error;
                worst_input = (roll, pitch, yaw);
            }
        }
        assert!(worst < 1e-5, "worst matrix error {worst:e} at {worst_input:?}");
    }

    #[test]
    fn normalize_handles_extreme_scales() {
        let reference = Quat::from_euler(0.3, 0.7, -1.1);
        for scale in [1e20f32, 1e30, 1e-20, 1e-30] {
            let normalized = (reference * scale).normalize();
            assert!((normalized.length() - 1.0).abs() < 1e-5, "scale {scale}");
            assert!(
                (normalized.dot(&reference).abs() - 1.0).abs() < 1e-5,
                "scale {scale}"
            );
        }

        // `length` itself must not overflow for large quaternions.
        let huge = reference * 1e20;
        assert!((huge.length() / 1e20 - 1.0).abs() < 1e-5);
    }
}

