use std::collections::HashMap;

use ow_math::Vec3;

use crate::body::{BodyType, RigidBody};
use crate::broadphase::{Aabb, SpatialHash};
use crate::collider::ColliderShape;
use crate::gjk::{
    self, BoxSupport, CapsuleSupport, Primitive, SphereSupport, SupportGeometry,
};

#[derive(Debug, Clone)]
pub struct PhysicsConfig {
    pub gravity: Vec3,
    pub time_step: f32,
    pub velocity_iterations: usize,
    pub position_iterations: usize,
    pub max_bodies: usize,
    pub broadphase_grid_size: f32,
}

impl Default for PhysicsConfig {
    fn default() -> Self {
        Self {
            gravity: Vec3::new(0.0, -9.81, 0.0),
            time_step: 1.0 / 60.0,
            velocity_iterations: 8,
            position_iterations: 3,
            max_bodies: 10000,
            broadphase_grid_size: 100.0,
        }
    }
}

#[derive(Debug, Clone)]
pub struct Contact {
    pub body_a: u32,
    pub body_b: u32,
    pub point: Vec3,
    pub normal: Vec3,
    pub penetration: f32,
    pub restitution: f32,
    pub friction: f32,
}

#[derive(Debug, Clone)]
pub struct CollisionEvent {
    pub body_a: u32,
    pub body_b: u32,
    pub contact: Contact,
    pub is_trigger: bool,
}

pub type CollisionCallback = Box<dyn Fn(&CollisionEvent) + Send + Sync>;

/// Dense storage for bodies with a free list.
///
/// Body ids stay monotonic (`RigidBody::id` is never reused), while the slots
/// holding them are recycled so iteration over the world stays cache-friendly
/// and free of tombstones after repeated create/destroy cycles.
#[derive(Default)]
struct BodySlab {
    slots: Vec<Option<RigidBody>>,
    free: Vec<usize>,
    indices: HashMap<u32, usize>,
    len: usize,
}

impl BodySlab {
    fn insert(&mut self, body: RigidBody) {
        let index = match self.free.pop() {
            Some(index) => {
                self.slots[index] = Some(body);
                index
            }
            None => {
                self.slots.push(Some(body));
                self.slots.len() - 1
            }
        };
        self.indices.insert(self.slots[index].as_ref().unwrap().id, index);
        self.len += 1;
    }

    fn remove(&mut self, id: u32) -> Option<RigidBody> {
        let index = self.indices.remove(&id)?;
        let body = self.slots[index].take()?;
        self.free.push(index);
        self.len -= 1;
        Some(body)
    }

    fn get(&self, id: u32) -> Option<&RigidBody> {
        let index = *self.indices.get(&id)?;
        self.slots[index].as_ref()
    }

    fn get_mut(&mut self, id: u32) -> Option<&mut RigidBody> {
        let index = *self.indices.get(&id)?;
        self.slots[index].as_mut()
    }

    fn iter(&self) -> impl Iterator<Item = &RigidBody> {
        self.slots.iter().flatten()
    }

    fn iter_mut(&mut self) -> impl Iterator<Item = &mut RigidBody> {
        self.slots.iter_mut().flatten()
    }

    fn len(&self) -> usize {
        self.len
    }
}

pub struct PhysicsWorld {
    config: PhysicsConfig,
    bodies: BodySlab,
    next_body_id: u32,
    contacts: Vec<Contact>,
    collision_events: Vec<CollisionEvent>,
    collision_callbacks: Vec<CollisionCallback>,
    broadphase: SpatialHash,
    candidate_pairs: Vec<(u32, u32)>,
}

impl PhysicsWorld {
    pub fn new(config: PhysicsConfig) -> Self {
        let broadphase = SpatialHash::new(config.broadphase_grid_size);
        Self {
            config,
            bodies: BodySlab::default(),
            next_body_id: 0,
            contacts: Vec::new(),
            collision_events: Vec::new(),
            collision_callbacks: Vec::new(),
            broadphase,
            candidate_pairs: Vec::new(),
        }
    }

