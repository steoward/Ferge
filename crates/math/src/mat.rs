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

    /// Builds a view matrix looking from `eye` at `target`.
    ///
    /// Degenerate inputs stay usable: a zero view direction falls back to
    /// [`Vec3::FORWARD`], an `up` parallel to it picks another axis, and a
    /// translation entry that overflows `f32` saturates instead of becoming
    /// infinite (an infinite entry would leave the matrix uninvertible).
    pub fn look_at(eye: Vec3, target: Vec3, up: Vec3) -> Self {
        let mut f = (target - eye).normalize();
        if !(f.x.is_finite() && f.y.is_finite() && f.z.is_finite()) {
            // `target - eye` overflows f32 for finite endpoints at opposite
            // extremes (e.g. ±3e38), even though the direction is perfectly
            // well defined. Rescale the exact f64 difference instead. A
            // non-finite endpoint leaves `largest` non-finite and the garbage
            // propagation unchanged.
            let (dx, dy, dz) = (
                target.x as f64 - eye.x as f64,
                target.y as f64 - eye.y as f64,
                target.z as f64 - eye.z as f64,
            );
            let largest = dx.abs().max(dy.abs()).max(dz.abs());
            if largest > 0.0 && largest.is_finite() {
                f = Vec3::new(
                    (dx / largest) as f32,
                    (dy / largest) as f32,
                    (dz / largest) as f32,
                )
                .normalize();
            }
        }
        // Looking from a point at itself has no direction; any forward will do.
        if f == Vec3::ZERO {
            f = Vec3::FORWARD;
        }
        // Only the direction of `up` matters, and normalising first keeps the
        // cross product below from overflowing for huge finite `up` vectors.
        let up = up.normalize();
        let mut s = up.cross(f).normalize();
        // An `up` parallel to the view direction (looking straight up or down)
        // leaves no side vector. Choose a different up instead of silently
        // returning a zero rotation block.
        if s == Vec3::ZERO {
            let alternative = if f.x.abs() < 0.9 { Vec3::RIGHT } else { Vec3::UP };
            s = alternative.cross(f).normalize();
        }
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
        // The translation is `-eye` expressed in the view basis. Its f32 dot
        // products can overflow for extreme (but finite) eye positions;
        // recompute those in f64 and saturate so a finite input never yields a
        // non-finite matrix.
        let translation = |direction: Vec3, negate: bool| {
            let mut value = direction.dot(&eye);
            if !value.is_finite() {
                let exact = direction.x as f64 * eye.x as f64
                    + direction.y as f64 * eye.y as f64
                    + direction.z as f64 * eye.z as f64;
                if exact.is_finite() {
                    value = exact.clamp(-(f32::MAX as f64), f32::MAX as f64) as f32;
                }
            }
            if negate { -value } else { value }
        };
        m[12] = translation(s, true);
        m[13] = translation(u, true);
        m[14] = translation(f, false);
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
    /// non-finite entry, and when no candidate inverse can be certified. Rows
    /// and columns are equilibrated before elimination, so the verdict does
    /// not depend on row or column scaling (including translation columns) as
    /// long as the inverse is representable in `f32`. The elimination runs in
    /// `f64`; every candidate is checked by its componentwise backward error
    /// against the original matrix and Newton-refined before being returned,
    /// so an uncertifiable result is rejected instead of returned as garbage.
    pub fn inverse(&self) -> Option<Self> {
        if self.m.iter().any(|value| !value.is_finite()) {
            return None;
        }

        // Row-major working copy. `original` is kept in f64 for the residual
        // check; `a` is equilibrated in place.
        let mut original = [[0.0f64; 4]; 4];
        for (row, values) in original.iter_mut().enumerate() {
            for (col, value) in values.iter_mut().enumerate() {
                *value = self.m[col * 4 + row] as f64;
            }
        }
        let mut a = original;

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

        // First the strict pivot test. If it rejects, retry with a permissive
        // one: the residual certification below is the real acceptance test,
        // so a normwise-ill-conditioned but componentwise-accurate inverse is
        // not lost. Anything that cannot be certified is rejected.
        let strict_elimination = gauss_jordan(&a, PIVOT_EPSILON);
        // When the strict pivots are inconclusive the input is numerically
        // singular, and certification alone cannot decide it: it measures the
        // backward error relative to |A||B|, so an exactly singular matrix with
        // a huge candidate can look certified (it is the exact inverse of a
        // nearby matrix). Expansion arithmetic settles singularity exactly for
        // the f32 input before any fallback candidate is trusted.
        if strict_elimination.is_none() && determinant_is_exactly_zero(&original) {
            return None;
        }
        for (index, pivot_epsilon) in [PIVOT_EPSILON, FALLBACK_PIVOT_EPSILON]
            .into_iter()
            .enumerate()
        {
            let eliminated = if index == 0 {
                strict_elimination
            } else {
                gauss_jordan(&a, pivot_epsilon)
            };
            let Some(equilibrated_inverse) = eliminated else {
                continue;
            };
            let candidate = unscale(&equilibrated_inverse, &row_scale, &col_scale);
            if let Some(certified) = refine_and_certify(&original, candidate) {
                return Some(certified);
            }
        }

        // Last resort: elimination can lose a pivot entirely on matrices that
        // are ill-conditioned in f64 yet still have a certified f32 inverse
        // (dense matrices whose entries span dozens of decades). The adjugate
        // never eliminates, so it survives where pivoting cancels; the result
        // is still certified (and Newton-refined) before being returned.
        cofactor_inverse(&original).and_then(|candidate| refine_and_certify(&original, candidate))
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

/// Pivot bound for the strict pass on an equilibrated matrix.
const PIVOT_EPSILON: f64 = 1e-12;
/// Pivot bound for the retry pass. Certification, not this bound, decides
/// whether the candidate is returned.
const FALLBACK_PIVOT_EPSILON: f64 = 1e-30;
/// Largest componentwise backward error `|AB−I| / (|A||B| + 1)` accepted.
const CERTIFIED_BACKWARD_ERROR: f64 = 1e-4;

/// Gauss-Jordan elimination on a row-major matrix. Returns the row-major
/// inverse, or `None` when a pivot is at or below `pivot_epsilon` (or the
/// elimination produces non-finite values).
fn gauss_jordan(matrix: &[[f64; 4]; 4], pivot_epsilon: f64) -> Option<[[f64; 4]; 4]> {
    let mut a = *matrix;
    let mut inverse = [[0.0f64; 4]; 4];
    for (i, row) in inverse.iter_mut().enumerate() {
        row[i] = 1.0;
    }

    for col in 0..4 {
        let mut pivot = col;
        for row in (col + 1)..4 {
            if a[row][col].abs() > a[pivot][col].abs() {
                pivot = row;
            }
        }
        let pivot_value = a[pivot][col].abs();
        if pivot_value.is_nan() || pivot_value <= pivot_epsilon {
            return None;
        }
        if pivot != col {
            a.swap(pivot, col);
            inverse.swap(pivot, col);
        }

        let diag = a[col][col];
        for k in 0..4 {
            a[col][k] /= diag;
            inverse[col][k] /= diag;
        }

        for row in 0..4 {
            if row == col {
                continue;
            }
            let factor = a[row][col];
            if factor != 0.0 {
                for k in 0..4 {
                    a[row][k] -= factor * a[col][k];
                    inverse[row][k] -= factor * inverse[col][k];
                }
            }
        }
    }

    if inverse.iter().flatten().any(|value| !value.is_finite()) {
        return None;
    }
    Some(inverse)
}

/// Cofactor (adjugate) inverse in f64, `adj(A) / det(A)`.
///
/// Unlike elimination this never divides by a pivot, so it still produces a
/// candidate for matrices whose equilibrated form cancels to a zero pivot.
/// It is inaccurate for very ill-conditioned input, which is fine: callers
/// certify the result before returning it. Returns `None` when the
/// determinant is zero or non-finite.
fn cofactor_inverse(matrix: &[[f64; 4]; 4]) -> Option<[[f64; 4]; 4]> {
    fn det3(m: [[f64; 3]; 3]) -> f64 {
        m[0][0] * (m[1][1] * m[2][2] - m[1][2] * m[2][1])
            - m[0][1] * (m[1][0] * m[2][2] - m[1][2] * m[2][0])
            + m[0][2] * (m[1][0] * m[2][1] - m[1][1] * m[2][0])
    }

    let mut cofactors = [[0.0f64; 4]; 4];
    for (row, values) in cofactors.iter_mut().enumerate() {
        for (col, value) in values.iter_mut().enumerate() {
            let mut minor = [[0.0f64; 3]; 3];
            for (i, r) in (0..4).filter(|&r| r != row).enumerate() {
                for (j, c) in (0..4).filter(|&c| c != col).enumerate() {
                    minor[i][j] = matrix[r][c];
                }
            }
            let sign = if (row + col) % 2 == 0 { 1.0 } else { -1.0 };
            *value = sign * det3(minor);
        }
    }

    // Laplace expansion along the first row.
    let determinant: f64 = (0..4).map(|col| matrix[0][col] * cofactors[0][col]).sum();
    if determinant == 0.0 || !determinant.is_finite() {
        return None;
    }

    let mut inverse = [[0.0f64; 4]; 4];
    for (row, values) in inverse.iter_mut().enumerate() {
        for (col, value) in values.iter_mut().enumerate() {
            // adj(A) = cof(A)ᵀ
            *value = cofactors[col][row] / determinant;
        }
    }
    Some(inverse)
}

/// Error-free sum: `(sum, error)` with `sum + error == a + b` exactly.
fn two_sum(a: f64, b: f64) -> (f64, f64) {
    let sum = a + b;
    let b_virtual = sum - a;
    let a_virtual = sum - b_virtual;
    (sum, (a - a_virtual) + (b - b_virtual))
}

/// Error-free product via a fused multiply-add: `(product, error)` with
/// `product + error == a * b` exactly.
fn two_product(a: f64, b: f64) -> (f64, f64) {
    let product = a * b;
    (product, a.mul_add(b, -product))
}

/// Adds `value` to a non-overlapping expansion, keeping the sum exact.
fn grow_expansion(expansion: &mut Vec<f64>, value: f64) {
    let mut carry = value;
    for component in expansion.iter_mut() {
        let (sum, error) = two_sum(carry, *component);
        *component = error;
        carry = sum;
    }
    if carry != 0.0 {
        expansion.push(carry);
    }
}

/// Exact product of `f32`-derived `f64` factors as a non-overlapping expansion.
fn exact_product(factors: &[f64]) -> Vec<f64> {
    let mut expansion = vec![factors[0]];
    for &factor in &factors[1..] {
        let mut next = Vec::new();
        for &component in &expansion {
            let (product, error) = two_product(component, factor);
            grow_expansion(&mut next, product);
            grow_expansion(&mut next, error);
        }
        expansion = next;
    }
    expansion
}

/// Exact zero test for the determinant of a matrix whose entries are exact
/// `f64` copies of `f32` values.
///
/// Every product and sum is kept as an error-free expansion, so the test does
/// not suffer from the catastrophic cancellation that makes the plain `f64`
/// determinant of an ill-scaled singular matrix a rounding artifact.
fn determinant_is_exactly_zero(matrix: &[[f64; 4]; 4]) -> bool {
    let mut determinant: Vec<f64> = Vec::new();
    for i0 in 0..4 {
        for i1 in 0..4 {
            if i1 == i0 {
                continue;
            }
            for i2 in 0..4 {
                if i2 == i0 || i2 == i1 {
                    continue;
                }
                for i3 in 0..4 {
                    if i3 == i0 || i3 == i1 || i3 == i2 {
                        continue;
                    }
                    let permutation = [i0, i1, i2, i3];
                    let mut inversions = 0;
                    for a in 0..4 {
                        for b in (a + 1)..4 {
                            if permutation[a] > permutation[b] {
                                inversions += 1;
                            }
                        }
                    }
                    let sign = if inversions % 2 == 0 { 1.0 } else { -1.0 };
                    let factors = [
                        matrix[0][permutation[0]],
                        matrix[1][permutation[1]],
                        matrix[2][permutation[2]],
                        matrix[3][permutation[3]],
                    ];
                    for component in exact_product(&factors) {
                        grow_expansion(&mut determinant, sign * component);
                    }
                }
            }
        }
    }
    determinant.iter().all(|component| *component == 0.0)
}

/// Undoes the equilibration: `A⁻¹ = C⁻¹ · Aeq⁻¹ · R⁻¹`.
fn unscale(
    inverse: &[[f64; 4]; 4],
    row_scale: &[f64; 4],
    col_scale: &[f64; 4],
) -> [[f64; 4]; 4] {
    let mut out = [[0.0f64; 4]; 4];
    for (row, values) in out.iter_mut().enumerate() {
        for (col, value) in values.iter_mut().enumerate() {
            *value = inverse[row][col] / (col_scale[row] * row_scale[col]);
        }
    }
    out
}

fn mul_4x4(a: &[[f64; 4]; 4], b: &[[f64; 4]; 4]) -> [[f64; 4]; 4] {
    let mut out = [[0.0f64; 4]; 4];
    for (row, values) in out.iter_mut().enumerate() {
        for (col, value) in values.iter_mut().enumerate() {
            let mut sum = 0.0f64;
            for k in 0..4 {
                sum += a[row][k] * b[k][col];
            }
            *value = sum;
        }
    }
    out
}

/// Rounds the candidate to f32 and accepts it only when its componentwise
/// backward error against the original matrix is small.
fn certify(original: &[[f64; 4]; 4], candidate: &[[f64; 4]; 4]) -> Option<Mat4> {
    let mut m = [0.0f32; 16];
    for (row, values) in candidate.iter().enumerate() {
        for (col, value) in values.iter().enumerate() {
            let rounded = *value as f32;
            if !rounded.is_finite() {
                return None;
            }
            m[col * 4 + row] = rounded;
        }
    }

    let mut worst = 0.0f64;
    for (row, original_row) in original.iter().enumerate() {
        for col in 0..4 {
            let mut product = 0.0f64;
            let mut magnitude = 0.0f64;
            for (k, a) in original_row.iter().enumerate() {
                let b = m[col * 4 + k] as f64;
                product += a * b;
                magnitude += a.abs() * b.abs();
            }
            let expected = if row == col { 1.0 } else { 0.0 };
            worst = worst.max((product - expected).abs() / (magnitude + 1.0));
        }
    }

    if worst <= CERTIFIED_BACKWARD_ERROR {
        Some(Mat4 { m })
    } else {
        None
    }
}

/// Newton refinement on the inverse (`B ← B(2I − A·B)`) with certification
/// after each step. Returns `None` when no iterate is trustworthy.
fn refine_and_certify(
    original: &[[f64; 4]; 4],
    mut candidate: [[f64; 4]; 4],
) -> Option<Mat4> {
    for _ in 0..4 {
        if let Some(matrix) = certify(original, &candidate) {
            return Some(matrix);
        }

        let product = mul_4x4(original, &candidate);
        let mut residual = [[0.0f64; 4]; 4];
        for (row, values) in residual.iter_mut().enumerate() {
            for (col, value) in values.iter_mut().enumerate() {
                *value = if row == col { 1.0 } else { 0.0 } - product[row][col];
            }
        }
        let correction = mul_4x4(&candidate, &residual);
        for (row, values) in candidate.iter_mut().enumerate() {
            for (col, value) in values.iter_mut().enumerate() {
                *value += correction[row][col];
            }
        }
        if candidate.iter().flatten().any(|value| !value.is_finite()) {
            return None;
        }
    }
    certify(original, &candidate)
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
    fn look_at_degenerate_inputs_still_produce_an_orthonormal_basis() {
        // Regression: an `up` parallel to the view direction (looking straight
        // down) used to zero the whole rotation block, as did eye == target.
        for (eye, target) in [
            (Vec3::new(0.0, 10.0, 0.0), Vec3::ZERO),
            (Vec3::new(1.0, 2.0, 3.0), Vec3::new(1.0, 2.0, 3.0)),
        ] {
            let view = Mat4::look_at(eye, target, Vec3::UP);
            let origin = view.transform_point(eye);
            assert!(
                origin.length() < 1e-5,
                "eye {eye:?} target {target:?} does not map to the origin: {origin:?}"
            );

            let rows = [
                Vec3::new(view.m[0], view.m[4], view.m[8]),
                Vec3::new(view.m[1], view.m[5], view.m[9]),
                Vec3::new(view.m[2], view.m[6], view.m[10]),
            ];
            for row in rows {
                assert!((row.length() - 1.0).abs() < 1e-5, "row {row:?} is not unit");
            }
            for i in 0..3 {
                for j in (i + 1)..3 {
                    assert!(rows[i].dot(&rows[j]).abs() < 1e-5, "rows {i}/{j} not orthogonal");
                }
            }
        }
    }

    #[test]
    fn look_at_extreme_translation_stays_finite_and_invertible() {
        // Regression: an eye at f32::MAX overflowed the translation dot
        // product to -inf, leaving the view matrix with no inverse at all.
        let view = Mat4::look_at(Vec3::splat(f32::MAX), Vec3::ZERO, Vec3::UP);
        assert!(
            view.m.iter().all(|value| value.is_finite()),
            "extreme eye produced a non-finite view matrix: {:?}",
            view.m
        );
        assert!(view.inverse().is_some(), "the view matrix must stay invertible");

        // Non-finite input still propagates (garbage in, garbage out).
        let infinite = Mat4::look_at(Vec3::splat(f32::INFINITY), Vec3::ZERO, Vec3::UP);
        assert!(infinite.m.iter().any(|value| !value.is_finite()));
    }

    #[test]
    fn look_at_extreme_direction_and_up_stay_finite() {
        // `target - eye` overflows f32 for finite endpoints at opposite
        // extremes, and crossing two huge direction vectors overflows before
        // normalisation. Both directions are fine mathematically.
        let cases = [
            (
                Vec3::new(3e38, 0.0, 0.0),
                Vec3::new(-3e38, 0.0, 0.0),
                Vec3::UP,
            ),
            (
                Vec3::ZERO,
                Vec3::new(1.0, -1.0, 0.0),
                Vec3::new(3e38, 3e38, 0.0),
            ),
        ];
        for (eye, target, up) in cases {
            let view = Mat4::look_at(eye, target, up);
            assert!(
                view.m.iter().all(|value| value.is_finite()),
                "finite look_at input produced a non-finite view: {:?}",
                view.m
            );
            assert!(view.inverse().is_some(), "the view matrix must stay invertible");

            let rows = [
                Vec3::new(view.m[0], view.m[4], view.m[8]),
                Vec3::new(view.m[1], view.m[5], view.m[9]),
                Vec3::new(view.m[2], view.m[6], view.m[10]),
            ];
            for row in rows {
                assert!((row.length() - 1.0).abs() < 1e-5, "row {row:?} is not unit");
            }
            for i in 0..3 {
                for j in (i + 1)..3 {
                    assert!(rows[i].dot(&rows[j]).abs() < 1e-5, "rows {i}/{j} not orthogonal");
                }
            }
        }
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

    #[test]
    fn transform_point_divides_only_for_projective_matrices() {
        // Regression (qa-math-platform F17): the `Mat4 * Vec4` equivalence is
        // affine-only; a projective matrix differs by the perspective divide.
        let projection =
            Mat4::perspective(1.2, 16.0 / 9.0, 0.1, 100.0);
        let point = Vec3::new(1.0, 2.0, 3.0);
        let via_vec4 = projection * Vec4::new(point.x, point.y, point.z, 1.0);
        let via_point = projection.transform_point(point);
        assert!(via_vec4.w != 1.0 && via_vec4.w != 0.0);
        assert!((via_vec4.xyz() / via_vec4.w - via_point).length() < 1e-6);

        // `w == 0` (the plane at infinity) is returned undivided by contract.
        // Clearing `m[15]` makes the chosen point actually hit `w == 0`: with
        // the identity's `m[15] = 1` the homogeneous `w` would be `z + 1 = 1`,
        // the divide branch would be taken, and even an always-divide
        // implementation would pass this subcase.
        let mut on_camera_plane = Mat4::IDENTITY;
        on_camera_plane.m[11] = 1.0; // w = z
        on_camera_plane.m[15] = 0.0;
        let point_on_camera_plane = Vec3::new(1.0, 2.0, 0.0);
        let homogeneous = on_camera_plane * Vec4::new(1.0, 2.0, 0.0, 1.0);
        assert_eq!(homogeneous.w, 0.0);
        assert_eq!(
            on_camera_plane.transform_point(point_on_camera_plane),
            point_on_camera_plane
        );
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
    fn permissive_elimination_accepts_tiny_but_nonzero_pivots() {
        // Regression (MATH-2): the strict pivot test rejects this, but the
        // inverse exists and is representable.
        let matrix = [
            [1.0, 0.0, 0.0, 0.0],
            [0.0, 1e-20, 0.0, 0.0],
            [0.0, 0.0, 1.0, 0.0],
            [0.0, 0.0, 0.0, 1.0],
        ];
        assert!(gauss_jordan(&matrix, PIVOT_EPSILON).is_none());
        let inverse =
            gauss_jordan(&matrix, FALLBACK_PIVOT_EPSILON).expect("tiny pivot is invertible");
        assert!((inverse[1][1] - 1e20).abs() / 1e20 < 1e-6);
    }

    #[test]
    fn refinement_certifies_a_perturbed_inverse() {
        let original = [
            [1.0, 0.0, 0.0, 0.0],
            [0.0, 2.0, 0.0, 0.0],
            [0.0, 0.0, 3.0, 0.0],
            [0.0, 0.0, 0.0, 4.0],
        ];
        let perturbed = [
            [1.0, 0.0, 0.0, 0.0],
            [0.0, 0.5, 0.0, 0.0],
            [0.0, 0.0, 1.0 / 3.0 + 1e-3, 0.0],
            [0.0, 0.0, 0.0, 0.25],
        ];
        assert!(certify(&original, &perturbed).is_none());
        let certified = refine_and_certify(&original, perturbed).expect("refinement should fix it");
        assert!((certified.m[10] - 1.0 / 3.0).abs() < 1e-5);
    }

    #[test]
    fn inverse_rescues_matrices_whose_elimination_pivot_cancels() {
        // Regression: entries spanning dozens of decades make the f64
        // elimination lose a pivot entirely, yet a certified f32 inverse
        // exists (independent f64 cofactor reference, backward error ~2.6e-8).
        // The adjugate fallback must recover it.
        let matrix = Mat4 {
            m: [
                -3.6544656e-10, 4.1712327e31, 1.7270637e-22, -1.0551231e-30,
                -3.6117246e19, -2.7609828e-24, 8.5877394e30, -4.4216034e27,
                -1.2585904e28, 3.857142e-30, 2.9863578e-9, 3.5970212e-31,
                -2.7995518e-17, -2.7720247e27, -1.0777084e-33, -3.7114434e-33,
            ],
        };
        let inverse = matrix
            .inverse()
            .expect("a certified f32 inverse exists for this matrix");
        let error = componentwise_backward_error(matrix, inverse);
        assert!(error < 1e-4, "backward error {error:e}");
    }

    #[test]
    fn inverse_rejects_scaled_duplicate_rows() {
        // Guards the adjugate fallback: a zero determinant must stay a
        // rejection at every scale, including where the cofactor expansion
        // could round to a tiny nonzero determinant.
        for scale in [1e-20f32, 1.0, 1e20] {
            let mut matrix = diagonal([scale; 4]);
            for col in 0..4 {
                matrix.m[col * 4 + 1] = matrix.m[col * 4];
            }
            assert_eq!(matrix.inverse(), None, "scale {scale}");
        }
    }

    #[test]
    fn inverse_never_returns_an_uncertified_result_for_log_scaled_matrices() {
        // Regression (MATH-1): dense matrices with entries spanning 1e±30 used
        // to yield `Some` with componentwise backward error up to 1.0.
        let mut mantissa_state = 0x0123_4567_89ab_cdefu64;
        let mut exponent_state = 0xdead_beef_cafe_f00du64;
        for sample in 0..1000 {
            let mut m = [0.0f32; 16];
            for value in &mut m {
                let mantissa = next_random(&mut mantissa_state) * 3.0;
                exponent_state = exponent_state
                    .wrapping_mul(6364136223846793005)
                    .wrapping_add(1442695040888963407);
                let exponent = ((exponent_state >> 40) % 61) as i32 - 30;
                *value = mantissa * 10f32.powi(exponent);
            }
            let matrix = Mat4 { m };
            if let Some(inverse) = matrix.inverse() {
                let error = componentwise_backward_error(matrix, inverse);
                assert!(
                    error <= 1e-4,
                    "sample {sample}: returned an uncertified inverse (error {error:e})"
                );
            }
        }
    }

    #[test]
    fn inverse_rejects_or_certifies_the_reported_garbage_case() {
        let matrix = Mat4 {
            m: [
                2.3107686e-23, 1.5779084e20, -5.109033e18, 7.064359e19,
                4.3098995e-16, 4.4681284e-25, -4.761343e-20, -3.8386046e-25,
                -9.312534e28, 2.1683756e-18, -1.1674307e29, -2.3467044e19,
                3.7430233e-15, 2.281377e16, -3.7294985e-21, 148_922_930.0,
            ],
        };
        if let Some(inverse) = matrix.inverse() {
            let error = componentwise_backward_error(matrix, inverse);
            assert!(error <= 1e-4, "returned an uncertified inverse (error {error:e})");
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

    /// `perspective` had no test in this crate. A wrong sign or a transposed
    /// depth row silently mirrors or shears the whole scene, so pin the clip
    /// space mapping: near plane at z = -1, far plane at z = +1, `w = -z`, and
    /// the frustum edge at the near plane landing on x = y = 1.
    #[test]
    fn perspective_maps_the_view_frustum_into_clip_space() {
        let fov = std::f32::consts::FRAC_PI_3;
        let aspect = 16.0f32 / 9.0;
        let (near, far) = (0.5f32, 100.0f32);
        let projection = Mat4::perspective(fov, aspect, near, far);

        let ndc = |point: Vec3| {
            let clip = projection * Vec4::new(point.x, point.y, point.z, 1.0);
            assert!(clip.w != 0.0, "clip w must not vanish inside the frustum");
            clip.xyz() / clip.w
        };

        let near_centre = ndc(Vec3::new(0.0, 0.0, -near));
        assert!((near_centre.z + 1.0).abs() < 1e-5, "{near_centre:?}");
        let far_centre = ndc(Vec3::new(0.0, 0.0, -far));
        assert!((far_centre.z - 1.0).abs() < 1e-4, "{far_centre:?}");

        let half_height = (fov * 0.5).tan() * near;
        let top = ndc(Vec3::new(0.0, half_height, -near));
        assert!((top.y - 1.0).abs() < 1e-5, "{top:?}");
        let right = ndc(Vec3::new(half_height * aspect, 0.0, -near));
        assert!((right.x - 1.0).abs() < 1e-5, "{right:?}");
    }

    #[test]
    fn orthographic_maps_the_box_onto_the_clip_cube() {
        let (left, right, bottom, top, near, far) = (-2.0f32, 6.0, -3.0, 5.0, 1.0, 11.0);
        let projection = Mat4::orthographic(left, right, bottom, top, near, far);

        let ndc = |point: Vec3| {
            let clip = projection * Vec4::new(point.x, point.y, point.z, 1.0);
            assert_eq!(clip.w, 1.0, "an orthogonal projection has w = 1");
            clip.xyz()
        };

        let min = ndc(Vec3::new(left, bottom, -near));
        let max = ndc(Vec3::new(right, top, -far));
        for (actual, expected) in [(min, -1.0f32), (max, 1.0f32)] {
            for component in [actual.x, actual.y, actual.z] {
                assert!((component - expected).abs() < 1e-5, "{actual:?}");
            }
        }

        // The box centre maps to the origin, so an off-centre box does not
        // shift the near plane.
        let centre = ndc(Vec3::new(
            (left + right) * 0.5,
            (bottom + top) * 0.5,
            -(near + far) * 0.5,
        ));
        assert!(centre.length() < 1e-5, "{centre:?}");
    }

    /// The projection builders divide by their parameter spans, and the math
    /// crate deliberately does not guard that: `crate::render::camera`
    /// documents the split ("must keep unguarded `perspective` semantics for
    /// callers that build matrices by hand") and sanitises its own lens fields
    /// before calling here. Pin the degenerate output entry by entry so a later
    /// "hardening" cannot silently change what projection consumers receive,
    /// plus the consequence that such a matrix cannot be inverted.
    #[test]
    fn degenerate_projection_bounds_divide_by_zero_by_design() {
        // `m` is column-major: index 0 is the x scale, 5 the y scale, 10 the
        // depth scale and 14 the depth offset.
        let cases = [
            (
                "empty box",
                Mat4::orthographic(1.0, 1.0, 2.0, 3.0, 0.1, 10.0),
                vec![0usize],
            ),
            (
                "zero fov",
                Mat4::perspective(0.0, 16.0 / 9.0, 0.1, 10.0),
                vec![0, 5],
            ),
            (
                "zero aspect",
                Mat4::perspective(std::f32::consts::FRAC_PI_3, 0.0, 0.1, 10.0),
                vec![0],
            ),
            (
                "flat depth",
                Mat4::perspective(std::f32::consts::FRAC_PI_3, 1.0, 2.0, 2.0),
                vec![10, 14],
            ),
        ];

        for (name, matrix, non_finite) in cases {
            for index in non_finite {
                assert!(
                    !matrix.m[index].is_finite(),
                    "{name}: entry {index} should divide by zero, got {}",
                    matrix.m[index]
                );
            }
            assert!(matrix.inverse().is_none(), "{name} must not invert");
        }
    }

    /// The axis-rotation constructors had no test in this crate; a swapped or
    /// left-handed axis silently rolls geometry. Pin each one against the
    /// quaternion form and against its own axis being fixed.
    #[test]
    fn axis_rotation_constructors_match_the_quaternion_form() {
        let angle = 0.7f32;
        let cases = [
            ("x", Mat4::rotation_x(angle), Vec3::RIGHT, Vec3::UP),
            ("y", Mat4::rotation_y(angle), Vec3::UP, Vec3::FORWARD),
            ("z", Mat4::rotation_z(angle), Vec3::FORWARD, Vec3::RIGHT),
        ];

        for (name, matrix, axis, perpendicular) in cases {
            let expected = Quat::from_axis_angle(axis, angle).to_mat3();
            for row in 0..3 {
                for col in 0..3 {
                    // `to_mat3` is row-major; `Mat4` storage is column-major.
                    assert!(
                        (matrix.m[col * 4 + row] - expected[row * 3 + col]).abs() < 1e-6,
                        "rotation_{name} differs from the quaternion form at ({row}, {col})"
                    );
                }
            }

            let fixed = matrix.transform_vector(axis);
            assert!(
                (fixed - axis).length() < 1e-6,
                "rotation_{name} must leave {axis:?} fixed, got {fixed:?}"
            );
            let moved = matrix.transform_vector(perpendicular);
            assert!(
                (moved - perpendicular).length() > 0.1,
                "rotation_{name} must move {perpendicular:?}"
            );
        }
    }

    #[test]
    fn inverse_rejects_exactly_singular_dependent_rows() {
        // Rows 0/1 hold integers below 2^22, so `row 3 = row 0 + row 1` is exact
        // in f32 and the matrix is exactly singular. The 3x3 minors still round
        // in f64, so the backward-error certification alone used to accept a
        // huge candidate: it is the exact inverse of a nearby nonsingular
        // matrix and |A||B| makes its relative residual look tiny.
        let mut state = 0x0bad_f00d_1234_5678u64;
        for sample in 0..100 {
            let mut m = [0.0f32; 16];
            for value in &mut m[0..12] {
                *value = (next_random(&mut state) * 4.0e6).round();
            }
            for col in 0..4 {
                m[12 + col] = m[col] + m[4 + col];
            }
            assert_eq!(
                Mat4 { m }.inverse(),
                None,
                "sample {sample} is exactly singular (row 3 = row 0 + row 1)"
            );
        }
    }

    #[test]
    fn exact_determinant_test_agrees_with_exact_arithmetic() {
        // Integer entries make `column 3 = column 0 + column 1` exact (the
        // matrix below is column-major: col 3 = [3,5,2,4] = [2,1,0,3] + [1,4,2,1]),
        // so the exact determinant is zero even though the plain f64 cofactor
        // expansion can round to a non-zero value. Perturbing one entry breaks
        // the dependence.
        let m: [f32; 16] = [
            2.0, 1.0, 0.0, 3.0,
            1.0, 4.0, 2.0, 1.0,
            3.0, 1.0, 5.0, 2.0,
            3.0, 5.0, 2.0, 4.0,
        ];
        let to_f64 = |m: &[f32; 16]| {
            let mut out = [[0.0f64; 4]; 4];
            for row in 0..4 {
                for col in 0..4 {
                    out[row][col] = m[col * 4 + row] as f64;
                }
            }
            out
        };
        assert!(determinant_is_exactly_zero(&to_f64(&m)));
        let mut perturbed = m;
        perturbed[12] += 0.5;
        assert!(!determinant_is_exactly_zero(&to_f64(&perturbed)));
    }
}
