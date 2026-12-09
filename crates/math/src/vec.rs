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
        (self.x * self.x + self.y * self.y).sqrt()
    }

    pub fn normalize(&self) -> Self {
        let len = self.length();
        if len > 0.0 {
            *self / len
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
        (self.x * self.x + self.y * self.y + self.z * self.z).sqrt()
    }

    pub fn length_squared(&self) -> f32 {
        self.x * self.x + self.y * self.y + self.z * self.z
    }

    pub fn normalize(&self) -> Self {
        let len = self.length();
        if len > 0.0 {
            *self / len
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
        *self + (*other - *self) * t
    }

    /// Mirrors this vector about the plane whose normal is `normal`.
    ///
    /// Matches the GLSL `reflect` convention: `self` points *towards* the
    /// surface and `normal` is the normalized surface normal.
    pub fn reflect(&self, normal: &Self) -> Self {
        *self - *normal * (2.0 * self.dot(normal))
    }

    /// Refracts this vector through a surface with the given normal.
    ///
    /// `eta` is the ratio of the incident to the transmitted index of
    /// refraction. Returns [`Vec3::ZERO`] on total internal reflection, like
    /// GLSL's `refract`.
    pub fn refract(&self, normal: &Self, eta: f32) -> Self {
        let cos_i = self.dot(normal);
        let k = 1.0 - eta * eta * (1.0 - cos_i * cos_i);
        if k < 0.0 {
            Self::ZERO
        } else {
            *self * eta - *normal * (eta * cos_i + k.sqrt())
        }
    }

    /// Projects this vector onto the plane through the origin with the given
    /// normal (the normal is assumed to be normalized).
    pub fn project_on_plane(&self, normal: &Self) -> Self {
        *self - *normal * self.dot(normal)
    }

    /// Clamps this vector's length to at most `max`, preserving direction.
    ///
    /// A negative `max` is treated as zero.
    pub fn clamp_length(&self, max: f32) -> Self {
        let max = max.max(0.0);
        let length_squared = self.length_squared();
        if length_squared > max * max && length_squared > 0.0 {
            *self * (max / length_squared.sqrt())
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
}

