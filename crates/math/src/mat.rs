use crate::vec::{Vec3, Vec4};
use crate::quat::Quat;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Mat4 {
    pub m: [f32; 16],
}

impl Mat4 {
    pub const IDENTITY: Self = Self::identity();

    pub const fn identity() -> Self {
        Self {
            m: [
                1.0, 0.0, 0.0, 0.0,
                0.0, 1.0, 0.0, 0.0,
                0.0, 0.0, 1.0, 0.0,
                0.0, 0.0, 0.0, 1.0,
            ],
        }
    }

    pub fn translation(translation: Vec3) -> Self {
        Self::identity().translate(translation)
    }

    pub fn scaling(scale: Vec3) -> Self {
        Self::identity().scale(scale)
    }

    pub fn rotation_x(angle: f32) -> Self {
        Self::identity().rotate(Quat::from_axis_angle(Vec3::RIGHT, angle))
    }

    pub fn rotation_y(angle: f32) -> Self {
        Self::identity().rotate(Quat::from_axis_angle(Vec3::UP, angle))
    }

    pub fn rotation_z(angle: f32) -> Self {
        Self::identity().rotate(Quat::from_axis_angle(Vec3::FORWARD, angle))
    }

    pub const fn from_cols(cols: [Vec4; 4]) -> Self {
        Self {
            m: [
                cols[0].x, cols[0].y, cols[0].z, cols[0].w,
                cols[1].x, cols[1].y, cols[1].z, cols[1].w,
                cols[2].x, cols[2].y, cols[2].z, cols[2].w,
                cols[3].x, cols[3].y, cols[3].z, cols[3].w,
            ],
        }
    }

    pub fn perspective(fov_y: f32, aspect: f32, near: f32, far: f32) -> Self {
        let tan_half_fov = (fov_y * 0.5).tan();
        let mut m = [0.0f32; 16];
        m[0] = 1.0 / (aspect * tan_half_fov);
        m[5] = 1.0 / tan_half_fov;
        m[10] = -(far + near) / (far - near);
        m[11] = -1.0;
        m[14] = -(2.0 * far * near) / (far - near);
        Self { m }
    }

    pub fn orthographic(left: f32, right: f32, bottom: f32, top: f32, near: f32, far: f32) -> Self {
        let mut m = [0.0f32; 16];
        m[0] = 2.0 / (right - left);
        m[5] = 2.0 / (top - bottom);
        m[10] = -2.0 / (far - near);
        m[12] = -(right + left) / (right - left);
        m[13] = -(top + bottom) / (top - bottom);
        m[14] = -(far + near) / (far - near);
        m[15] = 1.0;
        Self { m }
    }

    pub fn look_at(eye: Vec3, target: Vec3, up: Vec3) -> Self {
        let f = (target - eye).normalize();
        let s = up.cross(f).normalize();
        let u = f.cross(s);

        let mut m = [0.0f32; 16];
        m[0] = s.x;
        m[4] = s.y;
        m[8] = s.z;
        m[1] = u.x;
        m[5] = u.y;
        m[9] = u.z;
        m[2] = -f.x;
        m[6] = -f.y;
        m[10] = -f.z;
        m[12] = -s.dot(&eye);
        m[13] = -u.dot(&eye);
        m[14] = f.dot(&eye);
        m[15] = 1.0;
        Self { m }
    }

    pub fn translate(&self, translation: Vec3) -> Self {
        let mut result = *self;
        result.m[12] = self.m[0] * translation.x + self.m[4] * translation.y + self.m[8] * translation.z + self.m[12];
        result.m[13] = self.m[1] * translation.x + self.m[5] * translation.y + self.m[9] * translation.z + self.m[13];
        result.m[14] = self.m[2] * translation.x + self.m[6] * translation.y + self.m[10] * translation.z + self.m[14];
        result.m[15] = self.m[3] * translation.x + self.m[7] * translation.y + self.m[11] * translation.z + self.m[15];
        result
    }

    pub fn scale(&self, scale: Vec3) -> Self {
        let mut result = *self;
        result.m[0] *= scale.x;
        result.m[1] *= scale.x;
        result.m[2] *= scale.x;
        result.m[3] *= scale.x;
        result.m[4] *= scale.y;
        result.m[5] *= scale.y;
        result.m[6] *= scale.y;
        result.m[7] *= scale.y;
        result.m[8] *= scale.z;
        result.m[9] *= scale.z;
        result.m[10] *= scale.z;
        result.m[11] *= scale.z;
        result
    }