    pub fn create_body(&mut self, body_type: BodyType) -> u32 {
        let id = self.next_body_id;
        self.next_body_id += 1;
        self.bodies.insert(RigidBody::new(id, body_type));
        id
    }

    pub fn destroy_body(&mut self, id: u32) {
        self.bodies.remove(id);
    }

    pub fn get_body(&self, id: u32) -> Option<&RigidBody> {
        self.bodies.get(id)
    }

    pub fn get_body_mut(&mut self, id: u32) -> Option<&mut RigidBody> {
        self.bodies.get_mut(id)
    }

    pub fn add_collision_callback<F>(&mut self, callback: F)
    where
        F: Fn(&CollisionEvent) + Send + Sync + 'static,
    {
        self.collision_callbacks.push(Box::new(callback));
    }

    pub fn step(&mut self, dt: f32) {
        let sub_steps = (dt / self.config.time_step).ceil() as usize;

        for _ in 0..sub_steps {
            let sub_dt = dt / sub_steps as f32;
            self.integrate(sub_dt);
            self.broad_phase();
            self.narrow_phase();
            self.resolve_contacts();
        }

        for event in &self.collision_events {
            for callback in &self.collision_callbacks {
                callback(event);
            }
        }

        self.contacts.clear();
        self.collision_events.clear();
    }

    fn integrate(&mut self, dt: f32) {
        for body in self.bodies.iter_mut() {
            body.integrate(dt, self.config.gravity);
        }
    }

    /// Rebuilds the spatial hash from the bodies' world AABBs and collects the
    /// overlapping candidate pairs for the narrowphase.
    fn broad_phase(&mut self) {
        let mut aabbs: HashMap<u32, Aabb> = HashMap::new();
        for body in self.bodies.iter() {
            if let Some((min, max)) = body.get_aabb() {
                aabbs.insert(body.id, Aabb::new(min, max));
            }
        }

        self.broadphase.clear();
        for (&id, &aabb) in &aabbs {
            self.broadphase.insert(id, aabb);
        }
        self.candidate_pairs = self.broadphase.candidate_pairs(&aabbs);
    }

    fn narrow_phase(&mut self) {
        let pairs = std::mem::take(&mut self.candidate_pairs);
        for (id_a, id_b) in pairs {
            let (Some(body_a), Some(body_b)) = (self.bodies.get(id_a), self.bodies.get(id_b))
            else {
                continue;
            };
            if body_a.body_type == BodyType::Static && body_b.body_type == BodyType::Static {
                continue;
            }

            if let Some(contact) = collide_bodies(body_a, body_b) {
                self.collision_events.push(CollisionEvent {
                    body_a: id_a,
                    body_b: id_b,
                    contact: contact.clone(),
                    is_trigger: false,
                });
                self.contacts.push(contact);
            }
        }
    }

    fn resolve_contacts(&mut self) {
        for i in 0..self.contacts.len() {
            let contact = self.contacts[i].clone();
            let normal = contact.normal;
            let (body_a, body_b) = (contact.body_a, contact.body_b);

            let (vel_a, vel_b, inv_a, inv_b) =
                match (self.bodies.get(body_a), self.bodies.get(body_b)) {
                    (Some(a), Some(b)) => (a.velocity, b.velocity, a.inv_mass, b.inv_mass),
                    _ => continue,
                };
            let inv_sum = inv_a + inv_b;
            if inv_sum <= 0.0 {
                continue;
            }

            // `normal` points from B towards A, so a closing pair has a
            // negative relative velocity along it.
            let vel_along_normal = (vel_a - vel_b).dot(&normal);
            if vel_along_normal > 0.0 {
                continue;
            }

            let j = -(1.0 + contact.restitution) * vel_along_normal / inv_sum;
            let impulse = normal * j;
            let correction = normal * (contact.penetration - 0.01).max(0.0) * 0.2;

            if let Some(a) = self.bodies.get_mut(body_a) {
                a.apply_impulse(impulse);
                a.position += correction * (inv_a / inv_sum);
            }
            if let Some(b) = self.bodies.get_mut(body_b) {
                b.apply_impulse(-impulse);
                b.position -= correction * (inv_b / inv_sum);
            }
        }
    }

