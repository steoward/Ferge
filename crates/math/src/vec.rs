#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Vec2 {
    pub x: f32,
    pub y: f32,
}

impl Vec2 {
    pub const fn new(x: f32, y: f32) -> Self {
        Self { x, y }
    }

    pub const ZERO: Self = Self::new(0.0, 0.0);
    pub const ONE: Self = Self::new(1.0, 1.0);

    pub fn length(&self) -> f32 {
        (self.x as f64).hypot(self.y as f64) as f32
    }

    /// Returns a unit vector in the same direction.
    ///
    /// Scale-safe: zero-length and non-finite vectors are returned unchanged.
    pub fn normalize(&self) -> Self {
        let largest = self.x.abs().max(self.y.abs());
        if largest == 0.0 || !largest.is_finite() {
            return *self;
        }
        let scaled = *self / largest;
        let len = scaled.length();
        if len > 0.0 {
            scaled * (1.0 / len)
        } else {
            *self
        }
    }

    pub fn dot(&self, other: &Self) -> f32 {
        self.x * other.x + self.y * other.y
    }
}

impl std::ops::Add for Vec2 {
    type Output = Self;
    fn add(self, other: Self) -> Self {
        Self::new(self.x + other.x, self.y + other.y)
    }
}

impl std::ops::Sub for Vec2 {
    type Output = Self;
    fn sub(self, other: Self) -> Self {
        Self::new(self.x - other.x, self.y - other.y)
    }
}

impl std::ops::Mul<f32> for Vec2 {
    type Output = Self;
    fn mul(self, scalar: f32) -> Self {
        Self::new(self.x * scalar, self.y * scalar)
    }
}

impl std::ops::Div<f32> for Vec2 {
    type Output = Self;
    fn div(self, scalar: f32) -> Self {
        Self::new(self.x / scalar, self.y / scalar)
    }
}

#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Vec3 {
    pub x: f32,
    pub y: f32,
    pub z: f32,
}

impl Vec3 {
    pub const fn new(x: f32, y: f32, z: f32) -> Self {
        Self { x, y, z }
    }

    pub const ZERO: Self = Self::new(0.0, 0.0, 0.0);
    pub const ONE: Self = Self::new(1.0, 1.0, 1.0);
    pub const UP: Self = Self::new(0.0, 1.0, 0.0);
    pub const DOWN: Self = Self::new(0.0, -1.0, 0.0);
    pub const RIGHT: Self = Self::new(1.0, 0.0, 0.0);
    pub const LEFT: Self = Self::new(-1.0, 0.0, 0.0);
    pub const FORWARD: Self = Self::new(0.0, 0.0, 1.0);
    pub const BACKWARD: Self = Self::new(0.0, 0.0, -1.0);

    pub const fn splat(val: f32) -> Self {
        Self::new(val, val, val)
    }

    pub fn length(&self) -> f32 {
        (self.x as f64)
            .hypot(self.y as f64)
            .hypot(self.z as f64) as f32
    }

    /// Squared length. Fast, but overflows to `inf` for very large vectors;
    /// use [`Self::length`] when scale matters.
    pub fn length_squared(&self) -> f32 {
        self.x * self.x + self.y * self.y + self.z * self.z
    }

    /// Returns a unit vector in the same direction.
    ///
    /// Scale-safe: zero-length and non-finite vectors are returned unchanged.
    pub fn normalize(&self) -> Self {
        let largest = self.x.abs().max(self.y.abs()).max(self.z.abs());
        if largest == 0.0 || !largest.is_finite() {
            return *self;
        }
        let scaled = *self / largest;
        let len = scaled.length();
        if len > 0.0 {
            scaled * (1.0 / len)
        } else {
            *self
        }
    }

    pub fn dot(&self, other: &Self) -> f32 {
        self.x * other.x + self.y * other.y + self.z * other.z
    }

    pub fn cross(&self, other: Self) -> Self {
        Self::new(
            self.y * other.z - self.z * other.y,
            self.z * other.x - self.x * other.z,
            self.x * other.y - self.y * other.x,
        )
    }

