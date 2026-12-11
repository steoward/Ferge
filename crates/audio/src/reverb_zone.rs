//! Reverb zones: spatial volumes that set how much of the mix is sent to the
//! Schroeder reverb, cross-faded near their boundaries.
//!
//! The audio crate only does the blend; callers (gameplay, level data) decide
//! where the zones are and how much reverb each one represents.

use ow_math::Vec3;

/// Upper bound for the cross-fade width so `2 * fade` stays finite.
const MAX_FADE_DISTANCE: f32 = 1.0e6;

/// Shape of a reverb zone.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ZoneShape {
    /// Axis-aligned box, inclusive of its faces.
    Aabb { min: Vec3, max: Vec3 },
    /// Sphere around `center`.
    Sphere { center: Vec3, radius: f32 },
}

/// A region of the world that feeds the reverb bus.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ReverbZone {
    pub shape: ZoneShape,
    /// Reverb send in `0..=1` reached in the interior.
    pub send: f32,
    /// Width of the cross-fade band on each side of the boundary.
    pub fade_distance: f32,
}

impl ReverbZone {
    /// An axis-aligned zone; the corners may be given in any order.
    pub fn aabb(min: Vec3, max: Vec3, send: f32) -> Self {
        Self {
            shape: ZoneShape::Aabb {
                min: Vec3::new(min.x.min(max.x), min.y.min(max.y), min.z.min(max.z)),
                max: Vec3::new(min.x.max(max.x), min.y.max(max.y), min.z.max(max.z)),
            },
            send: sanitize_send(send),
            fade_distance: 1.0,
        }
    }

    /// A spherical zone; a negative radius is treated as zero.
    pub fn sphere(center: Vec3, radius: f32, send: f32) -> Self {
        Self {
            shape: ZoneShape::Sphere {
                center,
                radius: if radius.is_finite() {
                    radius.max(0.0)
                } else {
                    0.0
                },
            },
            send: sanitize_send(send),
            fade_distance: 1.0,
        }
    }

    /// Sets the cross-fade width in world units (clamped to `0..=1e6`).
    ///
    /// The upper bound keeps `2 * fade` finite, so a huge fade cannot
    /// collapse the cross-fade weight to zero.
    pub fn with_fade(mut self, fade_distance: f32) -> Self {
        self.fade_distance = if fade_distance.is_finite() {
            fade_distance.clamp(0.0, MAX_FADE_DISTANCE)
        } else {
            0.0
        };
        self
    }

    /// Sets the interior reverb send, clamped to `0..=1`.
    pub fn with_send(mut self, send: f32) -> Self {
        self.send = sanitize_send(send);
        self
    }

    /// Positive inside the shape, negative outside, in world units.
    ///
    /// A non-finite position is treated as infinitely far outside
    /// (`f32::NEG_INFINITY`), so it never falls inside a zone.
    pub fn signed_distance(&self, position: Vec3) -> f32 {
        if !position.x.is_finite() || !position.y.is_finite() || !position.z.is_finite() {
            return f32::NEG_INFINITY;
        }
        match self.shape {
            ZoneShape::Aabb { min, max } => {
                // Per-axis entry/exit distances straight from the bounds. A
                // midpoint/half-extent formulation overflows to infinity for
                // huge coordinates and then loses the containment test.
                let q = Vec3::new(
                    (min.x - position.x).max(position.x - max.x),
                    (min.y - position.y).max(position.y - max.y),
                    (min.z - position.z).max(position.z - max.z),
                );
                let outside = Vec3::new(q.x.max(0.0), q.y.max(0.0), q.z.max(0.0)).length();
                if outside > 0.0 {
                    -outside
                } else {
                    // Inside: `q` is non-positive per axis, so the largest
                    // component is the (negated) distance to the nearest face.
                    -(q.x.max(q.y).max(q.z))
                }
            }
            ZoneShape::Sphere { center, radius } => radius - (position - center).length(),
        }
    }

    /// Cross-fade weight in `0..=1`: `1` in the interior, `0.5` exactly on the
    /// boundary, and `0` beyond the fade band.
    pub fn weight_at(&self, position: Vec3) -> f32 {
        let distance = self.signed_distance(position);
        let fade = if self.fade_distance.is_finite() {
            self.fade_distance.clamp(0.0, MAX_FADE_DISTANCE)
        } else {
            0.0
        };
        if fade <= 0.0 {
            return if distance >= 0.0 { 1.0 } else { 0.0 };
        }
        // `0.5 + distance / (2 * fade)` cannot overflow even at the maximum
        // fade, unlike `(distance + fade) / (2 * fade)`.
        let t = (0.5 + distance / (2.0 * fade)).clamp(0.0, 1.0);
        if !t.is_finite() {
            return 0.0;
        }
        t * t * (3.0 - 2.0 * t)
    }
}

