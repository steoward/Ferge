use ow_math::{Vec3, Quat};

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ColliderShape {
    Sphere(f32),
    Box(Vec3),
    Capsule(f32, f32),
    Plane(Vec3, f32),
}

#[derive(Debug, Clone)]
pub struct Collider {
    pub shape: ColliderShape,
    pub offset: Vec3,
    pub rotation: Quat,
    pub is_trigger: bool,
    pub layer: u32,
    pub mask: u32,
}

impl Collider {
    pub fn new(shape: ColliderShape) -> Self {
        Self {
            shape,
            offset: Vec3::ZERO,
            rotation: Quat::IDENTITY,
            is_trigger: false,
            layer: 0,
            mask: u32::MAX,
        }
    }

    pub fn sphere(radius: f32) -> Self {
        Self::new(ColliderShape::Sphere(radius))
    }

    pub fn collider_box(half_extents: Vec3) -> Self {
        Self::new(ColliderShape::Box(half_extents))
    }

    pub fn capsule(radius: f32, half_height: f32) -> Self {
        Self::new(ColliderShape::Capsule(radius, half_height))
    }

    pub fn plane(normal: Vec3, distance: f32) -> Self {
        Self::new(ColliderShape::Plane(normal, distance))
    }

    pub fn with_offset(mut self, offset: Vec3) -> Self {
        self.offset = offset;
        self
    }

    pub fn with_rotation(mut self, rotation: Quat) -> Self {
        self.rotation = rotation;
        self
    }

    pub fn with_trigger(mut self, is_trigger: bool) -> Self {
        self.is_trigger = is_trigger;
        self
    }

