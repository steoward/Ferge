use ow_math::{Vec3, Quat};
use crate::collider::ColliderShape;

/// How long a body must stay slow before it is put to sleep.
///
/// A thrown body is only slow for the step or two it spends crossing its apex
/// (at Earth gravity a 1/60 s step changes its speed by 0.16 m/s), so a short
/// window there never reaches this; a body resting on a surface keeps a
/// near-zero post-solve speed for as long as it rests.
const SLEEP_TIME: f32 = 0.5;

/// True when every component is finite.
fn is_finite(v: Vec3) -> bool {
    v.x.is_finite() && v.y.is_finite() && v.z.is_finite()
}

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
    /// Seconds the body has continuously been slow; see [`RigidBody::integrate`].
    pub sleep_timer: f32,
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
            sleep_timer: 0.0,
            collider_shape: None,
            user_data: 0,
        }
    }

    pub fn set_mass(&mut self, mass: f32) {
        self.mass = mass.max(0.0);
        self.inv_mass = if self.mass > 0.0 { 1.0 / self.mass } else { 0.0 };
    }

    /// Inverse mass an applied force/impulse/torque may use, or `None` when
    /// the body cannot move.
    ///
    /// This is the same gate as the solver's `effective_inv_mass` (minus its
    /// sleep check): only a dynamic body with a finite, positive `inv_mass`
    /// responds. A negative public `inv_mass` would otherwise *reverse* the
    /// applied vector for direct callers even though the solver treats the
    /// body as immovable.
    fn usable_inv_mass(&self) -> Option<f32> {
        (self.body_type == BodyType::Dynamic && self.inv_mass.is_finite() && self.inv_mass > 0.0)
            .then_some(self.inv_mass)
    }

    /// An applied force/impulse/torque wakes a sleeping body.
    ///
    /// It deliberately does not reset an awake body's sleep timer: the solver
    /// delivers contact impulses through these same methods every step, and a
    /// resting body must still be allowed to fall asleep.
    fn wake_for_applied_vector(&mut self) {
        if self.is_sleeping {
            self.wake_up();
        }
    }

    pub fn apply_force(&mut self, force: Vec3) {
        let Some(inv_mass) = self.usable_inv_mass() else {
            return;
        };
        if !is_finite(force) {
            return;
        }
        self.wake_for_applied_vector();
        self.velocity += force * inv_mass;
    }

    pub fn apply_impulse(&mut self, impulse: Vec3) {
        let Some(inv_mass) = self.usable_inv_mass() else {
            return;
        };
        if !is_finite(impulse) {
            return;
        }
        self.wake_for_applied_vector();
        self.velocity += impulse * inv_mass;
    }

    pub fn apply_torque(&mut self, torque: Vec3) {
        let Some(inv_mass) = self.usable_inv_mass() else {
            return;
        };
        if !is_finite(torque) {
            return;
        }
        self.wake_for_applied_vector();
        self.angular_velocity += torque * inv_mass;
    }

    /// Integrates one step and updates sleep state.
    ///
    /// Sleep is decided on the velocity left behind by the previous step's
    /// solver, *before* gravity is added: a body resting on a surface is
    /// re-accelerated every step but solved back to ~zero, while a thrown body
    /// merely passes through the threshold near its apex. The body must stay
    /// slow for longer than half a second before it sleeps; a sleeping body is
    /// frozen (velocity is cleared) until [`wake_up`](Self::wake_up) or an
    /// applied force/impulse/torque.
    ///
    /// This is the standalone body contract. [`PhysicsWorld`] does not use it:
    /// the world integrates motion with [`integrate_motion`](Self::integrate_motion)
    /// and decides sleep island-wide in the solver, so a body supported by a
    /// stack cannot sleep on its own.
    ///
    /// [`PhysicsWorld`]: crate::world::PhysicsWorld
    pub fn integrate(&mut self, dt: f32, gravity: Vec3) {
        if self.body_type != BodyType::Dynamic || self.is_sleeping {
            return;
        }

        if self.settle(dt) {
            self.put_to_sleep();
            return;
        }

        self.integrate_motion(dt, gravity);
    }

    /// Moves an awake dynamic body by one step (gravity, damping, position,
    /// rotation) without touching sleep state.
    ///
    /// The world uses this instead of [`integrate`](Self::integrate) so that
    /// sleep stays a solver-wide island decision.
    pub(crate) fn integrate_motion(&mut self, dt: f32, gravity: Vec3) {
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
    }

    /// Accumulates how long the body has been slow and reports whether that
    /// has lasted longer than [`SLEEP_TIME`].
    fn settle(&mut self, dt: f32) -> bool {
        self.update_sleep_timer(dt);
        self.sleep_timer > SLEEP_TIME
    }

    /// Adds `dt` to the sleep timer while the body is below its threshold and
    /// resets it otherwise.
    pub(crate) fn update_sleep_timer(&mut self, dt: f32) {
        let threshold = self.sleep_threshold;
        let slow =
            self.velocity.length() < threshold && self.angular_velocity.length() < threshold;
        if slow && dt.is_finite() && dt > 0.0 {
            self.sleep_timer += dt;
        } else {
            self.sleep_timer = 0.0;
        }
    }

    /// True when the body has been slow long enough to join a sleeping island.
    pub(crate) fn sleep_ready(&self) -> bool {
        self.sleep_timer > SLEEP_TIME
    }

    /// Freezes the body: clears its velocities and marks it sleeping.
    pub(crate) fn put_to_sleep(&mut self) {
        self.is_sleeping = true;
        self.velocity = Vec3::ZERO;
        self.angular_velocity = Vec3::ZERO;
    }

    pub fn wake_up(&mut self) {
        self.is_sleeping = false;
        self.sleep_timer = 0.0;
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

    /// Sleep must not be entered on speed alone: a thrown body is briefly slow
    /// at its apex but is still accelerating, so it must keep falling, land on
    /// the plane and only then settle to sleep.
    #[test]
    fn thrown_body_does_not_sleep_at_apex_and_lands() {
        use crate::world::{PhysicsConfig, PhysicsWorld};

        let mut world = PhysicsWorld::new(PhysicsConfig::default());
        let plane = world.create_body(BodyType::Static);
        world.get_body_mut(plane).unwrap().collider_shape =
            Some(ColliderShape::Plane(Vec3::UP, 0.0));
        let ball = world.create_body(BodyType::Dynamic);
        {
            let body = world.get_body_mut(ball).unwrap();
            body.collider_shape = Some(ColliderShape::Sphere(1.0));
            body.position = Vec3::new(0.0, 1.0, 0.0);
            body.velocity = Vec3::new(0.0, 20.0, 0.0);
        }

        let mut highest = 0.0f32;
        for step in 0..360 {
            world.step(1.0 / 60.0);
            let body = world.get_body(ball).unwrap();
            highest = highest.max(body.position.y);
            assert!(
                !body.is_sleeping || body.position.y < 1.1,
                "ball slept in mid-air at step {step}: y = {}",
                body.position.y
            );
        }

        let body = world.get_body(ball).unwrap();
        assert!(highest > 10.0, "ball never left the ground: apex {highest}");
        assert!(
            (body.position.y - 1.0).abs() < 0.05,
            "ball did not land on the plane: y = {}",
            body.position.y
        );
        assert!(body.is_sleeping, "landed ball never settled to sleep");
    }

    /// A body resting on a plane under gravity never has a low *post-gravity*
    /// speed (9.81/60 = 0.1635 > the 0.1 default threshold), but its
    /// post-solve speed is ~zero. It must eventually sleep, and once asleep it
    /// must stay exactly put instead of sinking.
    #[test]
    fn resting_body_sleeps_and_stays_put() {
        use crate::world::{PhysicsConfig, PhysicsWorld};

        let mut world = PhysicsWorld::new(PhysicsConfig::default());
        let plane = world.create_body(BodyType::Static);
        world.get_body_mut(plane).unwrap().collider_shape =
            Some(ColliderShape::Plane(Vec3::UP, 0.0));
        let ball = world.create_body(BodyType::Dynamic);
        {
            let body = world.get_body_mut(ball).unwrap();
            body.collider_shape = Some(ColliderShape::Sphere(1.0));
            body.position = Vec3::new(0.0, 1.0, 0.0);
        }

        let mut slept_at = None;
        for step in 0..120 {
            world.step(1.0 / 60.0);
            if world.get_body(ball).unwrap().is_sleeping {
                slept_at = Some(step);
                break;
            }
        }
        let slept_at = slept_at.expect("resting body never slept");
        assert!(slept_at < 90, "resting body took {slept_at} steps to sleep");
        let settled = world.get_body(ball).unwrap().position;
        assert!(
            (settled.y - 1.0).abs() < 0.05,
            "body slept away from the plane: {settled:?}"
        );

        for _ in 0..120 {
            world.step(1.0 / 60.0);
        }
        let body = world.get_body(ball).unwrap();
        assert!(body.is_sleeping, "supported body woke up on its own");
        assert_eq!(body.position, settled, "sleeping body moved");
    }

    /// An applied force, impulse or torque must wake a sleeping body, and the
    /// wake must not be undone by the next idle step.
    #[test]
    fn applied_force_wakes_a_sleeping_body() {
        let mut body = RigidBody::new(1, BodyType::Dynamic);
        body.set_mass(2.0);
        body.is_sleeping = true;
        body.apply_impulse(Vec3::new(4.0, 0.0, 0.0));
        assert!(!body.is_sleeping, "impulse did not wake the body");
        assert_eq!(body.velocity, Vec3::new(2.0, 0.0, 0.0));

        body.is_sleeping = true;
        body.apply_force(Vec3::new(0.0, 4.0, 0.0));
        assert!(!body.is_sleeping, "force did not wake the body");
        assert_eq!(body.velocity, Vec3::new(2.0, 2.0, 0.0));

        body.is_sleeping = true;
        body.apply_torque(Vec3::new(0.0, 0.0, 4.0));
        assert!(!body.is_sleeping, "torque did not wake the body");
        assert_eq!(body.angular_velocity, Vec3::new(0.0, 0.0, 2.0));
    }

    /// A negative (or non-finite) public `inv_mass` is immovable, exactly as
    /// the solver's `effective_inv_mass` treats it: applying a vector must
    /// never *reverse* it for direct callers.
    #[test]
    fn invalid_inv_mass_never_reverses_applied_vectors() {
        for inv_mass in [-1.0f32, f32::NAN, f32::INFINITY, f32::NEG_INFINITY, 0.0] {
            let mut body = RigidBody::new(1, BodyType::Dynamic);
            body.inv_mass = inv_mass;
            body.apply_force(Vec3::new(1.0, 0.0, 0.0));
            body.apply_impulse(Vec3::new(1.0, 0.0, 0.0));
            body.apply_torque(Vec3::new(1.0, 0.0, 0.0));
            assert_eq!(body.velocity, Vec3::ZERO, "inv_mass {inv_mass} moved velocity");
            assert_eq!(
                body.angular_velocity,
                Vec3::ZERO,
                "inv_mass {inv_mass} moved angular velocity"
            );
        }

        // A positive finite inverse mass still applies normally.
        let mut body = RigidBody::new(1, BodyType::Dynamic);
        body.inv_mass = 0.5;
        body.apply_impulse(Vec3::new(2.0, 0.0, 0.0));
        assert_eq!(body.velocity, Vec3::new(1.0, 0.0, 0.0));
    }

    /// Direct callers integrate a body themselves: a single large frame must
    /// still move a fresh body (the sleep timer only expires *past*
    /// `SLEEP_TIME`, and this is the contract `tests/engine_systems_tests.rs`
    /// pins with `integrate(0.5, ...)`).
    #[test]
    fn direct_integrate_with_a_large_frame_still_moves_the_body() {
        let mut body = RigidBody::new(0, BodyType::Dynamic);
        body.set_mass(1.0);
        let start = body.position;
        body.integrate(0.5, Vec3::new(0.0, -10.0, 0.0));
        assert!(body.position.y < start.y);
        assert!(body.velocity.y < 0.0);
        assert!(!body.is_sleeping);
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