    pub fn get_contacts(&self) -> &[Contact] {
        &self.contacts
    }

    pub fn get_collision_events(&self) -> &[CollisionEvent] {
        &self.collision_events
    }

    pub fn body_count(&self) -> usize {
        self.bodies.len()
    }
}

/// Support-mapped view of a body's collider, letting the generic GJK/EPA
/// narrowphase handle any mix of sphere, box and capsule.
#[derive(Debug, Clone, Copy)]
enum SupportShape {
    Sphere(SphereSupport),
    Box(BoxSupport),
    Capsule(CapsuleSupport),
}

impl SupportGeometry for SupportShape {
    fn support(&self, direction: Vec3) -> Vec3 {
        match self {
            SupportShape::Sphere(s) => s.support(direction),
            SupportShape::Box(b) => b.support(direction),
            SupportShape::Capsule(c) => c.support(direction),
        }
    }

    fn primitive(&self) -> Option<Primitive> {
        match self {
            SupportShape::Sphere(s) => s.primitive(),
            SupportShape::Box(b) => b.primitive(),
            SupportShape::Capsule(c) => c.primitive(),
        }
    }
}

fn shape_support(body: &RigidBody) -> Option<SupportShape> {
    match body.collider_shape.as_ref()? {
        ColliderShape::Sphere(radius) => Some(SupportShape::Sphere(SphereSupport::new(
            body.position,
            radius.abs(),
        ))),
        ColliderShape::Box(half_extents) => Some(SupportShape::Box(BoxSupport::new(
            body.position,
            *half_extents,
        ))),
        ColliderShape::Capsule(radius, half_height) => {
            let axis = body.rotation.rotate_vector(Vec3::UP) * half_height.abs();
            Some(SupportShape::Capsule(CapsuleSupport::new(
                body.position - axis,
                body.position + axis,
                radius.abs(),
            )))
        }
        ColliderShape::Plane(..) => None,
    }
}

/// Contact between an infinite plane and a sphere, box or capsule.
///
/// The returned contact is oriented as `body_a = plane`, `body_b = shape`, and
/// its normal points from the shape towards the plane (the convention the
/// impulse solver uses for `body_a`/`body_b`).
fn plane_contact(
    plane: &RigidBody,
    plane_normal: Vec3,
    plane_distance: f32,
    shape: &RigidBody,
) -> Option<Contact> {
    let n = plane_normal.normalize();
    let (support_radius, center) = match shape.collider_shape.as_ref()? {
        ColliderShape::Sphere(radius) => (radius.abs(), shape.position),
        ColliderShape::Box(half) => (
            n.x.abs() * half.x.abs()
                + n.y.abs() * half.y.abs()
                + n.z.abs() * half.z.abs(),
            shape.position,
        ),
        ColliderShape::Capsule(radius, half_height) => {
            let axis = shape.rotation.rotate_vector(Vec3::UP);
            (
                axis.dot(&n).abs() * half_height.abs() + radius.abs(),
                shape.position,
            )
        }
        ColliderShape::Plane(..) => return None,
    };

    let signed = n.dot(&center) - plane_distance;
    let penetration = support_radius - signed;
    if penetration <= 0.0 {
        return None;
    }

    Some(Contact {
        body_a: plane.id,
        body_b: shape.id,
        point: center - n * signed,
        normal: -n,
        penetration,
        restitution: plane.restitution.max(shape.restitution),
        friction: (plane.friction + shape.friction) * 0.5,
    })
}