    pub fn with_layer(mut self, layer: u32, mask: u32) -> Self {
        self.layer = layer;
        self.mask = mask;
        self
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AABB {
    pub min: Vec3,
    pub max: Vec3,
}

impl AABB {
    pub fn new(min: Vec3, max: Vec3) -> Self {
        Self { min, max }
    }

    pub fn from_center_size(center: Vec3, size: Vec3) -> Self {
        let half = size * 0.5;
        Self {
            min: center - half,
            max: center + half,
        }
    }

    pub fn contains_point(&self, point: Vec3) -> bool {
        point.x >= self.min.x && point.x <= self.max.x &&
        point.y >= self.min.y && point.y <= self.max.y &&
        point.z >= self.min.z && point.z <= self.max.z
    }

    pub fn intersects(&self, other: &Self) -> bool {
        self.min.x <= other.max.x && self.max.x >= other.min.x &&
        self.min.y <= other.max.y && self.max.y >= other.min.y &&
        self.min.z <= other.max.z && self.max.z >= other.min.z
    }

    pub fn expand(&mut self, point: Vec3) {
        self.min.x = self.min.x.min(point.x);
        self.min.y = self.min.y.min(point.y);
        self.min.z = self.min.z.min(point.z);
        self.max.x = self.max.x.max(point.x);
        self.max.y = self.max.y.max(point.y);
        self.max.z = self.max.z.max(point.z);
    }

    pub fn center(&self) -> Vec3 {
        (self.min + self.max) * 0.5
    }

    pub fn size(&self) -> Vec3 {
        self.max - self.min
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Sphere {
    pub center: Vec3,
    pub radius: f32,
}

impl Sphere {
    pub fn new(center: Vec3, radius: f32) -> Self {
        Self { center, radius }
    }

    pub fn contains_point(&self, point: Vec3) -> bool {
        (point - self.center).length() <= self.radius
    }

    pub fn intersects_sphere(&self, other: &Self) -> bool {
        (self.center - other.center).length() <= self.radius + other.radius
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Capsule {
    pub point_a: Vec3,
    pub point_b: Vec3,
    pub radius: f32,
}

impl Capsule {
    pub fn new(point_a: Vec3, point_b: Vec3, radius: f32) -> Self {
        Self { point_a, point_b, radius }
    }

    pub fn closest_point_on_segment(&self, point: Vec3) -> Vec3 {
        // A zero-length capsule segment is a sphere: its closest point is the
        // centre. Dividing by `|ab|^2` would otherwise produce NaN.
        // Subtract and evaluate in f64 from the endpoints: `point_b - point_a`
        // itself overflows f32 at ±2e38, and the squared length at spans above
        // ~1.8e19 (F8, qa-wave15-merges). Doing only the dot products in f64
        // was not enough.
        let ax = self.point_a.x as f64;
        let ay = self.point_a.y as f64;
        let az = self.point_a.z as f64;
        let abx = self.point_b.x as f64 - ax;
        let aby = self.point_b.y as f64 - ay;
        let abz = self.point_b.z as f64 - az;
        let denom = abx * abx + aby * aby + abz * abz;
        if denom == 0.0 || !denom.is_finite() {
            return self.point_a;
        }
        let px = point.x as f64 - ax;
        let py = point.y as f64 - ay;
        let pz = point.z as f64 - az;
        let t = ((px * abx + py * aby + pz * abz) / denom).clamp(0.0, 1.0);
        if !t.is_finite() {
            return self.point_a;
        }
        Vec3::new(
            (ax + abx * t) as f32,
            (ay + aby * t) as f32,
            (az + abz * t) as f32,
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Box {
    pub center: Vec3,
    pub half_extents: Vec3,
}

impl Box {
    pub fn new(center: Vec3, half_extents: Vec3) -> Self {
        Self { center, half_extents }
    }

    pub fn contains_point(&self, point: Vec3) -> bool {
        let local = point - self.center;
        local.x.abs() <= self.half_extents.x &&
        local.y.abs() <= self.half_extents.y &&
        local.z.abs() <= self.half_extents.z
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn aabb_helpers_agree() {
        let mut b = AABB::from_center_size(Vec3::new(1.0, 2.0, 3.0), Vec3::new(2.0, 4.0, 6.0));
        assert_eq!(b.min, Vec3::ZERO);
        assert_eq!(b.max, Vec3::new(2.0, 4.0, 6.0));
        assert!(b.contains_point(Vec3::new(1.0, 1.0, 1.0)));
        assert!(!b.contains_point(Vec3::new(-1.0, 0.0, 0.0)));
        assert_eq!(b.center(), Vec3::new(1.0, 2.0, 3.0));
        assert_eq!(b.size(), Vec3::new(2.0, 4.0, 6.0));

        let other = AABB::new(Vec3::new(1.5, 0.0, 0.0), Vec3::new(3.0, 3.0, 3.0));
        assert!(b.intersects(&other));
        b.expand(Vec3::new(5.0, 5.0, 5.0));
        assert_eq!(b.max, Vec3::new(5.0, 5.0, 6.0));
        assert!(!b.intersects(&AABB::new(
            Vec3::new(10.0, 10.0, 10.0),
            Vec3::new(11.0, 11.0, 11.0)
        )));
    }

    #[test]
    fn sphere_and_box_containment() {
        let s = Sphere::new(Vec3::ZERO, 2.0);
        assert!(s.contains_point(Vec3::new(1.0, 1.0, 0.0)));
        assert!(!s.contains_point(Vec3::new(2.0, 2.0, 0.0)));
        assert!(s.intersects_sphere(&Sphere::new(Vec3::new(3.0, 0.0, 0.0), 2.0)));
        assert!(!s.intersects_sphere(&Sphere::new(Vec3::new(5.0, 0.0, 0.0), 2.0)));

        let b = Box::new(Vec3::ONE, Vec3::ONE);
        assert!(b.contains_point(Vec3::new(1.5, 1.5, 1.5)));
        assert!(!b.contains_point(Vec3::new(3.0, 1.0, 1.0)));
    }

    #[test]
    fn capsule_closest_point_on_degenerate_segment_is_the_centre() {
        // Regression: |ab|^2 == 0 used to divide by zero and return NaN.
        let c = Capsule::new(Vec3::new(1.0, 2.0, 3.0), Vec3::new(1.0, 2.0, 3.0), 0.5);
        let q = c.closest_point_on_segment(Vec3::new(5.0, 5.0, 5.0));
        assert_eq!(q, Vec3::new(1.0, 2.0, 3.0));
    }

    #[test]
    fn capsule_closest_point_handles_huge_segments() {
        // |ab|^2 overflows f32 here; the parameter must still be 0.5.
        let c = Capsule::new(
            Vec3::new(-1.0e20, 0.0, 0.0),
            Vec3::new(1.0e20, 0.0, 0.0),
            1.0,
        );
        let q = c.closest_point_on_segment(Vec3::ZERO);
        assert!(q.x.abs() < 1.0e6, "expected midpoint near x=0, got {q:?}");
        assert_eq!(q.y, 0.0);
        assert_eq!(q.z, 0.0);
    }

    #[test]
    fn capsule_closest_point_handles_extreme_endpoints() {
        // F8 (qa-wave15-merges): `point_b - point_a` overflows f32 at ±2e38,
        // which used to make the closest point snap to `point_a`.
        let c = Capsule::new(
            Vec3::new(-2.0e38, 0.0, 0.0),
            Vec3::new(2.0e38, 0.0, 0.0),
            1.0,
        );
        let q = c.closest_point_on_segment(Vec3::ZERO);
        assert!(
            q.x.abs() < 1.0e30,
            "expected the midpoint near x=0, got {q:?}"
        );
        assert_eq!(q.y, 0.0);
        assert_eq!(q.z, 0.0);
    }

    #[test]
    fn capsule_closest_point_with_nan_stays_finite() {
        let c = Capsule::new(Vec3::ZERO, Vec3::UP, 1.0);
        let q = c.closest_point_on_segment(Vec3::new(f32::NAN, 0.0, 0.0));
        assert!(q.x.is_finite() && q.y.is_finite() && q.z.is_finite());
    }
}