    pub fn lerp(&self, other: &Self, t: f32) -> Self {
        // Convex form: `self + (other - self) * t` overflows to infinity for
        // opposite huge endpoints, so the midpoint (and even t = 1) can be
        // wrong. Weighting each endpoint first keeps every intermediate value
        // bounded by the larger endpoint for t in [0, 1]. The weights are
        // evaluated in f64: `(1 - t) + t` rounds to slightly more than 1 in
        // f32, which made even `lerp(a, a, t)` overflow for huge `a` and
        // `t` outside [0, 1]. A finite exact result is saturated to the f32
        // range on narrowing instead of becoming infinite.
        let t = t as f64;
        let blend = |a: f32, b: f32| {
            let value = a as f64 * (1.0 - t) + b as f64 * t;
            if value.is_finite() {
                value.clamp(-(f32::MAX as f64), f32::MAX as f64) as f32
            } else {
                value as f32
            }
        };
        Self::new(blend(self.x, other.x), blend(self.y, other.y), blend(self.z, other.z))
    }

    /// Mirrors this vector about the plane whose normal is `normal`.
    ///
    /// Matches the GLSL `reflect` convention: `self` points *towards* the
    /// surface and `normal` is the normalized surface normal. Debug builds
    /// assert that the normal is unit length.
    pub fn reflect(&self, normal: &Self) -> Self {
        debug_assert!(
            (normal.length_squared() - 1.0).abs() < 1e-3,
            "reflect expects a unit normal, got {normal:?}"
        );
        *self - *normal * (2.0 * self.dot(normal))
    }

    /// Refracts this vector through a surface with the given normal.
    ///
    /// Follows the GLSL `refract` contract: `self` and `normal` should be unit
    /// length, `normal` should oppose the incident vector, and `eta` is the
    /// ratio of the incident to the transmitted index of refraction.
    ///
    /// Returns [`Vec3::ZERO`] on total internal reflection, and also for
    /// degenerate input instead of inventing a ray: a zero-length incident or
    /// normal, any non-finite component, or an `eta` that is not finite and
    /// positive. Debug builds assert that non-degenerate inputs are unit
    /// length; release behaviour for non-unit inputs is unspecified.
    pub fn refract(&self, normal: &Self, eta: f32) -> Self {
        if !eta.is_finite() || eta <= 0.0 {
            return Self::ZERO;
        }
        let finite = |v: &Self| v.x.is_finite() && v.y.is_finite() && v.z.is_finite();
        if !finite(self)
            || !finite(normal)
            || self.length_squared() == 0.0
            || normal.length_squared() == 0.0
        {
            return Self::ZERO;
        }
        debug_assert!(
            (self.length_squared() - 1.0).abs() < 1e-3,
            "refract expects a unit incident vector, got {self:?}"
        );
        debug_assert!(
            (normal.length_squared() - 1.0).abs() < 1e-3,
            "refract expects a unit normal, got {normal:?}"
        );

        // Factored form in f64: η(I − N·cosᵢ) − N·√k. The textbook
        // η·I − N(η·cosᵢ + √k) cancels catastrophically for large η, and f64
        // keeps η² from overflowing.
        let cos_i = self.dot(normal) as f64;
        let eta = eta as f64;
        let k = 1.0 - eta * eta * (1.0 - cos_i * cos_i);
        // A NaN discriminant counts as total internal reflection.
        if k.is_nan() || k < 0.0 {
            Self::ZERO
        } else {
            let root = k.sqrt();
            let (nx, ny, nz) = (normal.x as f64, normal.y as f64, normal.z as f64);
            Vec3::new(
                (eta * (self.x as f64 - nx * cos_i) - nx * root) as f32,
                (eta * (self.y as f64 - ny * cos_i) - ny * root) as f32,
                (eta * (self.z as f64 - nz * cos_i) - nz * root) as f32,
            )
        }
    }

    /// Projects this vector onto the plane through the origin with the given
    /// normal.
    ///
    /// The normal must be unit length; debug builds assert it.
    pub fn project_on_plane(&self, normal: &Self) -> Self {
        debug_assert!(
            (normal.length_squared() - 1.0).abs() < 1e-3,
            "project_on_plane expects a unit normal, got {normal:?}"
        );
        *self - *normal * self.dot(normal)
    }