/// Clamps a send to `0..=1`; non-finite values become zero.
fn sanitize_send(send: f32) -> f32 {
    if send.is_finite() {
        send.clamp(0.0, 1.0)
    } else {
        0.0
    }
}

/// Blends the sends of every zone reaching `position` by their weights.
///
/// Returns `0` when no zone reaches the position. An empty zone list is the
/// caller's concern: [`crate::AudioSystem::reverb_send_at`] treats it as a full
/// send so the master reverb control still works on its own.
pub fn blend_reverb_send<'a>(
    zones: impl IntoIterator<Item = &'a ReverbZone>,
    position: Vec3,
) -> f32 {
    let mut total_weight = 0.0;
    let mut weighted_send = 0.0;
    for zone in zones {
        let weight = zone.weight_at(position);
        if weight > 0.0 {
            total_weight += weight;
            weighted_send += weight * sanitize_send(zone.send);
        }
    }
    if total_weight > 0.0 {
        (weighted_send / total_weight).clamp(0.0, 1.0)
    } else {
        0.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: f32, b: f32) -> bool {
        (a - b).abs() < 1.0e-5
    }

    #[test]
    fn aabb_weights_fade_across_the_boundary() {
        let zone = ReverbZone::aabb(Vec3::new(-5.0, -5.0, -5.0), Vec3::new(5.0, 5.0, 5.0), 0.6)
            .with_fade(1.0);
        assert!(close(zone.weight_at(Vec3::ZERO), 1.0));
        assert!(close(zone.weight_at(Vec3::new(5.0, 0.0, 0.0)), 0.5));
        assert!(zone.weight_at(Vec3::new(6.0, 0.0, 0.0)) < 0.2);
        assert_eq!(zone.weight_at(Vec3::new(8.0, 0.0, 0.0)), 0.0);
        assert!(zone.signed_distance(Vec3::new(8.0, 0.0, 0.0)) < 0.0);
        assert!(zone.signed_distance(Vec3::ZERO) > 0.0);
    }

    #[test]
    fn sphere_weights_fade_from_the_radius() {
        let zone = ReverbZone::sphere(Vec3::ZERO, 10.0, 0.5).with_fade(2.0);
        assert!(close(zone.weight_at(Vec3::ZERO), 1.0));
        assert!(close(zone.weight_at(Vec3::new(10.0, 0.0, 0.0)), 0.5));
        assert!(close(zone.weight_at(Vec3::new(12.0, 0.0, 0.0)), 0.0));
        assert!(zone.weight_at(Vec3::new(11.0, 0.0, 0.0)) > 0.0);
    }

    #[test]
    fn zero_fade_is_a_hard_boundary() {
        let zone = ReverbZone::sphere(Vec3::ZERO, 2.0, 1.0).with_fade(0.0);
        assert_eq!(zone.weight_at(Vec3::new(1.9, 0.0, 0.0)), 1.0);
        assert_eq!(zone.weight_at(Vec3::new(2.0, 0.0, 0.0)), 1.0);
        assert_eq!(zone.weight_at(Vec3::new(2.1, 0.0, 0.0)), 0.0);
    }

    #[test]
    fn adjacent_zones_cross_fade_between_their_sends() {
        let a = ReverbZone::aabb(Vec3::new(-10.0, -1.0, -10.0), Vec3::ZERO, 0.2).with_fade(1.0);
        let b = ReverbZone::aabb(Vec3::ZERO, Vec3::new(10.0, 1.0, 10.0), 0.8).with_fade(1.0);
        let zones = [a, b];

        assert!(close(
            blend_reverb_send(&zones, Vec3::new(-5.0, 0.0, 0.0)),
            0.2
        ));
        assert!(close(
            blend_reverb_send(&zones, Vec3::new(5.0, 0.0, 0.0)),
            0.8
        ));
        assert!(close(blend_reverb_send(&zones, Vec3::ZERO), 0.5));

        let left = blend_reverb_send(&zones, Vec3::new(-0.5, 0.0, 0.0));
        let right = blend_reverb_send(&zones, Vec3::new(0.5, 0.0, 0.0));
        assert!(left < 0.5 && right > 0.5, "left {left}, right {right}");

        // The weighted average never dips while walking across the shared face.
        let mut previous = 0.0;
        for step in 0..=20 {
            let x = -5.0 + step as f32 * 0.5;
            let send = blend_reverb_send(&zones, Vec3::new(x, 0.0, 0.0));
            assert!(
                send >= previous - 1.0e-6,
                "send dipped at x={x}: {send} < {previous}"
            );
            previous = send;
        }
    }

    #[test]
    fn no_zone_reaching_the_point_blends_to_zero() {
        let zone = ReverbZone::sphere(Vec3::new(50.0, 0.0, 0.0), 1.0, 1.0).with_fade(0.5);
        assert_eq!(blend_reverb_send([&zone], Vec3::ZERO), 0.0);
        let empty: [&ReverbZone; 0] = [];
        assert_eq!(blend_reverb_send(empty, Vec3::ZERO), 0.0);
    }

    #[test]
    fn huge_fades_do_not_collapse_the_weight() {
        let zone = ReverbZone::sphere(Vec3::ZERO, 5.0, 1.0).with_fade(f32::MAX);
        assert_eq!(zone.fade_distance, MAX_FADE_DISTANCE);
        assert!(zone.weight_at(Vec3::ZERO) > 0.4, "centre: {}", zone.weight_at(Vec3::ZERO));
        assert!(zone.weight_at(Vec3::new(4.0, 0.0, 0.0)) > 0.4);

        // A raw field write cannot bypass the clamp either.
        let mut raw = ReverbZone::sphere(Vec3::ZERO, 5.0, 1.0);
        raw.fade_distance = f32::MAX;
        assert!(raw.weight_at(Vec3::ZERO) > 0.4);
    }

    #[test]
    fn aabb_containment_survives_huge_coordinates() {
        // A midpoint/half-extent computation overflows to infinity here and
        // reports every finite point as outside.
        let min = Vec3::splat(1.0e38);
        let max = Vec3::splat(1.2e38);
        let zone = ReverbZone::aabb(min, max, 1.0).with_fade(1.0);
        assert_eq!(zone.weight_at(Vec3::splat(1.1e38)), 1.0);
        assert_eq!(zone.weight_at(min), 0.5, "face is the 0.5 boundary");
        assert_eq!(zone.weight_at(Vec3::splat(1.3e38)), 0.0);

        // A degenerate box at a huge coordinate is still contained.
        let point = ReverbZone::aabb(min, min, 1.0).with_fade(0.0);
        assert_eq!(point.weight_at(min), 1.0);
    }

    #[test]
    fn aabb_huge_span_does_not_contain_everything() {
        // `max - min` overflows to infinity for this span; the old half-extent
        // then made every finite point look infinitely deep inside.
        let zone = ReverbZone::aabb(Vec3::splat(-3.0e38), Vec3::splat(3.0e38), 1.0).with_fade(1.0);
        assert_eq!(zone.weight_at(Vec3::ZERO), 1.0);
        assert_eq!(zone.weight_at(Vec3::splat(f32::MAX)), 0.0);
        assert!(zone.signed_distance(Vec3::splat(f32::MAX)) < 0.0);
    }

    #[test]
    fn infinite_aabb_bounds_contain_every_finite_point() {
        let zone = ReverbZone::aabb(
            Vec3::splat(f32::NEG_INFINITY),
            Vec3::splat(f32::INFINITY),
            0.7,
        )
        .with_fade(0.0);
        assert_eq!(zone.weight_at(Vec3::ZERO), 1.0);
        assert_eq!(zone.weight_at(Vec3::splat(f32::MAX)), 1.0);
        assert!(close(
            blend_reverb_send([&zone], Vec3::splat(-3.0e38)),
            0.7
        ));
    }

    #[test]
    fn non_finite_positions_never_reach_a_zone() {
        let aabb = ReverbZone::aabb(Vec3::splat(-5.0), Vec3::splat(5.0), 1.0).with_fade(1.0);
        let sphere = ReverbZone::sphere(Vec3::ZERO, 10.0, 1.0).with_fade(1.0);
        for bad in [
            Vec3::splat(f32::NAN),
            Vec3::new(f32::INFINITY, 0.0, 0.0),
            Vec3::new(f32::NEG_INFINITY, f32::NAN, 1.0),
        ] {
            assert_eq!(aabb.weight_at(bad), 0.0);
            assert_eq!(sphere.weight_at(bad), 0.0);
            assert_eq!(blend_reverb_send([&aabb, &sphere], bad), 0.0);
            assert_eq!(aabb.signed_distance(bad), f32::NEG_INFINITY);
            assert_eq!(sphere.signed_distance(bad), f32::NEG_INFINITY);
        }
        // The same zones still respond to a finite position.
        assert_eq!(blend_reverb_send([&aabb, &sphere], Vec3::ZERO), 1.0);
    }

    #[test]
    fn sends_and_fades_are_sanitised() {
        let zone = ReverbZone::sphere(Vec3::ZERO, -3.0, f32::NAN).with_fade(f32::NAN);
        assert_eq!(zone.send, 0.0);
        assert_eq!(zone.fade_distance, 0.0);
        assert_eq!(zone.signed_distance(Vec3::ZERO), 0.0);
        assert_eq!(zone.weight_at(Vec3::ZERO), 1.0);

        let zone = ReverbZone::aabb(Vec3::ZERO, Vec3::ZERO, 4.0)
            .with_send(4.0)
            .with_fade(0.0);
        assert_eq!(zone.send, 1.0);
        assert_eq!(zone.weight_at(Vec3::ZERO), 1.0);
    }
}