    pub fn rotate(&self, rotation: Quat) -> Self {
        let rot = rotation.to_mat3();
        let mut result = [0.0f32; 16];

        // Storage is column-major (m[col * 4 + row]), matching transform_point,
        // transform_vector and from_cols. Writing the rotation block row-major
        // here would transpose R and therefore invert the rotation, so the
        // indices below deliberately walk the other way round.
        for row in 0..3 {
            for col in 0..3 {
                result[col * 4 + row] = self.m[row] * rot[col]
                    + self.m[4 + row] * rot[3 + col]
                    + self.m[8 + row] * rot[6 + col];
            }
        }

        // The last row and the translation column are unaffected by a rotation.
        result[3] = self.m[3];
        result[7] = self.m[7];
        result[11] = self.m[11];
        result[12] = self.m[12];
        result[13] = self.m[13];
        result[14] = self.m[14];
        result[15] = self.m[15];

        Self { m: result }
    }

    /// Inverts a general 4x4 matrix.
    ///
    /// Returns `None` for singular or near-singular matrices, for any
    /// non-finite entry, and if the result would not be finite. Rows and
    /// columns are equilibrated before elimination, so the verdict does not
    /// depend on row or column scaling (including translation columns) as long
    /// as the inverse is representable in `f32`. The elimination runs in `f64`
    /// to keep the error low for the long transform chains skeletons and
    /// cameras build up.
    pub fn inverse(&self) -> Option<Self> {
        if self.m.iter().any(|value| !value.is_finite()) {
            return None;
        }

        // Row-major working copy: `a[row][col]`.
        let mut a = [[0.0f64; 4]; 4];
        for (row, values) in a.iter_mut().enumerate() {
            for (col, value) in values.iter_mut().enumerate() {
                *value = self.m[col * 4 + row] as f64;
            }
        }

        // Two-sided equilibration, two Sinkhorn passes. `self = R * a * C`
        // with `R = diag(row_scale)` and `C = diag(col_scale)`; equilibrating
        // both sides is what keeps a translation column (or any other
        // one-sided scaling) from masquerading as singularity.
        let mut row_scale = [1.0f64; 4];
        let mut col_scale = [1.0f64; 4];
        for _ in 0..2 {
            for (row, scale) in row_scale.iter_mut().enumerate() {
                let largest = a[row].iter().fold(0.0f64, |acc, v| acc.max(v.abs()));
                if largest == 0.0 {
                    return None;
                }
                for value in &mut a[row] {
                    *value /= largest;
                }
                *scale *= largest;
            }
            for (col, scale) in col_scale.iter_mut().enumerate() {
                let largest = a
                    .iter()
                    .fold(0.0f64, |acc, row| acc.max(row[col].abs()));
                if largest == 0.0 {
                    return None;
                }
                for row in &mut a {
                    row[col] /= largest;
                }
                *scale *= largest;
            }
        }

        let mut inv = [[0.0f64; 4]; 4];
        for (i, row) in inv.iter_mut().enumerate() {
            row[i] = 1.0;
        }

        // Entries of the equilibrated matrix are O(1), so an absolute pivot
        // bound is a scale-invariant singularity test again.
        const PIVOT_EPSILON: f64 = 1e-12;

        for col in 0..4 {
            let mut pivot = col;
            for row in (col + 1)..4 {
                if a[row][col].abs() > a[pivot][col].abs() {
                    pivot = row;
                }
            }
            if a[pivot][col].abs() <= PIVOT_EPSILON {
                return None;
            }
            if pivot != col {
                a.swap(pivot, col);
                inv.swap(pivot, col);
            }

            let diag = a[col][col];
            for k in 0..4 {
                a[col][k] /= diag;
                inv[col][k] /= diag;
            }

            for row in 0..4 {
                if row == col {
                    continue;
                }
                let factor = a[row][col];
                if factor != 0.0 {
                    for k in 0..4 {
                        a[row][k] -= factor * a[col][k];
                        inv[row][k] -= factor * inv[col][k];
                    }
                }
            }
        }

        // Undo the equilibration: A⁻¹ = C⁻¹ · Aeq⁻¹ · R⁻¹.
        let mut m = [0.0f32; 16];
        for row in 0..4 {
            for col in 0..4 {
                let value = (inv[row][col] / (col_scale[row] * row_scale[col])) as f32;
                if !value.is_finite() {
                    return None;
                }
                m[col * 4 + row] = value;
            }
        }
        Some(Self { m })
    }