fn flip_world_contact(c: Contact) -> Contact {
    Contact {
        body_a: c.body_b,
        body_b: c.body_a,
        point: c.point,
        normal: -c.normal,
        penetration: c.penetration,
        restitution: c.restitution,
        friction: c.friction,
    }
}

/// Narrowphase for a pair of bodies: plane contacts are analytic, everything
/// else goes through the shared GJK/EPA (with its analytic primitive fast
/// paths).
fn collide_bodies(a: &RigidBody, b: &RigidBody) -> Option<Contact> {
    match (a.collider_shape.as_ref()?, b.collider_shape.as_ref()?) {
        (ColliderShape::Plane(normal, distance), _) => plane_contact(a, *normal, *distance, b),
        (_, ColliderShape::Plane(normal, distance)) => {
            plane_contact(b, *normal, *distance, a).map(flip_world_contact)
        }
        _ => {
            let support_a = shape_support(a)?;
            let support_b = shape_support(b)?;
            let hit = gjk::collide(&support_a, &support_b)?;
            Some(Contact {
                body_a: a.id,
                body_b: b.id,
                point: (hit.point_a + hit.point_b) * 0.5,
                // GJK reports A -> B; the solver expects B -> A.
                normal: -hit.normal,
                penetration: hit.depth,
                restitution: a.restitution.max(b.restitution),
                friction: (a.friction + b.friction) * 0.5,
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Lcg(u64);

    impl Lcg {
        fn new(seed: u64) -> Self {
            Self(seed)
        }

        fn next_u32(&mut self) -> u32 {
            self.0 = self
                .0
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            (self.0 >> 32) as u32
        }

        fn range(&mut self, min: f32, max: f32) -> f32 {
            min + (self.next_u32() as f32 / u32::MAX as f32) * (max - min)
        }
    }

    fn random_scene(seed: u64, body_count: usize) -> PhysicsWorld {
        let mut world = PhysicsWorld::new(PhysicsConfig::default());
        let mut rng = Lcg::new(seed);
        for i in 0..body_count {
            let body_type = if i % 3 == 0 {
                BodyType::Static
            } else {
                BodyType::Dynamic
            };
            let id = world.create_body(body_type);
            let body = world.get_body_mut(id).unwrap();
            body.position = Vec3::new(
                rng.range(-6.0, 6.0),
                rng.range(-4.0, 4.0),
                rng.range(-6.0, 6.0),
            );
            body.collider_shape = Some(if i % 2 == 0 {
                ColliderShape::Sphere(rng.range(0.4, 2.0))
            } else {
                ColliderShape::Box(Vec3::new(
                    rng.range(0.4, 1.5),
                    rng.range(0.4, 1.5),
                    rng.range(0.4, 1.5),
                ))
            });
        }
        // Ground plane so plane contacts are exercised too.
        let id = world.create_body(BodyType::Static);
        world.get_body_mut(id).unwrap().collider_shape =
            Some(ColliderShape::Plane(Vec3::UP, -2.0));
        world
    }

    /// Reference narrowphase over every pair, independent of the broadphase.
    fn brute_force_contacts(world: &PhysicsWorld) -> Vec<(u32, u32, f32)> {
        let bodies: Vec<&RigidBody> = world.bodies.iter().collect();
        let mut out = Vec::new();
        for i in 0..bodies.len() {
            for j in (i + 1)..bodies.len() {
                let (a, b) = (bodies[i], bodies[j]);
                if a.body_type == BodyType::Static && b.body_type == BodyType::Static {
                    continue;
                }
                let (lo, hi) = if a.id < b.id { (a, b) } else { (b, a) };
                if let Some(contact) = collide_bodies(lo, hi) {
                    out.push((contact.body_a, contact.body_b, contact.penetration));
                }
            }
        }
        out.sort_by(|a, b| (a.0, a.1).cmp(&(b.0, b.1)));
        out
    }

    #[test]
    fn broadphase_driven_world_matches_brute_force() {
        for seed in [1u64, 2, 3, 42, 1234] {
            let mut world = random_scene(seed, 40);
            let expected = brute_force_contacts(&world);
            assert!(!expected.is_empty(), "seed {seed} should produce contacts");

            world.broad_phase();
            world.narrow_phase();

            let mut got: Vec<(u32, u32, f32)> = world
                .contacts
                .iter()
                .map(|c| (c.body_a, c.body_b, c.penetration))
                .collect();
            got.sort_by(|a, b| (a.0, a.1).cmp(&(b.0, b.1)));

            assert_eq!(got.len(), expected.len(), "seed {seed}");
            for (g, e) in got.iter().zip(expected.iter()) {
                assert_eq!((g.0, g.1), (e.0, e.1), "seed {seed}: pair mismatch");
                assert!(
                    (g.2 - e.2).abs() < 1.0e-3,
                    "seed {seed}: penetration {} != {}",
                    g.2,
                    e.2
                );
            }
        }
    }

    #[test]
    fn contacts_push_dynamic_body_out_of_static_plane() {
        let mut world = PhysicsWorld::new(PhysicsConfig::default());
        let plane = world.create_body(BodyType::Static);
        world.get_body_mut(plane).unwrap().collider_shape =
            Some(ColliderShape::Plane(Vec3::UP, 0.0));

        let sphere = world.create_body(BodyType::Dynamic);
        {
            let body = world.get_body_mut(sphere).unwrap();
            body.collider_shape = Some(ColliderShape::Sphere(1.0));
            body.position = Vec3::new(0.0, 0.5, 0.0);
            body.velocity = Vec3::new(0.0, -1.0, 0.0);
        }
        let plane_before = world.get_body(plane).unwrap().position;

        world.step(1.0 / 60.0);

        assert_eq!(world.get_body(plane).unwrap().position, plane_before);
        assert!(world.get_body(sphere).unwrap().position.y > 0.5);
        assert!(world.get_body(sphere).unwrap().velocity.y >= 0.0);
    }

    #[test]
    fn slab_reuses_freed_slots_but_not_body_ids() {
        let mut world = PhysicsWorld::new(PhysicsConfig::default());
        let a = world.create_body(BodyType::Dynamic);
        let b = world.create_body(BodyType::Dynamic);
        let c = world.create_body(BodyType::Dynamic);
        assert_eq!(world.bodies.slots.len(), 3);

        world.destroy_body(b);
        let d = world.create_body(BodyType::Dynamic);

        assert_eq!(world.body_count(), 3);
        assert_eq!(world.bodies.slots.len(), 3, "slot must be recycled");
        assert_ne!(d, b, "public body ids stay unique");
        assert!(world.get_body(b).is_none());
        assert!(world.get_body(d).is_some());
        assert!(world.get_body(a).is_some());
        assert!(world.get_body(c).is_some());
    }

    #[test]
    fn collision_callback_receives_events() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::Arc;

        let hits = Arc::new(AtomicUsize::new(0));
        let counter = hits.clone();
        let mut world = PhysicsWorld::new(PhysicsConfig::default());
        world.add_collision_callback(move |_event| {
            counter.fetch_add(1, Ordering::Relaxed);
        });

        let plane = world.create_body(BodyType::Static);
        world.get_body_mut(plane).unwrap().collider_shape =
            Some(ColliderShape::Plane(Vec3::UP, 0.0));
        let sphere = world.create_body(BodyType::Dynamic);
        {
            let body = world.get_body_mut(sphere).unwrap();
            body.collider_shape = Some(ColliderShape::Sphere(0.5));
            body.position = Vec3::new(0.0, 0.25, 0.0);
        }

        world.step(1.0 / 60.0);
        assert!(hits.load(Ordering::Relaxed) > 0);
    }
}
