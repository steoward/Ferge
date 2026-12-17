use ow_math::{Vec3, Quat};
use crate::collider::ColliderShape;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BodyType {
    Static,
    Kinematic,
    Dynamic,
}

#[derive(Debug, Clone)]
pub struct RigidBody {
    pub id: u32,
    pub body_type: BodyType,
    pub position: Vec3,
    pub rotation: Quat,
    pub velocity: Vec3,
    pub angular_velocity: Vec3,
    pub mass: f32,
    pub inv_mass: f32,
    pub restitution: f32,
    pub friction: f32,
    pub linear_damping: f32,
    pub angular_damping: f32,
    pub gravity_scale: f32,
    pub is_sleeping: bool,
    pub sleep_threshold: f32,
    pub collider_shape: Option<ColliderShape>,
    pub user_data: u64,
}

impl RigidBody {
    pub fn new(id: u32, body_type: BodyType) -> Self {
        let mass = if body_type == BodyType::Dynamic { 1.0 } else { 0.0 };
        Self {
            id,
            body_type,
            position: Vec3::ZERO,
            rotation: Quat::IDENTITY,
            velocity: Vec3::ZERO,
            angular_velocity: Vec3::ZERO,
            mass,
            inv_mass: if mass > 0.0 { 1.0 / mass } else { 0.0 },
            restitution: 0.0,
            friction: 0.5,
            linear_damping: 0.01,
            angular_damping: 0.01,
            gravity_scale: 1.0,
            is_sleeping: false,
            sleep_threshold: 0.1,
            collider_shape: None,
            user_data: 0,
        }
    }

    pub fn set_mass(&mut self, mass: f32) {
        self.mass = mass.max(0.0);
        self.inv_mass = if self.mass > 0.0 { 1.0 / self.mass } else { 0.0 };
    }

    pub fn apply_force(&mut self, force: Vec3) {
        if self.body_type != BodyType::Dynamic || self.is_sleeping || !self.inv_mass.is_finite() {
            return;
        }
        self.velocity += force * self.inv_mass;
    }

    pub fn apply_impulse(&mut self, impulse: Vec3) {
        if self.body_type != BodyType::Dynamic || self.is_sleeping || !self.inv_mass.is_finite() {
            return;
        }
        self.velocity += impulse * self.inv_mass;
    }

    pub fn apply_torque(&mut self, torque: Vec3) {
        if self.body_type != BodyType::Dynamic || self.is_sleeping || !self.inv_mass.is_finite() {
            return;
        }
        self.angular_velocity += torque * self.inv_mass;
    }

    pub fn integrate(&mut self, dt: f32, gravity: Vec3) {
        if self.body_type != BodyType::Dynamic || self.is_sleeping {
            return;
        }

        let gravity_force = gravity * self.gravity_scale;
        self.velocity += gravity_force * dt;
        // Frame-rate independent damping: at dt = 1/60 this is exactly the
        // configured factor, and substepping no longer compounds it.
        let linear = (1.0 - self.linear_damping.clamp(0.0, 1.0)).powf((dt * 60.0).max(0.0));
        let angular = (1.0 - self.angular_damping.clamp(0.0, 1.0)).powf((dt * 60.0).max(0.0));
        self.velocity *= linear;
        self.angular_velocity *= angular;

        self.position += self.velocity * dt;

        if self.angular_velocity.length() > 0.0 {
            let angle = self.angular_velocity.length() * dt;
            let axis = self.angular_velocity.normalize();
            let delta_rotation = Quat::from_axis_angle(axis, angle);
            self.rotation = (delta_rotation * self.rotation).normalize();
        }

        if self.velocity.length() < self.sleep_threshold {
            self.is_sleeping = true;
        }
    }

    pub fn wake_up(&mut self) {
        self.is_sleeping = false;
    }