    /// Clamps this vector's length to at most `max`, preserving direction.
    ///
    /// The length is computed scale-safely (by dividing out the largest
    /// component first), so very large and very small vectors behave
    /// correctly. A negative or NaN `max` is treated as zero, and a vector
    /// with non-finite components becomes [`Vec3::ZERO`].
    pub fn clamp_length(&self, max: f32) -> Self {
        if !self.x.is_finite() || !self.y.is_finite() || !self.z.is_finite() {
            return Self::ZERO;
        }
        let max = max.max(0.0);
        let largest = self.x.abs().max(self.y.abs()).max(self.z.abs());
        if largest == 0.0 {
            return *self;
        }
        // Components of `scaled` are at most 1, so neither the square sum nor
        // the comparison below can overflow.
        let scaled = *self / largest;
        let scaled_length = scaled.length();
        if largest * scaled_length > max {
            // Scale the already-normalised vector by `max` instead of
            // multiplying `self` by `(max / largest) / scaled_length`: with a
            // huge vector and a tiny `max` that ratio underflows to zero and
            // the representable result would collapse to ZERO.
            scaled * (max / scaled_length)
        } else {
            *self
        }
    }
}

impl Default for Vec3 {
    fn default() -> Self {
        Self::ZERO
    }
}

impl Default for Vec4 {
    fn default() -> Self {
        Self::ZERO
    }
}

impl Default for Vec2 {
    fn default() -> Self {
        Self::ZERO
    }
}

impl std::ops::Add for Vec3 {
    type Output = Self;
    fn add(self, other: Self) -> Self {
        Self::new(self.x + other.x, self.y + other.y, self.z + other.z)
    }
}

impl std::ops::Sub for Vec3 {
    type Output = Self;
    fn sub(self, other: Self) -> Self {
        Self::new(self.x - other.x, self.y - other.y, self.z - other.z)
    }
}

impl std::ops::Mul<f32> for Vec3 {
    type Output = Self;
    fn mul(self, scalar: f32) -> Self {
        Self::new(self.x * scalar, self.y * scalar, self.z * scalar)
    }
}

impl std::ops::Div<f32> for Vec3 {
    type Output = Self;
    fn div(self, scalar: f32) -> Self {
        Self::new(self.x / scalar, self.y / scalar, self.z / scalar)
    }
}

impl std::ops::Neg for Vec3 {
    type Output = Self;
    fn neg(self) -> Self {
        Self::new(-self.x, -self.y, -self.z)
    }
}

#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Vec4 {
    pub x: f32,
    pub y: f32,
    pub z: f32,
    pub w: f32,
}

impl Vec4 {
    pub const fn new(x: f32, y: f32, z: f32, w: f32) -> Self {
        Self { x, y, z, w }
    }

    pub const ZERO: Self = Self::new(0.0, 0.0, 0.0, 0.0);
    pub const ONE: Self = Self::new(1.0, 1.0, 1.0, 1.0);

    pub const fn splat(value: f32) -> Self {
        Self::new(value, value, value, value)
    }

    pub fn xyz(&self) -> Vec3 {
        Vec3::new(self.x, self.y, self.z)
    }
}