    pub fn transpose(&self) -> Self {
        let mut m = [0.0f32; 16];
        for i in 0..4 {
            for j in 0..4 {
                m[j * 4 + i] = self.m[i * 4 + j];
            }
        }
        Self { m }
    }

    /// Transforms a point, performing the perspective divide when the
    /// resulting `w` is neither 0 nor 1.
    ///
    /// A `w` of 0 (a point on the plane at infinity) is deliberately returned
    /// undivided; callers projecting points should reject or clamp `w <= 0`
    /// themselves. Note that this is the dividing counterpart of
    /// `Mat4 * Vec4`: for projective matrices the two differ by the divide.
    pub fn transform_point(&self, point: Vec3) -> Vec3 {
        let x = self.m[0] * point.x + self.m[4] * point.y + self.m[8] * point.z + self.m[12];
        let y = self.m[1] * point.x + self.m[5] * point.y + self.m[9] * point.z + self.m[13];
        let z = self.m[2] * point.x + self.m[6] * point.y + self.m[10] * point.z + self.m[14];
        let w = self.m[3] * point.x + self.m[7] * point.y + self.m[11] * point.z + self.m[15];

        if w != 0.0 && w != 1.0 {
            Vec3::new(x / w, y / w, z / w)
        } else {
            Vec3::new(x, y, z)
        }
    }

    pub fn transform_vector(&self, vector: Vec3) -> Vec3 {
        Vec3::new(
            self.m[0] * vector.x + self.m[4] * vector.y + self.m[8] * vector.z,
            self.m[1] * vector.x + self.m[5] * vector.y + self.m[9] * vector.z,
            self.m[2] * vector.x + self.m[6] * vector.y + self.m[10] * vector.z,
        )
    }
}

impl std::ops::Mul for Mat4 {
    type Output = Self;
    fn mul(self, other: Self) -> Self {
        let mut result = [0.0f32; 16];
        for c in 0..4 {
            for r in 0..4 {
                let mut sum = 0.0f32;
                for k in 0..4 {
                    sum += self.m[k * 4 + r] * other.m[c * 4 + k];
                }
                result[c * 4 + r] = sum;
            }
        }
        Self { m: result }
    }
}