    /// World-space bounds of this body's collider, or `None` without one.
    ///
    /// Sphere, box and capsule return their exact world AABB, with negative
    /// extents treated as their magnitude so `min <= max` always holds.
    /// Non-finite positions or extents propagate into the bounds (a NaN axis
    /// stays NaN) rather than collapsing into a phantom finite box; the
    /// broadphase rejects such boxes.
    ///
    /// `ColliderShape::Plane` is an infinite halfspace and therefore has no
    /// AABB at all. For those this returns a bounded *representative* slab
    /// around the plane point `normal * distance` (±1000 in X/Z, ±1 in Y): it
    /// is only a finite hint for callers that insist on a box, and it is **not**
    /// the plane's extent, not a culling volume, and not a contact region.
    /// `PhysicsWorld` never uses it for planes — its broadphase pairs each
    /// infinite plane with every candidate body directly — and the substep
    /// pre-scan skips plane extents, so nothing in the solver depends on this
    /// approximation (QA-01 residual).
    pub fn get_aabb(&self) -> Option<(Vec3, Vec3)> {
        self.collider_shape.as_ref().map(|shape| {
            match shape {
                ColliderShape::Sphere(radius) => {
                    let r = radius.abs();
                    (
                        self.position - Vec3::new(r, r, r),
                        self.position + Vec3::new(r, r, r),
                    )
                }
                ColliderShape::Box(half_extents) => {
                    let h = Vec3::new(
                        half_extents.x.abs(),
                        half_extents.y.abs(),
                        half_extents.z.abs(),
                    );
                    (self.position - h, self.position + h)
                }
                ColliderShape::Capsule(radius, half_height) => {
                    let r = radius.abs();
                    let h = half_height.abs() + r;
                    (
                        self.position - Vec3::new(r, h, r),
                        self.position + Vec3::new(r, h, r),
                    )
                }
                ColliderShape::Plane(normal, distance) => {
                    let n = normal.normalize();
                    let extent = Vec3::new(1000.0, 1.0, 1000.0);
                    let center = n * *distance;
                    let point_a = center - extent;
                    let point_b = center + extent;
                    (
                        Vec3::new(point_a.x.min(point_b.x), point_a.y.min(point_b.y), point_a.z.min(point_b.z)),
                        Vec3::new(point_a.x.max(point_b.x), point_a.y.max(point_b.y), point_a.z.max(point_b.z)),
                    )
                }
            }
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BodyShape {
    pub position: Vec3,
    pub rotation: Quat,
    pub scale: Vec3,
}

#[cfg(test)]
mod tests {
    use super::*;

    /// QA-01 residual: the plane bounds are a documented finite hint only, so
    /// they must at least stay finite, ordered, and contain the plane point
    /// (including for degenerate normals and extreme distances) — a caller
    /// must never receive an inverted or non-finite box from a public field.
    #[test]
    fn plane_bounds_are_a_finite_hint_containing_the_plane_point() {
        for (normal, distance) in [
            (Vec3::UP, 0.0),
            (Vec3::new(1.0, 0.0, 0.0), 12.5),
            (Vec3::new(0.0, 1.0, 1.0), -3.0),
            (Vec3::ZERO, 4.0),
            (Vec3::UP, 1.0e30),
        ] {
            let mut body = RigidBody::new(7, BodyType::Static);
            body.collider_shape = Some(ColliderShape::Plane(normal, distance));
            let (min, max) = body.get_aabb().expect("plane bodies have a hint box");
            for a in [min.x, min.y, min.z, max.x, max.y, max.z] {
                assert!(a.is_finite(), "non-finite bound for {normal:?}/{distance}");
            }
            assert!(min.x <= max.x && min.y <= max.y && min.z <= max.z);

            let point = normal.normalize() * distance;
            let slack = 1.0e-3 * distance.abs().max(1.0);
            for (low, high, value) in [
                (min.x, max.x, point.x),
                (min.y, max.y, point.y),
                (min.z, max.z, point.z),
            ] {
                assert!(
                    value >= low - slack && value <= high + slack,
                    "plane point {point:?} outside [{min:?}, {max:?}]"
                );
            }
        }
    }

    /// Hostile input: inverted or zero-size extents must still produce an
    /// ordered (`min <= max`) box, never an inverted one.
    #[test]
    fn inverted_and_zero_size_colliders_yield_ordered_bounds() {
        let shapes = [
            ColliderShape::Sphere(-2.0),
            ColliderShape::Sphere(0.0),
            ColliderShape::Box(Vec3::new(-1.0, 2.0, -3.0)),
            ColliderShape::Box(Vec3::ZERO),
            ColliderShape::Capsule(-0.5, -1.0),
            ColliderShape::Capsule(0.0, 0.0),
        ];
        for shape in shapes {
            let mut body = RigidBody::new(1, BodyType::Dynamic);
            body.position = Vec3::new(3.0, -2.0, 5.0);
            body.collider_shape = Some(shape);
            let (min, max) = body.get_aabb().expect("collider bodies have bounds");
            assert!(
                min.x <= max.x && min.y <= max.y && min.z <= max.z,
                "{shape:?} produced an inverted box {min:?}..{max:?}"
            );
            for v in [min, max] {
                assert!(v.x.is_finite() && v.y.is_finite() && v.z.is_finite());
            }
        }
    }

    /// Hostile input: a non-finite transform propagates (so the broadphase can
    /// reject it) instead of collapsing to a finite phantom box.
    #[test]
    fn non_finite_transforms_propagate_instead_of_collapsing() {
        let mut body = RigidBody::new(1, BodyType::Dynamic);
        body.collider_shape = Some(ColliderShape::Sphere(1.0));
        for position in [
            Vec3::new(f32::NAN, 0.0, 0.0),
            Vec3::new(f32::INFINITY, 0.0, 0.0),
            Vec3::splat(f32::NEG_INFINITY),
        ] {
            body.position = position;
            let (min, max) = body.get_aabb().expect("collider bodies have bounds");
            assert!(
                !min.x.is_finite() || !max.x.is_finite(),
                "phantom finite box for position {position:?}: {min:?}..{max:?}"
            );
        }
    }
}