impl std::ops::Add for Vec4 {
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

impl std::ops::Sub for Vec4 {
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

impl std::ops::Mul<f32> for Vec4 {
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

impl std::ops::AddAssign for Vec2 {
    fn add_assign(&mut self, other: Self) {
        self.x += other.x;
        self.y += other.y;
    }
}

impl std::ops::SubAssign for Vec2 {
    fn sub_assign(&mut self, other: Self) {
        self.x -= other.x;
        self.y -= other.y;
    }
}

impl std::ops::AddAssign for Vec3 {
    fn add_assign(&mut self, other: Self) {
        self.x += other.x;
        self.y += other.y;
        self.z += other.z;
    }
}

impl std::ops::SubAssign for Vec3 {
    fn sub_assign(&mut self, other: Self) {
        self.x -= other.x;
        self.y -= other.y;
        self.z -= other.z;
    }
}

impl std::ops::MulAssign<f32> for Vec3 {
    fn mul_assign(&mut self, scalar: f32) {
        self.x *= scalar;
        self.y *= scalar;
        self.z *= scalar;
    }
}

impl std::ops::AddAssign for Vec4 {
    fn add_assign(&mut self, other: Self) {
        self.x += other.x;
        self.y += other.y;
        self.z += other.z;
        self.w += other.w;
    }
}

impl std::ops::SubAssign for Vec4 {
    fn sub_assign(&mut self, other: Self) {
        self.x -= other.x;
        self.y -= other.y;
        self.z -= other.z;
        self.w -= other.w;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn assert_close(actual: Vec3, expected: Vec3) {
        assert!(
            (actual - expected).length() < 1e-5,
            "expected {expected:?}, got {actual:?}"
        );
    }

    #[test]
    fn cross_follows_right_hand_rule() {
        assert_eq!(Vec3::RIGHT.cross(Vec3::UP), Vec3::FORWARD);
        assert_eq!(Vec3::UP.cross(Vec3::FORWARD), Vec3::RIGHT);
        assert_eq!(Vec3::FORWARD.cross(Vec3::RIGHT), Vec3::UP);
    }

    #[test]
    fn normalize_zero_is_zero() {
        assert_eq!(Vec3::ZERO.normalize(), Vec3::ZERO);
        assert!((Vec3::new(3.0, 4.0, 0.0).normalize().length() - 1.0).abs() < 1e-6);
    }

    #[test]
    fn lerp_hits_both_endpoints() {
        let a = Vec3::new(1.0, 2.0, 3.0);
        let b = Vec3::new(5.0, -2.0, 0.0);
        assert_close(a.lerp(&b, 0.0), a);
        assert_close(a.lerp(&b, 1.0), b);
        assert_close(a.lerp(&b, 0.5), Vec3::new(3.0, 0.0, 1.5));
    }

    #[test]
    fn lerp_is_stable_at_extreme_magnitudes() {
        // Regression: `a + (b - a) * t` overflowed the difference to infinity
        // for opposite huge endpoints, so the midpoint became +/-inf and
        // t = 1 did not even return `b`.
        let a = Vec3::new(3e38, 0.0, 0.0);
        let b = Vec3::new(-3e38, 0.0, 0.0);
        assert_eq!(a.lerp(&b, 0.5), Vec3::ZERO);
        assert_eq!(a.lerp(&b, 0.0), a);
        assert_eq!(a.lerp(&b, 1.0), b);
    }

    #[test]
    fn lerp_extrapolation_with_huge_endpoints_stays_finite() {
        // Regression (qa-wave15-merges F3): the f32 weights of the convex form
        // do not sum to exactly 1, so `lerp(a, a, t)` overflowed for huge `a`
        // and t outside [0, 1]. The exact result here is `a` itself.
        let a = Vec3::new(3e38, 0.0, 0.0);
        for t in [-1.0f32, 2.0, 10.0] {
            assert_eq!(a.lerp(&a, t), a, "t = {t}");
        }

        // Overshoot between opposite huge endpoints: exact -9e38 is not
        // representable, so it saturates at the f32 bound instead of inf.
        let b = Vec3::new(-3e38, 0.0, 0.0);
        assert_eq!(a.lerp(&b, 2.0), Vec3::new(-f32::MAX, 0.0, 0.0));

        // Non-finite endpoints keep their IEEE result.
        assert!(Vec3::new(f32::INFINITY, 0.0, 0.0).lerp(&Vec3::ZERO, 0.5).x.is_infinite());
        assert!(a.lerp(&b, f32::NAN).x.is_nan());
    }

    #[test]
    fn reflect_bounces_off_each_axis() {
        let incident = Vec3::new(1.0, -1.0, 0.0).normalize();
        assert_close(incident.reflect(&Vec3::UP), Vec3::new(1.0, 1.0, 0.0).normalize());
        assert_close(
            Vec3::new(0.0, 0.0, -1.0).reflect(&Vec3::FORWARD),
            Vec3::new(0.0, 0.0, 1.0),
        );
        // Reflecting a vector lying in the plane is a no-op.
        assert_close(Vec3::RIGHT.reflect(&Vec3::UP), Vec3::RIGHT);
    }

    #[test]
    fn reflect_twice_returns_the_original() {
        let v = Vec3::new(0.3, -0.7, 0.2).normalize();
        let normal = Vec3::new(1.0, 2.0, -0.5).normalize();
        assert_close(v.reflect(&normal).reflect(&normal), v);
    }

    #[test]
    fn refract_straight_through_is_unchanged() {
        let incident = Vec3::new(0.0, -1.0, 0.0);
        let transmitted = incident.refract(&Vec3::UP, 0.5);
        assert_close(transmitted, incident);
    }

    #[test]
    fn refract_with_equal_ior_preserves_direction() {
        let incident = Vec3::new(1.0, -1.0, 0.0).normalize();
        assert_close(incident.refract(&Vec3::UP, 1.0), incident);
    }

    #[test]
    fn refract_reports_total_internal_reflection_as_zero() {
        let incident = Vec3::new(1.0, -1.0, 0.0).normalize();
        assert_eq!(incident.refract(&Vec3::UP, 2.0), Vec3::ZERO);
    }

    #[test]
    fn project_on_plane_drops_the_normal_component() {
        let v = Vec3::new(1.0, 2.0, 3.0);
        assert_close(v.project_on_plane(&Vec3::UP), Vec3::new(1.0, 0.0, 3.0));
        // Projecting a vector already in the plane changes nothing.
        assert_close(Vec3::RIGHT.project_on_plane(&Vec3::UP), Vec3::RIGHT);
        // The normal component is exactly what is removed.
        let projected = v.project_on_plane(&Vec3::UP);
        assert_close(projected + Vec3::UP * v.dot(&Vec3::UP), v);
    }

    #[test]
    fn clamp_length_only_shrinks() {
        let long = Vec3::new(3.0, 4.0, 0.0);
        let clamped = long.clamp_length(2.0);
        assert!((clamped.length() - 2.0).abs() < 1e-6);
        assert_close(clamped.normalize(), long.normalize());

        let short = Vec3::new(1.0, 0.0, 0.0);
        assert_eq!(short.clamp_length(2.0), short);
        assert_eq!(Vec3::ZERO.clamp_length(2.0), Vec3::ZERO);
        assert_eq!(long.clamp_length(-1.0), Vec3::ZERO);
    }

    #[test]
    fn vec2_dot_and_length() {
        let v = Vec2::new(3.0, 4.0);
        assert_eq!(v.length(), 5.0);
        assert_eq!(v.dot(&Vec2::new(1.0, 2.0)), 11.0);
        assert_eq!(v.normalize().length(), 1.0);
    }

    #[test]
    fn vec4_xyz_truncates() {
        assert_eq!(Vec4::new(1.0, 2.0, 3.0, 4.0).xyz(), Vec3::new(1.0, 2.0, 3.0));
    }

    #[test]
    fn refract_guards_degenerate_input() {
        let up = Vec3::UP;
        let incident = Vec3::new(0.0, -1.0, 0.0);

        assert_eq!(Vec3::ZERO.refract(&up, 0.5), Vec3::ZERO);
        assert_eq!(incident.refract(&up, 0.0), Vec3::ZERO);
        assert_eq!(incident.refract(&up, -1.0), Vec3::ZERO);
        assert_eq!(incident.refract(&up, f32::NAN), Vec3::ZERO);
        assert_eq!(incident.refract(&up, f32::INFINITY), Vec3::ZERO);
        assert_eq!(incident.refract(&Vec3::ZERO, 0.5), Vec3::ZERO);
        assert_eq!(
            Vec3::new(f32::NAN, 0.0, 0.0).refract(&up, 0.5),
            Vec3::ZERO
        );
        assert_eq!(
            incident.refract(&Vec3::new(f32::NAN, 1.0, 0.0), 0.5),
            Vec3::ZERO
        );

        // Valid input still refracts.
        assert_close(Vec3::RIGHT.refract(&up, 1.0), Vec3::RIGHT);
    }

    #[test]
    fn refract_straight_through_survives_huge_eta() {
        // Regression (F7): the textbook form cancelled catastrophically here.
        let incident = Vec3::new(0.0, -1.0, 0.0);
        for eta in [1e9f32, 1e12, 1e18, 1e20, 3e38] {
            assert_close(incident.refract(&Vec3::UP, eta), incident);
        }
    }

    #[cfg(debug_assertions)]
    #[test]
    #[should_panic(expected = "unit normal")]
    fn refract_debug_asserts_unit_normal() {
        let _ = Vec3::new(0.0, -1.0, 0.0).refract(&(Vec3::UP * 2.0), 0.5);
    }

    #[cfg(debug_assertions)]
    #[test]
    #[should_panic(expected = "unit incident")]
    fn refract_debug_asserts_unit_incident() {
        let _ = Vec3::new(0.0, -2.0, 0.0).refract(&Vec3::UP, 0.5);
    }

    #[cfg(debug_assertions)]
    #[test]
    #[should_panic(expected = "unit normal")]
    fn reflect_debug_asserts_unit_normal() {
        // Regression (qa-math-platform F16): a non-unit normal is silently
        // wrong in release, so debug builds must catch the caller's bug.
        let _ = Vec3::new(0.0, -1.0, 0.0).reflect(&(Vec3::UP * 2.0));
    }

    #[cfg(debug_assertions)]
    #[test]
    #[should_panic(expected = "unit normal")]
    fn project_on_plane_debug_asserts_unit_normal() {
        // Regression (qa-math-platform F16).
        let _ = Vec3::new(1.0, 2.0, 3.0).project_on_plane(&(Vec3::UP * 2.0));
    }

    #[test]
    fn normalize_and_length_are_scale_safe() {
        assert_close(Vec3::new(1e30, 0.0, 0.0).normalize(), Vec3::RIGHT);
        assert_close(Vec3::new(1e-30, 0.0, 0.0).normalize(), Vec3::RIGHT);
        assert!((Vec3::new(1e30, 0.0, 0.0).length() / 1e30 - 1.0).abs() < 1e-5);
        assert_eq!(Vec3::new(3.0, 4.0, 0.0).length(), 5.0);

        assert_eq!(Vec2::new(1e30, 0.0).normalize(), Vec2::new(1.0, 0.0));
        assert_eq!(Vec2::new(1e-30, 0.0).normalize(), Vec2::new(1.0, 0.0));
        assert_eq!(Vec2::new(3.0, 4.0).length(), 5.0);
    }

    #[test]
    fn clamp_length_handles_tiny_max_without_underflow() {
        // Regression: `(max / largest)` underflowed to zero for a huge vector
        // with a tiny (but representable) target length, returning ZERO
        // instead of the requested length.
        assert_eq!(
            Vec3::new(1e38, 0.0, 0.0).clamp_length(1e-38),
            Vec3::new(1e-38, 0.0, 0.0)
        );
        let diagonal = Vec3::new(1e30, 1e30, 0.0).clamp_length(1e-30);
        assert!((diagonal.length() / 1e-30 - 1.0).abs() < 1e-5);
    }

    #[test]
    fn clamp_length_is_scale_safe() {
        assert_close(
            Vec3::new(1e30, 0.0, 0.0).clamp_length(2.0),
            Vec3::new(2.0, 0.0, 0.0),
        );
        assert_close(
            Vec3::new(1e20, 1e20, 0.0).clamp_length(2.0),
            Vec3::new(1.0, 1.0, 0.0).normalize() * 2.0,
        );
        assert_eq!(Vec3::new(1e-30, 0.0, 0.0).clamp_length(0.0), Vec3::ZERO);
        assert_eq!(
            Vec3::new(1e-30, 0.0, 0.0).clamp_length(1.0),
            Vec3::new(1e-30, 0.0, 0.0)
        );
        assert_eq!(
            Vec3::new(f32::INFINITY, 0.0, 0.0).clamp_length(2.0),
            Vec3::ZERO
        );
        assert_eq!(Vec3::new(f32::NAN, 0.0, 0.0).clamp_length(2.0), Vec3::ZERO);
        assert_eq!(Vec3::new(1.0, 0.0, 0.0).clamp_length(f32::NAN), Vec3::ZERO);
    }
}

