use ow_math::Vec3;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Ray {
    pub origin: Vec3,
    /// Unit direction. [`Ray::new`] normalizes it, but the field is public:
    /// consumers that accept literal `Ray` values should normalize themselves
    /// (as `Heightfield::raycast` does) or treat `max_distance` as a `t` limit.
    pub direction: Vec3,
    /// Length limit along `direction`, in world units for a unit direction.
    pub max_distance: f32,
}

impl Ray {
    pub fn new(origin: Vec3, direction: Vec3) -> Self {
        Self {
            origin,
            direction: direction.normalize(),
            max_distance: f32::INFINITY,
        }
    }

    /// Sets the ray's length limit.
    ///
    /// `max_distance` is a length, so negative values are clamped to zero and
    /// a NaN is clamped to zero too: downstream slab tests use
    /// `f32::min`, which *ignores* a NaN operand and would silently turn a
    /// NaN limit into an unlimited ray.
    pub fn with_max_distance(mut self, max_distance: f32) -> Self {
        self.max_distance = max_distance.max(0.0);
        self
    }

    pub fn get_point(&self, t: f32) -> Vec3 {
        self.origin + self.direction * t
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RaycastHit {
    pub point: Vec3,
    pub normal: Vec3,
    pub distance: f32,
    pub body_id: u32,
    pub triangle_index: u32,
}

impl RaycastHit {
    pub fn new(point: Vec3, normal: Vec3, distance: f32, body_id: u32) -> Self {
        Self {
            point,
            normal,
            distance,
            body_id,
            triangle_index: 0,
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct RaycastResult {
    pub hits: Vec<RaycastHit>,
}

impl RaycastResult {
    pub fn new() -> Self {
        Self { hits: Vec::new() }
    }

    pub fn add_hit(&mut self, hit: RaycastHit) {
        self.hits.push(hit);
    }

    pub fn is_empty(&self) -> bool {
        self.hits.is_empty()
    }

    pub fn len(&self) -> usize {
        self.hits.len()
    }

    pub fn closest(&self) -> Option<&RaycastHit> {
        // `total_cmp` gives every f32 (including NaN) a deterministic order
        // instead of panicking on `partial_cmp` returning `None`.
        self.hits.iter().min_by(|a, b| a.distance.total_cmp(&b.distance))
    }

    pub fn sort_by_distance(&mut self) {
        self.hits.sort_by(|a, b| a.distance.total_cmp(&b.distance));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hit(distance: f32) -> RaycastHit {
        RaycastHit::new(Vec3::ZERO, Vec3::UP, distance, 0)
    }

    #[test]
    fn direction_is_normalized_for_any_magnitude() {
        let ray = Ray::new(Vec3::new(1.0, 2.0, 3.0), Vec3::new(0.0, 0.0, 10.0));
        assert!((ray.direction.length() - 1.0).abs() < 1.0e-6);
        assert!((ray.direction - Vec3::FORWARD).length() < 1.0e-6);

        // Normalization is scale-safe: a huge direction does not overflow.
        assert_eq!(
            Ray::new(Vec3::ZERO, Vec3::new(1.0e30, 0.0, 0.0)).direction,
            Vec3::RIGHT
        );
        assert_eq!(
            Ray::new(Vec3::ZERO, Vec3::new(0.0, 1.0e-30, 0.0)).direction,
            Vec3::UP
        );
    }

    #[test]
    fn degenerate_direction_stays_at_the_origin() {
        let origin = Vec3::new(1.0, 2.0, 3.0);
        let ray = Ray::new(origin, Vec3::ZERO);
        assert_eq!(ray.direction, Vec3::ZERO);
        assert_eq!(ray.get_point(0.0), origin);
        assert_eq!(ray.get_point(5.0), origin);
    }

    #[test]
    fn max_distance_is_a_non_negative_length() {
        assert_eq!(Ray::new(Vec3::ZERO, Vec3::UP).max_distance, f32::INFINITY);
        assert_eq!(
            Ray::new(Vec3::ZERO, Vec3::UP)
                .with_max_distance(5.0)
                .max_distance,
            5.0
        );
        // NaN and negative ranges are meaningless; clamping keeps them from
        // disabling the range check downstream (`f32::min` ignores NaN).
        assert_eq!(
            Ray::new(Vec3::ZERO, Vec3::UP)
                .with_max_distance(-2.0)
                .max_distance,
            0.0
        );
        assert_eq!(
            Ray::new(Vec3::ZERO, Vec3::UP)
                .with_max_distance(f32::NAN)
                .max_distance,
            0.0
        );
    }

    #[test]
    fn non_finite_extents_stay_explicit() {
        // A non-finite direction is left as-is (never turned into a fake unit
        // vector); consumers such as `Heightfield::raycast` reject it up front.
        let ray = Ray::new(Vec3::ZERO, Vec3::new(f32::INFINITY, 0.0, 0.0));
        assert!(!ray.direction.x.is_finite());
        assert!(!ray.get_point(1.0).x.is_finite());

        // Infinite range is the default and stays so; -inf is an empty range.
        assert_eq!(
            Ray::new(Vec3::ZERO, Vec3::UP)
                .with_max_distance(f32::INFINITY)
                .max_distance,
            f32::INFINITY
        );
        assert_eq!(
            Ray::new(Vec3::ZERO, Vec3::UP)
                .with_max_distance(f32::NEG_INFINITY)
                .max_distance,
            0.0
        );

        // A subnormal direction still normalizes to a unit vector.
        let tiny = Ray::new(
            Vec3::ZERO,
            Vec3::new(f32::MIN_POSITIVE / 2.0, 0.0, 0.0),
        );
        assert_eq!(tiny.direction, Vec3::RIGHT);
    }

    #[test]
    fn closest_and_sort_tolerate_nan_distances() {
        let mut result = RaycastResult::new();
        result.add_hit(hit(2.0));
        result.add_hit(hit(f32::NAN));
        result.add_hit(hit(1.0));

        assert_eq!(result.closest().unwrap().distance, 1.0);
        result.sort_by_distance();
        assert_eq!(result.hits[0].distance, 1.0);
        assert_eq!(result.hits[1].distance, 2.0);
        // NaN sorts deterministically last instead of panicking.
        assert!(result.hits[2].distance.is_nan());
    }

    #[test]
    fn all_nan_result_does_not_panic() {
        let mut result = RaycastResult::new();
        result.add_hit(hit(f32::NAN));
        result.add_hit(hit(f32::NAN));
        assert!(result.closest().unwrap().distance.is_nan());
        result.sort_by_distance();
        assert_eq!(result.len(), 2);
    }

    #[test]
    fn empty_result_has_no_closest_hit() {
        let result = RaycastResult::new();
        assert!(result.is_empty());
        assert_eq!(result.len(), 0);
        assert!(result.closest().is_none());
    }
}