impl std::ops::Mul<Vec4> for Mat4 {
    type Output = Vec4;
    fn mul(self, v: Vec4) -> Vec4 {
        Vec4::new(
            self.m[0] * v.x + self.m[4] * v.y + self.m[8] * v.z + self.m[12] * v.w,
            self.m[1] * v.x + self.m[5] * v.y + self.m[9] * v.z + self.m[13] * v.w,
            self.m[2] * v.x + self.m[6] * v.y + self.m[10] * v.z + self.m[14] * v.w,
            self.m[3] * v.x + self.m[7] * v.y + self.m[11] * v.z + self.m[15] * v.w,
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Mat3 {
    pub m: [f32; 9],
}

impl Mat3 {
    pub const fn identity() -> Self {
        Self {
            m: [
                1.0, 0.0, 0.0,
                0.0, 1.0, 0.0,
                0.0, 0.0, 1.0,
            ],
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_matrix_multiplication_associativity() {
        let t = Mat4::translation(Vec3::new(3.0, 4.0, 5.0));
        let s = Mat4::scaling(Vec3::new(2.0, 2.0, 2.0));
        let ts = t * s;

        let v = Vec4::new(1.0, 2.0, 3.0, 1.0);
        let res1 = ts * v;
        let res2 = t * (s * v);

        assert!((res1.x - res2.x).abs() < 1e-5);
        assert!((res1.y - res2.y).abs() < 1e-5);
        assert!((res1.z - res2.z).abs() < 1e-5);
        assert!((res1.w - res2.w).abs() < 1e-5);

        // s * v should scale (1,2,3) to (2,4,6)
        // t * (2,4,6) should translate to (5,8,11)
        assert!((res1.x - 5.0).abs() < 1e-5);
        assert!((res1.y - 8.0).abs() < 1e-5);
        assert!((res1.z - 11.0).abs() < 1e-5);
    }

    fn assert_mat4_close(actual: Mat4, expected: Mat4, epsilon: f32) {
        for (index, (lhs, rhs)) in actual.m.iter().zip(expected.m.iter()).enumerate() {
            assert!(
                (lhs - rhs).abs() <= epsilon,
                "element {index}: {lhs} vs {rhs}"
            );
        }
    }

    /// Deterministic pseudo-random floats in `-1.5..1.5`.
    fn next_random(state: &mut u64) -> f32 {
        *state = state
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        let unit = ((*state >> 40) as f32) / ((1u64 << 24) as f32);
        unit * 3.0 - 1.5
    }

    #[test]
    fn inverse_of_identity_and_translation() {
        assert_mat4_close(Mat4::IDENTITY.inverse().unwrap(), Mat4::IDENTITY, 1e-6);

        let translation = Mat4::translation(Vec3::new(3.0, -4.0, 5.0));
        let inverse = translation.inverse().unwrap();
        assert_mat4_close(translation * inverse, Mat4::IDENTITY, 1e-5);

        let point = Vec3::new(1.0, 2.0, 3.0);
        let round_trip = inverse.transform_point(translation.transform_point(point));
        assert!((round_trip - point).length() < 1e-5);
    }

    #[test]
    fn inverse_of_composed_transform_round_trips_points() {
        let model = Mat4::translation(Vec3::new(2.0, -1.0, 0.5))
            .rotate(Quat::from_euler(0.3, -1.1, 0.7))
            .scale(Vec3::new(2.0, 0.5, -3.0));
        let inverse = model.inverse().unwrap();
        assert_mat4_close(model * inverse, Mat4::IDENTITY, 1e-4);

        let point = Vec3::new(-0.25, 4.0, 1.75);
        let round_trip = inverse.transform_point(model.transform_point(point));
        assert!(
            (round_trip - point).length() < 1e-4,
            "round trip drifted: {round_trip:?}"
        );
    }

    #[test]
    fn inverse_times_original_is_identity_for_random_invertible_matrices() {
        let mut state = 0x5eed_1234_abcd_ef01u64;
        for sample in 0..12 {
            let mut m = [0.0f32; 16];
            for value in &mut m {
                *value = next_random(&mut state);
            }
            // Keep the diagonal dominant so every sample is comfortably
            // invertible and the f32 product can be checked tightly.
            for row in 0..4 {
                m[row * 4 + row] += 4.0;
            }
            let matrix = Mat4 { m };
            let inverse = matrix
                .inverse()
                .unwrap_or_else(|| panic!("sample {sample} should be invertible"));
            assert_mat4_close(matrix * inverse, Mat4::IDENTITY, 1e-4);
            assert_mat4_close(inverse * matrix, Mat4::IDENTITY, 1e-4);
        }
    }

    #[test]
    fn inverse_rejects_singular_matrices() {
        assert_eq!(Mat4 { m: [0.0; 16] }.inverse(), None);
        assert_eq!(Mat4::scaling(Vec3::new(1.0, 0.0, 1.0)).inverse(), None);

        // A matrix with two identical columns has no inverse.
        let mut duplicate = Mat4::IDENTITY;
        duplicate.m[4] = duplicate.m[0];
        duplicate.m[5] = duplicate.m[1];
        duplicate.m[6] = duplicate.m[2];
        duplicate.m[7] = duplicate.m[3];
        assert_eq!(duplicate.inverse(), None);
    }

    #[test]
    fn matrix_vector_product_matches_transform_point_for_affine_matrices() {
        let matrix = Mat4::translation(Vec3::new(1.0, 2.0, 3.0))
            .rotate(Quat::from_euler(0.2, 0.4, -0.6));
        let point = Vec3::new(-2.0, 0.5, 1.0);
        let via_vec4 = matrix * Vec4::new(point.x, point.y, point.z, 1.0);
        let via_point = matrix.transform_point(point);
        assert!((via_vec4.xyz() - via_point).length() < 1e-6);
    }

    fn diagonal(values: [f32; 4]) -> Mat4 {
        let mut matrix = Mat4::IDENTITY;
        for (index, value) in values.iter().enumerate() {
            matrix.m[index * 5] = *value;
        }
        matrix
    }

    #[test]
    fn inverse_verdict_is_scale_invariant() {
        // Well-conditioned scalar multiples of the identity at extreme scales.
        for scale in [1e-13f32, 1e-20, 1e20, 1e30] {
            let matrix = diagonal([scale; 4]);
            let inverse = matrix
                .inverse()
                .unwrap_or_else(|| panic!("{scale}·I should be invertible"));
            assert_mat4_close(matrix * inverse, Mat4::IDENTITY, 1e-4);
        }

        // Mixed magnitudes are fine as long as every row is scaled relatively.
        let mixed = diagonal([1e20, 1e-20, 1.0, 1.0]);
        let inverse = mixed.inverse().expect("mixed diagonal should invert");
        assert_mat4_close(mixed * inverse, Mat4::IDENTITY, 1e-4);

        // The same condition number at three scales must get the same verdict.
        for scale in [1e-8f32, 1.0, 1e8] {
            let matrix = diagonal([scale, scale * 1e-6, scale, scale]);
            assert!(
                matrix.inverse().is_some(),
                "condition-1e6 matrix at scale {scale} was rejected"
            );
        }
    }

    #[test]
    fn inverse_rejects_scaled_singular_matrices() {
        for scale in [1e-20f32, 1.0, 1e20] {
            let matrix = diagonal([scale, 0.0, scale, scale]);
            assert_eq!(matrix.inverse(), None, "scale {scale}");
        }
    }

    /// `|A·B − I| / (|A|·|B| + 1)` in f64, the componentwise backward error.
    fn componentwise_backward_error(a: Mat4, b: Mat4) -> f64 {
        let mut worst = 0.0f64;
        for row in 0..4 {
            for col in 0..4 {
                let mut product = 0.0f64;
                let mut magnitude = 0.0f64;
                for k in 0..4 {
                    let av = a.m[k * 4 + row] as f64;
                    let bv = b.m[col * 4 + k] as f64;
                    product += av * bv;
                    magnitude += av.abs() * bv.abs();
                }
                let expected = if row == col { 1.0 } else { 0.0 };
                worst = worst.max((product - expected).abs() / (magnitude + 1.0));
            }
        }
        worst
    }

    #[test]
    fn inverse_handles_translation_and_column_scaling() {
        // Regression (F3): a translation column inflates its row's scale, so
        // row-only equilibration rejected perfectly representable inverses.
        for translation in [1e3f32, 1e6, 1e9, 1e11, 1e13] {
            for scale in [1e-6f32, 1e-3, 1.0, 1e6] {
                let matrix =
                    Mat4::translation(Vec3::splat(translation)).scale(Vec3::splat(scale));
                let inverse = matrix.inverse().unwrap_or_else(|| {
                    panic!("T={translation:e} S={scale:e} should be invertible")
                });
                assert!(
                    componentwise_backward_error(matrix, inverse) < 1e-4,
                    "T={translation:e} S={scale:e}"
                );

                // (T·S)⁻¹ = S⁻¹·T⁻¹: linear 1/S, translation −T/S.
                assert!(
                    (inverse.m[0] - 1.0 / scale).abs() <= (1.0 / scale).abs() * 1e-4,
                    "T={translation:e} S={scale:e} linear {:e}",
                    inverse.m[0]
                );
                let expected = -translation / scale;
                assert!(
                    (inverse.m[12] - expected).abs() <= expected.abs() * 1e-4 + 1e-3,
                    "T={translation:e} S={scale:e} translation {:e} vs {expected:e}",
                    inverse.m[12]
                );
            }
        }
    }

    #[test]
    fn inverse_accepts_column_scaled_random_matrices() {
        let mut state = 0x9e37_79b9_7f4a_7c15u64;
        for sample in 0..120 {
            let mut base = Mat4 { m: [0.0; 16] };
            for value in &mut base.m {
                *value = next_random(&mut state);
            }
            for row in 0..4 {
                base.m[row * 4 + row] += 4.0;
            }

            let row_scale = 2f32.powi((sample % 5 - 2) * 20);
            let col_scale = 2f32.powi((sample % 3 - 1) * 20);
            let mut scaled = base;
            for row in 0..4 {
                for col in 0..4 {
                    scaled.m[col * 4 + row] *= row_scale * col_scale;
                }
            }

            let inverse = scaled.inverse().unwrap_or_else(|| {
                panic!("sample {sample} (row {row_scale:e}, col {col_scale:e}) rejected")
            });
            let error = componentwise_backward_error(scaled, inverse);
            assert!(error < 1e-5, "sample {sample}: backward error {error:e}");
        }
    }

    #[test]
    fn inverse_rejects_non_finite_entries() {
        let mut nan = Mat4::IDENTITY;
        nan.m[6] = f32::NAN;
        assert_eq!(nan.inverse(), None);

        let mut inf = Mat4::IDENTITY;
        inf.m[1] = f32::INFINITY;
        assert_eq!(inf.inverse(), None);

        assert_eq!(diagonal([f32::INFINITY, 1.0, 1.0, 1.0]).inverse(), None);
        assert_eq!(diagonal([f32::NAN, 1.0, 1.0, 1.0]).inverse(), None);
    }
}
