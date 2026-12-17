use std::collections::{BTreeMap, HashMap};

use ow_math::Vec3;

use crate::body::{BodyType, RigidBody};
use crate::broadphase::{Aabb, SpatialHash};
use crate::collider::ColliderShape;
use crate::gjk::{
    self, BoxSupport, CapsuleSupport, Primitive, SphereSupport, SupportGeometry,
};
use crate::joint::Joint;

/// Upper bound on adaptive substeps per `step`, so pathological speeds cannot
/// stall the frame.
const MAX_SUBSTEPS: usize = 512;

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
    /// Contact pairs seen so far in the current step, sorted and unique.
    contact_pairs: Vec<(u32, u32)>,
    /// Contact pairs of the previous step, used to recognise a new contact.
    previous_contact_pairs: Vec<(u32, u32)>,
    /// Joints in insertion order, solved after contacts in every iteration.
    pub(crate) joints: Vec<Joint>,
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
            contact_pairs: Vec::new(),
            previous_contact_pairs: Vec::new(),
            joints: Vec::new(),
        }
    }

    pub fn create_body(&mut self, body_type: BodyType) -> u32 {
        assert!(
            self.bodies.len() < self.config.max_bodies,
            "max_bodies ({}) exceeded",
            self.config.max_bodies
        );
        let id = self.next_body_id;
        // Saturating the u32 id space would silently reuse ids in release and
        // overwrite a live body's index entry; fail loudly instead.
        self.next_body_id = id
            .checked_add(1)
            .expect("physics body id space exhausted");
        self.bodies.insert(RigidBody::new(id, body_type));
        id
    }

    pub fn destroy_body(&mut self, id: u32) {
        self.bodies.remove(id);
        // A joint to a dead body has nothing left to constrain.
        self.joints
            .retain(|joint| joint.body_a != id && joint.body_b != id);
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
        // Reject non-finite or non-positive frames; an infinite dt used to
        // saturate the substep count and loop forever.
        if !dt.is_finite() || dt <= 0.0 {
            return;
        }
        let time_step = if self.config.time_step.is_finite() && self.config.time_step > 0.0 {
            self.config.time_step
        } else {
            1.0 / 60.0
        };

        let sub_steps = self.substep_count(dt, time_step);
        let sub_dt = dt / sub_steps as f32;

        self.contact_pairs.clear();
        for _ in 0..sub_steps {
            self.integrate(sub_dt);
            self.broad_phase();
            self.narrow_phase();
            self.resolve_contacts();
            // Sleep is a property of the whole contact island, so it is
            // decided after the solver has produced this substep's velocities.
            self.update_sleep_state(sub_dt);
        }
        self.previous_contact_pairs.clear();
        self.previous_contact_pairs
            .extend_from_slice(&self.contact_pairs);

        // One physical touch can be seen by every substep; report it once,
        // keeping the deepest contact.
        self.dedup_collision_events();

        for event in &self.collision_events {
            for callback in &self.collision_callbacks {
                callback(event);
            }
        }

        self.contacts.clear();
        self.collision_events.clear();
    }

    /// Number of substeps for this frame, including the anti-tunnelling
    /// adaptive count and the `MAX_SUBSTEPS` safety cap.
    ///
    /// The cap bounds the substep **count**, never the velocity, so it implies a
    /// speed bound rather than a speed limit: `needed_substeps` asks for
    /// `ceil(speed * dt / width)` substeps (where `width` is the thinner of the
    /// two collider extents), so a body only gets its per-substep displacement
    /// kept below `width` while `speed <= MAX_SUBSTEPS * width / dt`. At the
    /// shipped default timestep (`1/60` s) that is `30720 * width` m/s — 1536 m/s
    /// through the 5 cm wall the `V2-10` pins use, and 30.7 m/s through a 1 mm
    /// collider.
    ///
    /// Above that bound the extra substeps are simply not taken and contact is
    /// not guaranteed: the body is sampled at 512 points along its path instead
    /// of every `width`, so whether it is stopped or passes clean through
    /// depends on where those samples land. That outcome is **not** monotone in
    /// speed (measured against the same 5 cm wall: 4.6 km/s stopped, 9.2 km/s
    /// passed through, 20 km/s stopped again), which is why this is documented as
    /// a bounded-cost decision instead of an anti-tunnelling guarantee. Nothing
    /// shipped reaches it: the prologue drives its own `collision.rs` movement at
    /// `FIXED_DT`, and the shipped vehicle sim caps itself at
    /// `MAX_LINEAR_SPEED = 100` m/s.
    fn substep_count(&self, dt: f32, time_step: f32) -> usize {
        let mut sub_steps = ((dt / time_step).ceil() as usize).max(1);
        // Adaptive substepping keeps per-substep displacement below the
        // smallest collider extent each fast body can actually reach, which
        // prevents tunnelling through thin geometry without a full CCD
        // implementation.
        if let Some(needed) = self.needed_substeps(dt, sub_steps) {
            sub_steps = sub_steps.max(needed).max(1);
        }
        // Frame-safety cap on the cost, not a guarantee on the contact; see the
        // doc comment above for the implied bound and its non-monotone failure.
        sub_steps.min(MAX_SUBSTEPS)
    }

    /// Substep count required so no moving body travels further than the
    /// smallest collider extent it can reach this frame.
    ///
    /// Only colliders intersecting a mover's swept AABB are considered, so a
    /// decorative 1 mm sphere on the other side of the map cannot force the
    /// whole world into hundreds of substeps. The global minimum extent is
    /// used as a cheap pre-filter, and the remaining scan runs against a
    /// once-per-step AABB snapshot sorted on X instead of re-deriving every
    /// body AABB for every mover.
    fn needed_substeps(&self, dt: f32, base: usize) -> Option<usize> {
        let global_min = self
            .bodies
            .iter()
            .filter_map(|b| collider_extent(b.collider_shape.as_ref()))
            .filter(|e| e.is_finite() && *e > 0.0)
            .fold(None, |acc: Option<f32>, e| Some(acc.map_or(e, |a| a.min(e))));

        // Snapshot AABBs once: `get_aabb()` per mover x body pair was the
        // quadratic cost this pre-scan used to pay. NaN boxes are dropped
        // (they can never overlap and would break the X-sort predicate).
        let mut snapshot: Vec<(u32, Vec3, Vec3, Option<f32>)> = self
            .bodies
            .iter()
            .filter_map(|b| {
                let (min, max) = b.get_aabb()?;
                if min.x.is_nan()
                    || min.y.is_nan()
                    || min.z.is_nan()
                    || max.x.is_nan()
                    || max.y.is_nan()
                    || max.z.is_nan()
                {
                    return None;
                }
                Some((
                    b.id,
                    min,
                    max,
                    collider_extent(b.collider_shape.as_ref()),
                ))
            })
            .collect();
        snapshot.sort_by(|a, b| a.1.x.total_cmp(&b.1.x));

        let mut needed: Option<usize> = None;
        for mover in self.bodies.iter() {
            if mover.body_type != BodyType::Dynamic || mover.is_sleeping {
                continue;
            }
            let speed = mover.velocity.length();
            if !speed.is_finite() || speed <= 0.0 {
                continue;
            }
            // Cannot beat the current requirement even against the globally
            // smallest collider: skip the swept scan.
            if let Some(global_min) = global_min {
                if speed * dt / global_min <= base as f32 {
                    continue;
                }
            }
            let Some((mover_min, mover_max)) = mover.get_aabb() else {
                continue;
            };
            let displacement = mover.velocity * dt;
            let swept_min = Vec3::new(
                mover_min.x.min(mover_min.x + displacement.x),
                mover_min.y.min(mover_min.y + displacement.y),
                mover_min.z.min(mover_min.z + displacement.z),
            );
            let swept_max = Vec3::new(
                mover_max.x.max(mover_max.x + displacement.x),
                mover_max.y.max(mover_max.y + displacement.y),
                mover_max.z.max(mover_max.z + displacement.z),
            );
            let mover_extent = collider_extent(mover.collider_shape.as_ref());

            // X-sorted snapshot: only the prefix with min.x <= swept_max.x can
            // overlap, then exact Y/Z tests reject the rest.
            let end = snapshot.partition_point(|b| b.1.x <= swept_max.x);
            let mut smallest: Option<f32> = None;
            for (id, other_min, other_max, other_extent) in &snapshot[..end] {
                if *id == mover.id {
                    continue;
                }
                // Positive overlap test (NaN AABBs reject on both paths).
                if !(swept_max.x >= other_min.x
                    && swept_min.x <= other_max.x
                    && swept_max.y >= other_min.y
                    && swept_min.y <= other_max.y
                    && swept_max.z >= other_min.z
                    && swept_min.z <= other_max.z)
                {
                    continue;
                }
                let Some(other_extent) = *other_extent else {
                    continue;
                };
                if !other_extent.is_finite() || other_extent <= 0.0 {
                    continue;
                }
                // Interaction width is the thinner of the two shapes.
                let width = mover_extent
                    .map(|e| e.min(other_extent))
                    .unwrap_or(other_extent);
                smallest = Some(smallest.map_or(width, |s: f32| s.min(width)));
            }

            if let Some(smallest) = smallest {
                let steps = (speed * dt / smallest).ceil() as usize;
                needed = Some(needed.map_or(steps, |n| n.max(steps)));
            }
        }
        needed
    }

    fn integrate(&mut self, dt: f32) {
        for body in self.bodies.iter_mut() {
            // Motion only: sleep is decided island-wide after the solve.
            body.integrate_motion(dt, self.config.gravity);
        }
    }

    /// Rebuilds the spatial hash from the bodies' world AABBs and collects the
    /// overlapping candidate pairs for the narrowphase. Infinite planes are
    /// paired with every non-plane body instead of being squeezed into a fake
    /// finite AABB.
    fn broad_phase(&mut self) {
        let mut aabbs: HashMap<u32, Aabb> = HashMap::new();
        let mut planes: Vec<u32> = Vec::new();
        for body in self.bodies.iter() {
            match body.collider_shape.as_ref() {
                Some(ColliderShape::Plane(..)) => planes.push(body.id),
                Some(_) => {
                    if let Some((min, max)) = body.get_aabb() {
                        aabbs.insert(body.id, Aabb::new(min, max));
                    }
                }
                None => {}
            }
        }

        self.broadphase.clear();
        for (&id, &aabb) in &aabbs {
            self.broadphase.insert(id, aabb);
        }
        let mut pairs = self.broadphase.candidate_pairs(&aabbs);
        for plane_id in planes {
            let Some(plane) = self.bodies.get(plane_id) else {
                continue;
            };
            let Some(ColliderShape::Plane(normal, distance)) = plane.collider_shape.as_ref()
            else {
                continue;
            };
            for &other in aabbs.keys() {
                let Some(shape) = self.bodies.get(other) else {
                    continue;
                };
                // Same support-radius / signed-distance test the narrowphase
                // will run, applied inline: a plane far from every body no
                // longer pays sort/narrowphase/event cost for each of them.
                if plane_contact(plane, *normal, *distance, shape).is_none() {
                    continue;
                }
                let (lo, hi) = if plane_id < other {
                    (plane_id, other)
                } else {
                    (other, plane_id)
                };
                pairs.push((lo, hi));
            }
        }
        pairs.sort_unstable();
        pairs.dedup();
        self.candidate_pairs = pairs;
    }

    fn narrow_phase(&mut self) {
        let pairs = std::mem::take(&mut self.candidate_pairs);
        let first_new_contact = self.contacts.len();
        for (id_a, id_b) in pairs {
            let (Some(body_a), Some(body_b)) = (self.bodies.get(id_a), self.bodies.get(id_b))
            else {
                continue;
            };
            if body_a.body_type == BodyType::Static && body_b.body_type == BodyType::Static {
                continue;
            }
            // Joint-connected bodies (ragdoll neighbours) overlap by design;
            // letting them collide would fight the joint holding them.
            if self.joint_connects(id_a, id_b) {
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
        self.wake_impacted_sleepers(first_new_contact);
        self.record_contact_pairs(first_new_contact);
    }

    /// Wakes sleeping bodies hit by an awake mover so impacts propagate
    /// through sleeping islands instead of treating them as immovable walls.
    ///
    /// A contact wakes a sleeper when it is a hard hit (closing speed or deep
    /// penetration) or when the pair is new this step; a persistent resting
    /// contact does not keep waking the body it supports.
    fn wake_impacted_sleepers(&mut self, first_contact: usize) {
        let mut wake: Vec<u32> = Vec::new();
        for contact in &self.contacts[first_contact..] {
            let (Some(a), Some(b)) =
                (self.bodies.get(contact.body_a), self.bodies.get(contact.body_b))
            else {
                continue;
            };
            let pair = ordered_pair(a.id, b.id);
            let new_pair = self.contact_pairs.binary_search(&pair).is_err()
                && self.previous_contact_pairs.binary_search(&pair).is_err();
            let closing = (a.velocity - b.velocity).dot(&contact.normal);
            let impactful = new_pair || closing < -0.01 || contact.penetration > 0.05;
            if !impactful {
                continue;
            }
            // A static body never wakes anything; a mover does.
            if a.is_sleeping && !b.is_sleeping && b.body_type != BodyType::Static {
                wake.push(a.id);
            }
            if b.is_sleeping && !a.is_sleeping && a.body_type != BodyType::Static {
                wake.push(b.id);
            }
        }
        wake.sort_unstable();
        wake.dedup();
        for id in wake {
            if let Some(body) = self.bodies.get_mut(id) {
                body.wake_up();
            }
        }
    }

    /// Records the pairs of the contacts added since `first_contact`, so the
    /// next substeps and the next step know they are no longer new.
    fn record_contact_pairs(&mut self, first_contact: usize) {
        for contact in &self.contacts[first_contact..] {
            let pair = ordered_pair(contact.body_a, contact.body_b);
            if let Err(index) = self.contact_pairs.binary_search(&pair) {
                self.contact_pairs.insert(index, pair);
            }
        }
    }

    /// Settles sleep island-wide after the solver has run.
    ///
    /// Dynamic bodies connected by contacts form an island (union-find). An
    /// island sleeps only when every member has been slow for the settle
    /// window and at least one member is supported by a static or kinematic
    /// body; a member that is still settling keeps the whole island awake, and
    /// waking any member (impulse, new contact, external [`RigidBody::wake_up`])
    /// therefore wakes the island. The union-find always keeps the smallest id
    /// as root and islands are visited in root order, so the outcome does not
    /// depend on contact order.
    fn update_sleep_state(&mut self, dt: f32) {
        // Timers depend only on each body's own post-solve velocity.
        for body in self.bodies.iter_mut() {
            if body.body_type == BodyType::Dynamic && !body.is_sleeping {
                body.update_sleep_timer(dt);
            }
        }

        // Union dynamic bodies that share a contact, seeded with singletons so
        // a body resting on a static surface is still an island of one.
        let mut parent: HashMap<u32, u32> = HashMap::new();
        for contact in &self.contacts {
            for id in [contact.body_a, contact.body_b] {
                if self.bodies.get(id).map(|body| body.body_type)
                    == Some(BodyType::Dynamic)
                {
                    parent.entry(id).or_insert(id);
                }
            }
        }
        for contact in &self.contacts {
            let both_dynamic = self
                .bodies
                .get(contact.body_a)
                .map(|body| body.body_type)
                == Some(BodyType::Dynamic)
                && self
                    .bodies
                    .get(contact.body_b)
                    .map(|body| body.body_type)
                    == Some(BodyType::Dynamic);
            if both_dynamic {
                union_ids(&mut parent, contact.body_a, contact.body_b);
            }
        }

        // Joints make one island too: a ragdoll must sleep and wake as a whole.
        for joint in &self.joints {
            for id in [joint.body_a, joint.body_b] {
                if self.bodies.get(id).map(|body| body.body_type) == Some(BodyType::Dynamic) {
                    parent.entry(id).or_insert(id);
                }
            }
        }
        for joint in &self.joints {
            let both_dynamic = self
                .bodies
                .get(joint.body_a)
                .map(|body| body.body_type)
                == Some(BodyType::Dynamic)
                && self
                    .bodies
                    .get(joint.body_b)
                    .map(|body| body.body_type)
                    == Some(BodyType::Dynamic);
            if both_dynamic {
                union_ids(&mut parent, joint.body_a, joint.body_b);
            }
        }

        // An island is supported when one of its members touches a non-dynamic
        // body (ground, wall, kinematic platform).
        let mut supported: HashMap<u32, ()> = HashMap::new();
        for contact in &self.contacts {
            let type_a = self.bodies.get(contact.body_a).map(|body| body.body_type);
            let type_b = self.bodies.get(contact.body_b).map(|body| body.body_type);
            let dynamic_id = match (type_a, type_b) {
                (Some(BodyType::Dynamic), Some(other)) if other != BodyType::Dynamic => {
                    Some(contact.body_a)
                }
                (Some(other), Some(BodyType::Dynamic)) if other != BodyType::Dynamic => {
                    Some(contact.body_b)
                }
                _ => None,
            };
            if let Some(id) = dynamic_id {
                let root = find_root(&mut parent, id);
                supported.insert(root, ());
            }
        }
        // A joint to a static or kinematic body also holds an island up.
        for joint in &self.joints {
            let type_a = self.bodies.get(joint.body_a).map(|body| body.body_type);
            let type_b = self.bodies.get(joint.body_b).map(|body| body.body_type);
            let dynamic_id = match (type_a, type_b) {
                (Some(BodyType::Dynamic), Some(other)) if other != BodyType::Dynamic => {
                    Some(joint.body_a)
                }
                (Some(other), Some(BodyType::Dynamic)) if other != BodyType::Dynamic => {
                    Some(joint.body_b)
                }
                _ => None,
            };
            if let Some(id) = dynamic_id {
                let root = find_root(&mut parent, id);
                supported.insert(root, ());
            }
        }

        // Group members per island deterministically (BTreeMap on the root,
        // then sorted members).
        let ids: Vec<u32> = parent.keys().copied().collect();
        let mut islands: BTreeMap<u32, Vec<u32>> = BTreeMap::new();
        for id in ids {
            let root = find_root(&mut parent, id);
            islands.entry(root).or_default().push(id);
        }

        for (root, mut members) in islands {
            members.sort_unstable();
            let island_supported = supported.contains_key(&root);
            let mut all_settled = true;
            let mut any_awake = false;
            for &id in &members {
                let Some(body) = self.bodies.get(id) else {
                    continue;
                };
                if body.is_sleeping {
                    continue;
                }
                any_awake = true;
                if !body.sleep_ready() {
                    all_settled = false;
                    break;
                }
            }

            if !all_settled {
                // A moving member keeps its whole island awake.
                for &id in &members {
                    if let Some(body) = self.bodies.get_mut(id) {
                        if body.is_sleeping {
                            body.wake_up();
                        }
                    }
                }
            } else if any_awake && island_supported {
                // Every member has settled and the island is held up: sleep
                // together so no member is left floating once its support
                // freezes.
                for &id in &members {
                    if let Some(body) = self.bodies.get_mut(id) {
                        if !body.is_sleeping {
                            body.put_to_sleep();
                        }
                    }
                }
            }
        }
    }

    /// Keeps only the deepest contact per body pair across substeps.
    fn dedup_collision_events(&mut self) {
        self.collision_events.sort_by(|a, b| {
            (a.body_a, a.body_b)
                .cmp(&(b.body_a, b.body_b))
                .then_with(|| b.contact.penetration.total_cmp(&a.contact.penetration))
        });
        self.collision_events
            .dedup_by(|a, b| a.body_a == b.body_a && a.body_b == b.body_b);
    }

    fn resolve_contacts(&mut self) {
        for _ in 0..self.config.velocity_iterations.max(1) {
            for i in 0..self.contacts.len() {
                self.solve_velocity_contact(i);
            }
            for i in 0..self.joints.len() {
                self.solve_velocity_joint(i);
            }
        }
        for _ in 0..self.config.position_iterations.max(1) {
            for i in 0..self.contacts.len() {
                self.solve_position_contact(i);
            }
            for i in 0..self.joints.len() {
                self.solve_position_joint(i);
            }
        }
    }

    fn solve_velocity_contact(&mut self, index: usize) {
        let contact = self.contacts[index].clone();
        let normal = contact.normal;
        let (body_a, body_b) = (contact.body_a, contact.body_b);

        let (vel_a, vel_b, inv_a, inv_b) =
            match (self.bodies.get(body_a), self.bodies.get(body_b)) {
                (Some(a), Some(b)) => (
                    a.velocity,
                    b.velocity,
                    effective_inv_mass(a),
                    effective_inv_mass(b),
                ),
                _ => return,
            };
        let inv_sum = inv_a + inv_b;
        if inv_sum <= 0.0 {
            return;
        }

        let relative = vel_a - vel_b;
        let normal_velocity = relative.dot(&normal);
        if normal_velocity > 0.0 {
            return;
        }

        let j = -(1.0 + contact.restitution) * normal_velocity / inv_sum;
        // `normal_velocity`/`restitution` can still be non-finite through other
        // public fields (a NaN `rotation`, for example); never apply a
        // non-finite impulse.
        if !j.is_finite() || j <= 0.0 {
            return;
        }
        let impulse = normal * j;
        self.apply_solver_impulse(body_a, inv_a, impulse);
        self.apply_solver_impulse(body_b, inv_b, -impulse);

        // Coulomb friction along the contact tangent, clamped by mu * j.
        let tangent_velocity = relative - normal * normal_velocity;
        let tangent_length = tangent_velocity.length();
        if tangent_length > 1.0e-6 {
            let tangent = tangent_velocity / tangent_length;
            let jt = (tangent_length / inv_sum).min(contact.friction.abs() * j);
            if jt > 0.0 {
                let friction_impulse = -tangent * jt;
                self.apply_solver_impulse(body_a, inv_a, friction_impulse);
                self.apply_solver_impulse(body_b, inv_b, -friction_impulse);
            }
        }
    }

    /// Applies a solver impulse only to a body the solver may move.
    ///
    /// `RigidBody::apply_impulse` trusts the raw public `inv_mass` (it rejects
    /// only non-finite values), so a negative one would receive a *reversed*
    /// impulse even though [`effective_inv_mass`] excluded it from `inv_sum`.
    /// Gating on the same effective mass keeps the applied impulse consistent
    /// with the one that was solved.
    fn apply_solver_impulse(&mut self, id: u32, inv_mass: f32, impulse: Vec3) {
        if inv_mass <= 0.0 {
            return;
        }
        if let Some(body) = self.bodies.get_mut(id) {
            body.apply_impulse(impulse);
        }
    }

    fn solve_position_contact(&mut self, index: usize) {
        let (body_a, body_b) = (self.contacts[index].body_a, self.contacts[index].body_b);

        let (inv_a, inv_b) = match (self.bodies.get(body_a), self.bodies.get(body_b)) {
            (Some(a), Some(b)) => (effective_inv_mass(a), effective_inv_mass(b)),
            _ => return,
        };
        let inv_sum = inv_a + inv_b;
        if inv_sum <= 0.0 {
            return;
        }

        // Recompute the contact from the bodies' current positions: applying
        // the stale penetration on every iteration made the total correction
        // linear in the iteration count and ejected bodies past the surface.
        let contact = match (self.bodies.get(body_a), self.bodies.get(body_b)) {
            (Some(a), Some(b)) => collide_bodies(a, b),
            _ => None,
        };
        let Some(contact) = contact else {
            return;
        };

        // Positional correction is applied even when the bodies are already
        // separating: a spawned overlap must still be pushed apart.
        let correction = contact.normal * (contact.penetration - 0.01).max(0.0) * 0.2;
        if inv_a > 0.0 {
            if let Some(a) = self.bodies.get_mut(body_a) {
                a.position += correction * (inv_a / inv_sum);
            }
        }
        if inv_b > 0.0 {
            if let Some(b) = self.bodies.get_mut(body_b) {
                b.position -= correction * (inv_b / inv_sum);
            }
        }
    }

    /// Contacts gathered during the substeps of the last [`step`](Self::step).
    ///
    /// This is a per-step scratch view, not persistent state: [`step`](Self::step)
    /// clears it before returning, so it reads empty from outside the step.
    /// Persistent collision information must be taken from
    /// [`get_collision_events`](Self::get_collision_events) (via the callbacks
    /// registered with [`add_collision_callback`](Self::add_collision_callback)),
    /// which are deduplicated per body pair before they are dispatched.
    pub fn get_contacts(&self) -> &[Contact] {
        &self.contacts
    }

    /// Contacts reported by the last [`step`](Self::step), one per body pair.
    ///
    /// A pair touched by several substeps produces a single event carrying the
    /// deepest contact, so the slice length is the number of distinct pairs
    /// that touched during the frame, not the number of substep contacts.
    /// [`step`](Self::step) clears the slice before returning, so it is only
    /// observable from a registered collision callback.
    pub fn get_collision_events(&self) -> &[CollisionEvent] {
        &self.collision_events
    }

    pub fn body_count(&self) -> usize {
        self.bodies.len()
    }
}

/// Unordered identity of a contact pair.
fn ordered_pair(a: u32, b: u32) -> (u32, u32) {
    if a < b {
        (a, b)
    } else {
        (b, a)
    }
}

/// Root of `id`'s union-find set, compressing the path on the way out.
fn find_root(parent: &mut HashMap<u32, u32>, id: u32) -> u32 {
    let mut root = id;
    while let Some(&next) = parent.get(&root) {
        if next == root {
            break;
        }
        root = next;
    }
    let mut current = id;
    while current != root {
        let next = parent[&current];
        parent.insert(current, root);
        current = next;
    }
    root
}

/// Merges two sets, always keeping the smaller id as root so the islands do
/// not depend on the order contacts are visited.
fn union_ids(parent: &mut HashMap<u32, u32>, a: u32, b: u32) {
    let root_a = find_root(parent, a);
    let root_b = find_root(parent, b);
    if root_a == root_b {
        return;
    }
    let (root, child) = if root_a < root_b {
        (root_a, root_b)
    } else {
        (root_b, root_a)
    };
    parent.insert(child, root);
}

/// Inverse mass the solver may actually use: kinematic/static and sleeping
/// bodies are immovable regardless of their raw `inv_mass` field, and a
/// non-finite or negative field (it is public) is treated as immovable too so
/// it cannot poison the solver.
pub(crate) fn effective_inv_mass(body: &RigidBody) -> f32 {
    if body.body_type == BodyType::Dynamic
        && !body.is_sleeping
        && body.inv_mass.is_finite()
        && body.inv_mass > 0.0
    {
        body.inv_mass
    } else {
        0.0
    }
}

/// Smallest half-extent of a collider shape, used to bound substep travel.
fn collider_extent(shape: Option<&ColliderShape>) -> Option<f32> {
    match shape? {
        ColliderShape::Sphere(radius) => Some(radius.abs()),
        ColliderShape::Box(half) => Some(half.x.abs().min(half.y.abs()).min(half.z.abs())),
        ColliderShape::Capsule(radius, _) => Some(radius.abs()),
        ColliderShape::Plane(..) => None,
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

/// Restitution the solver may use for a pair.
///
/// `restitution` is a public field, so a non-finite value (or two NaN bodies
/// whose `max` is NaN) can otherwise reach `Contact` and turn the impulse into
/// `1 + inf` / NaN. Non-finite input is treated as perfectly inelastic; values
/// above 1 stay allowed because they are a deliberate energy-adding choice.
fn pair_restitution(a: &RigidBody, b: &RigidBody) -> f32 {
    let value = a.restitution.max(b.restitution);
    if value.is_finite() && value >= 0.0 {
        value
    } else {
        0.0
    }
}

/// Friction the solver may use for a pair (mean of the two bodies).
///
/// Same public-field guard as [`pair_restitution`]: a non-finite mean would
/// silently become a full tangential stop in the solver's `min(..)` clamp
/// instead of a reported value.
fn pair_friction(a: &RigidBody, b: &RigidBody) -> f32 {
    let value = (a.friction + b.friction) * 0.5;
    if value.is_finite() {
        value
    } else {
        0.0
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
    // `Plane` is a public shape and a capsule's support radius depends on a
    // public `rotation`: a NaN normal, a NaN/∞ distance or a NaN transform makes
    // the penetration NaN or ∞, which `<= 0` does not catch and which the
    // position solver would then add to a body's position. A plane that cannot
    // produce a finite depth is no contact at all.
    if !penetration.is_finite() || penetration <= 0.0 {
        return None;
    }

    Some(Contact {
        body_a: plane.id,
        body_b: shape.id,
        point: center - n * signed,
        normal: -n,
        penetration,
        restitution: pair_restitution(plane, shape),
        friction: pair_friction(plane, shape),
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
                restitution: pair_restitution(a, b),
                friction: pair_friction(a, b),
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
        out.sort_by_key(|c| (c.0, c.1));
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
            got.sort_by_key(|c| (c.0, c.1));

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

    fn plane_scene(
        plane_normal: Vec3,
        plane_distance: f32,
        sphere_center: Vec3,
        sphere_radius: f32,
    ) -> PhysicsWorld {
        let mut world = PhysicsWorld::new(PhysicsConfig::default());
        let plane = world.create_body(BodyType::Static);
        world.get_body_mut(plane).unwrap().collider_shape =
            Some(ColliderShape::Plane(plane_normal, plane_distance));
        let sphere = world.create_body(BodyType::Dynamic);
        {
            let body = world.get_body_mut(sphere).unwrap();
            body.collider_shape = Some(ColliderShape::Sphere(sphere_radius));
            body.position = sphere_center;
            body.gravity_scale = 0.0;
        }
        world
    }

    #[test]
    fn plane_broadphase_pairs_far_from_the_plane_origin() {
        let scenes = [
            // Fully below the plane.
            (Vec3::UP, 0.0, Vec3::new(0.0, -5.0, 0.0), 0.5),
            // Far outside the old fake 2000-wide slab.
            (Vec3::UP, 0.0, Vec3::new(2000.0, -0.5, 0.0), 1.0),
            // Tilted plane, far along the plane and at y = 100.
            (Vec3::new(1.0, 0.0, 0.0), 0.0, Vec3::new(-0.5, 100.0, 0.0), 1.0),
            (Vec3::new(1.0, 0.0, 0.0), 0.0, Vec3::new(-0.5, 5000.0, 5000.0), 1.0),
        ];
        for (normal, distance, center, radius) in scenes {
            let mut world = plane_scene(normal, distance, center, radius);
            world.broad_phase();
            world.narrow_phase();
            assert!(
                !world.contacts.is_empty(),
                "plane contact missed for {normal:?} at {center:?}"
            );
        }
    }

    #[test]
    fn static_body_with_mass_is_not_moved() {
        let mut world = PhysicsWorld::new(PhysicsConfig::default());
        let fixed = world.create_body(BodyType::Static);
        {
            let body = world.get_body_mut(fixed).unwrap();
            body.collider_shape = Some(ColliderShape::Sphere(1.0));
            body.set_mass(1.0);
        }
        let moving = world.create_body(BodyType::Dynamic);
        {
            let body = world.get_body_mut(moving).unwrap();
            body.collider_shape = Some(ColliderShape::Sphere(1.0));
            body.position = Vec3::new(1.5, 0.0, 0.0);
        }

        world.step(1.0 / 60.0);
        assert_eq!(
            world.get_body(fixed).unwrap().position,
            Vec3::ZERO,
            "static body must never be moved by the solver"
        );
    }

    #[test]
    fn sleeping_body_is_not_moved_positionally() {
        let mut world = PhysicsWorld::new(PhysicsConfig::default());
        let plane = world.create_body(BodyType::Static);
        world.get_body_mut(plane).unwrap().collider_shape =
            Some(ColliderShape::Plane(Vec3::UP, 0.0));
        let sphere = world.create_body(BodyType::Dynamic);
        {
            let body = world.get_body_mut(sphere).unwrap();
            body.collider_shape = Some(ColliderShape::Sphere(1.0));
            body.position = Vec3::new(0.0, -0.5, 0.0);
            body.is_sleeping = true;
            body.velocity = Vec3::ZERO;
        }

        world.step(1.0 / 60.0);
        assert_eq!(
            world.get_body(sphere).unwrap().position,
            Vec3::new(0.0, -0.5, 0.0)
        );
        assert!(world.get_body(sphere).unwrap().is_sleeping);
    }

    #[test]
    fn separating_overlap_is_still_depenetrated() {
        let mut world = PhysicsWorld::new(PhysicsConfig::default());
        let plane = world.create_body(BodyType::Static);
        world.get_body_mut(plane).unwrap().collider_shape =
            Some(ColliderShape::Plane(Vec3::UP, 0.0));
        let sphere = world.create_body(BodyType::Dynamic);
        {
            let body = world.get_body_mut(sphere).unwrap();
            body.collider_shape = Some(ColliderShape::Sphere(1.0));
            body.position = Vec3::new(0.0, 0.1, 0.0);
            body.velocity = Vec3::new(0.0, 2.0, 0.0);
            body.gravity_scale = 0.0;
        }

        for _ in 0..3 {
            world.step(1.0 / 60.0);
        }
        assert!(
            world.get_body(sphere).unwrap().position.y > 0.5,
            "separating penetrator must still be pushed out"
        );
    }

    #[test]
    fn fast_body_does_not_tunnel_through_wall() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::Arc;

        let hits = Arc::new(AtomicUsize::new(0));
        let counter = hits.clone();
        let mut world = PhysicsWorld::new(PhysicsConfig::default());
        world.add_collision_callback(move |_| {
            counter.fetch_add(1, Ordering::Relaxed);
        });

        let wall = world.create_body(BodyType::Static);
        {
            let body = world.get_body_mut(wall).unwrap();
            body.collider_shape = Some(ColliderShape::Box(Vec3::new(0.05, 5.0, 5.0)));
            body.position = Vec3::new(5.0, 0.0, 0.0);
        }
        let sphere = world.create_body(BodyType::Dynamic);
        {
            let body = world.get_body_mut(sphere).unwrap();
            body.collider_shape = Some(ColliderShape::Sphere(0.1));
            body.position = Vec3::ZERO;
            body.velocity = Vec3::new(600.0, 0.0, 0.0);
            body.gravity_scale = 0.0;
        }

        world.step(1.0 / 60.0);

        assert!(hits.load(Ordering::Relaxed) > 0, "no collision detected");
        assert!(
            world.get_body(sphere).unwrap().position.x < 6.0,
            "sphere tunnelled through the wall"
        );
    }

    #[test]
    fn friction_slows_tangential_motion() {
        let mut world = PhysicsWorld::new(PhysicsConfig::default());
        let plane = world.create_body(BodyType::Static);
        {
            let body = world.get_body_mut(plane).unwrap();
            body.collider_shape = Some(ColliderShape::Plane(Vec3::UP, 0.0));
            body.friction = 1.0;
        }
        let sphere = world.create_body(BodyType::Dynamic);
        {
            let body = world.get_body_mut(sphere).unwrap();
            body.collider_shape = Some(ColliderShape::Sphere(1.0));
            body.position = Vec3::new(0.0, 0.5, 0.0);
            body.velocity = Vec3::new(10.0, -5.0, 0.0);
            body.friction = 1.0;
            body.gravity_scale = 0.0;
        }

        world.step(1.0 / 60.0);
        let vx = world.get_body(sphere).unwrap().velocity.x;
        assert!(vx < 6.0, "friction should slow the sphere, vx = {vx}");
    }

    #[test]
    fn iteration_counts_drive_resolution() {
        let build = |position_iterations: usize| {
            let mut world = PhysicsWorld::new(PhysicsConfig::default());
            world.config.position_iterations = position_iterations;
            let plane = world.create_body(BodyType::Static);
            world.get_body_mut(plane).unwrap().collider_shape =
                Some(ColliderShape::Plane(Vec3::UP, 0.0));
            let sphere = world.create_body(BodyType::Dynamic);
            {
                let body = world.get_body_mut(sphere).unwrap();
                body.collider_shape = Some(ColliderShape::Sphere(1.0));
                body.position = Vec3::new(0.0, 0.1, 0.0);
                body.velocity = Vec3::new(0.0, -5.0, 0.0);
                body.gravity_scale = 0.0;
            }
            (world, sphere)
        };

        let (mut one, one_sphere) = build(1);
        let (mut three, three_sphere) = build(3);
        one.step(1.0 / 60.0);
        three.step(1.0 / 60.0);
        let one_y = one.get_body(one_sphere).unwrap().position.y;
        let three_y = three.get_body(three_sphere).unwrap().position.y;
        assert!(three_y > one_y, "one={one_y} three={three_y}");
    }

    #[test]
    fn step_ignores_invalid_dt_and_time_step() {
        let mut world = PhysicsWorld::new(PhysicsConfig::default());
        let body = world.create_body(BodyType::Dynamic);
        {
            let b = world.get_body_mut(body).unwrap();
            b.position = Vec3::new(0.0, 10.0, 0.0);
            b.velocity = Vec3::new(1.0, 0.0, 0.0);
        }

        for dt in [
            f32::INFINITY,
            f32::NEG_INFINITY,
            f32::NAN,
            0.0,
            -1.0,
        ] {
            world.step(dt);
        }
        assert_eq!(
            world.get_body(body).unwrap().position,
            Vec3::new(0.0, 10.0, 0.0)
        );

        // A zero time_step falls back to 1/60 instead of dividing by zero.
        world.config.time_step = 0.0;
        world.step(1.0 / 60.0);
        assert!(world.get_body(body).unwrap().position.y < 10.0);
    }

    #[test]
    fn contact_order_is_deterministic() {
        let mut orders = Vec::new();
        for _ in 0..20 {
            let mut world = random_scene(42, 20);
            world.broad_phase();
            world.narrow_phase();
            orders.push(
                world
                    .contacts
                    .iter()
                    .map(|c| (c.body_a, c.body_b))
                    .collect::<Vec<_>>(),
            );
        }
        for pair in orders.windows(2) {
            assert_eq!(pair[0], pair[1]);
        }
    }

    #[test]
    #[should_panic(expected = "max_bodies")]
    fn max_bodies_is_enforced() {
        let mut world = PhysicsWorld::new(PhysicsConfig::default());
        world.config.max_bodies = 1;
        world.create_body(BodyType::Dynamic);
        world.create_body(BodyType::Dynamic);
    }

    /// qa-foundations L1, physics-adjacent: the u32 body-id counter must not
    /// wrap in release and silently overwrite a live body's slot entry.
    #[test]
    #[should_panic(expected = "id space exhausted")]
    fn body_id_exhaustion_panics_instead_of_wrapping() {
        let mut world = PhysicsWorld::new(PhysicsConfig::default());
        world.create_body(BodyType::Dynamic);
        world.next_body_id = u32::MAX;
        world.create_body(BodyType::Dynamic);
    }

    /// V2-08: planes must only be paired with bodies they can actually touch.
    #[test]
    fn plane_broadphase_only_pairs_touching_bodies() {
        let mut world = PhysicsWorld::new(PhysicsConfig::default());
        let plane = world.create_body(BodyType::Static);
        world.get_body_mut(plane).unwrap().collider_shape =
            Some(ColliderShape::Plane(Vec3::UP, 0.0));

        let far = world.create_body(BodyType::Dynamic);
        {
            let body = world.get_body_mut(far).unwrap();
            body.collider_shape = Some(ColliderShape::Sphere(1.0));
            body.position = Vec3::new(0.0, 100.0, 0.0);
        }
        let near = world.create_body(BodyType::Dynamic);
        {
            let body = world.get_body_mut(near).unwrap();
            body.collider_shape = Some(ColliderShape::Sphere(1.0));
            body.position = Vec3::new(0.0, 0.5, 0.0);
        }

        world.broad_phase();
        assert_eq!(world.candidate_pairs, vec![(plane, near)]);

        // A large crowd of far bodies produces no plane pairs at all.
        for i in 0..100 {
            let id = world.create_body(BodyType::Dynamic);
            let body = world.get_body_mut(id).unwrap();
            body.collider_shape = Some(ColliderShape::Sphere(0.5));
            body.position = Vec3::new(500.0 + i as f32 * 10.0, 100.0, 500.0);
        }
        world.broad_phase();
        assert!(
            world
                .candidate_pairs
                .iter()
                .filter(|&&(a, b)| a == plane || b == plane)
                .all(|&pair| pair == (plane, near)),
            "unexpected plane pairs: {:?}",
            world.candidate_pairs
        );
        assert!(far != near);
    }

    /// V2-09: repeated position iterations used to re-apply the stale
    /// penetration and eject the body. They must converge instead.
    #[test]
    fn position_iterations_converge_without_overshoot() {
        let mut world = PhysicsWorld::new(PhysicsConfig::default());
        world.config.position_iterations = 20;
        let plane = world.create_body(BodyType::Static);
        world.get_body_mut(plane).unwrap().collider_shape =
            Some(ColliderShape::Plane(Vec3::UP, 0.0));
        let sphere = world.create_body(BodyType::Dynamic);
        {
            let body = world.get_body_mut(sphere).unwrap();
            body.collider_shape = Some(ColliderShape::Sphere(1.0));
            body.position = Vec3::new(0.0, 0.1, 0.0);
            body.sleep_threshold = 0.0;
            body.gravity_scale = 0.0;
        }

        world.step(1.0 / 60.0);
        let y = world.get_body(sphere).unwrap().position.y;
        assert!(y > 0.9, "did not converge: y = {y}");
        assert!(y < 1.1, "overshot past the surface: y = {y}");
    }

    /// V2-10: a distant tiny collider used to force hundreds of substeps.
    #[test]
    fn distant_tiny_collider_does_not_force_substeps() {
        let mut world = PhysicsWorld::new(PhysicsConfig::default());
        let mover = world.create_body(BodyType::Dynamic);
        {
            let body = world.get_body_mut(mover).unwrap();
            body.collider_shape = Some(ColliderShape::Sphere(0.5));
            body.velocity = Vec3::new(10.0, 0.0, 0.0);
        }
        let tiny = world.create_body(BodyType::Static);
        {
            let body = world.get_body_mut(tiny).unwrap();
            body.collider_shape = Some(ColliderShape::Sphere(0.001));
            body.position = Vec3::new(10_000.0, 10_000.0, 0.0);
        }

        assert_eq!(world.substep_count(1.0 / 60.0, 1.0 / 60.0), 1);
    }

    /// Builds a ground plane plus a vertical stack of `count` dynamic bodies
    /// (alternating boxes and spheres so both narrowphase paths are used).
    fn stack_scene(count: usize) -> (PhysicsWorld, Vec<u32>) {
        let mut world = PhysicsWorld::new(PhysicsConfig::default());
        let plane = world.create_body(BodyType::Static);
        world.get_body_mut(plane).unwrap().collider_shape =
            Some(ColliderShape::Plane(Vec3::UP, 0.0));
        let mut ids = Vec::new();
        for i in 0..count {
            let id = world.create_body(BodyType::Dynamic);
            let body = world.get_body_mut(id).unwrap();
            body.collider_shape = Some(if i % 2 == 0 {
                ColliderShape::Box(Vec3::new(1.0, 1.0, 1.0))
            } else {
                ColliderShape::Sphere(1.0)
            });
            body.position = Vec3::new(0.0, 1.0 + 2.0 * i as f32, 0.0);
            ids.push(id);
        }
        (world, ids)
    }

    fn sleeping_flags(world: &PhysicsWorld, ids: &[u32]) -> Vec<bool> {
        ids.iter()
            .map(|&id| world.get_body(id).unwrap().is_sleeping)
            .collect()
    }

    /// Island sleep (a): a 3-body stack sleeps as one island. No member may
    /// sleep while another is still settling, and all three must eventually
    /// sleep in the same step.
    #[test]
    fn stack_sleeps_as_one_island() {
        let (mut world, ids) = stack_scene(3);
        let mut slept_at = None;
        for step in 0..600 {
            world.step(1.0 / 60.0);
            let flags = sleeping_flags(&world, &ids);
            if flags.iter().any(|flag| *flag) {
                assert!(
                    flags.iter().all(|flag| *flag),
                    "step {step}: member slept while another was still moving: {flags:?}"
                );
            }
            if flags.iter().all(|flag| *flag) {
                slept_at = Some(step);
                break;
            }
        }
        assert!(
            slept_at.is_some(),
            "the stack never slept: flags {:?}",
            sleeping_flags(&world, &ids)
        );

        // Sleeping bodies stay put and stay asleep while nothing touches them.
        let before: Vec<Vec3> = ids
            .iter()
            .map(|&id| world.get_body(id).unwrap().position)
            .collect();
        for _ in 0..60 {
            world.step(1.0 / 60.0);
        }
        for (index, &id) in ids.iter().enumerate() {
            let body = world.get_body(id).unwrap();
            assert!(body.is_sleeping, "stack member {index} woke on its own");
            assert_eq!(body.position, before[index], "sleeping member {index} moved");
        }
    }

    /// Island sleep (b): nudging the bottom body wakes the whole stack, and
    /// the island settles again together.
    #[test]
    fn nudging_the_bottom_wakes_the_whole_stack() {
        let (mut world, ids) = stack_scene(3);
        for _ in 0..600 {
            world.step(1.0 / 60.0);
            if sleeping_flags(&world, &ids).iter().all(|flag| *flag) {
                break;
            }
        }
        assert!(
            sleeping_flags(&world, &ids).iter().all(|flag| *flag),
            "stack never slept before the nudge"
        );
        let bottom_before = world.get_body(ids[0]).unwrap().position;

        world
            .get_body_mut(ids[0])
            .unwrap()
            .apply_impulse(Vec3::new(1.0, 0.0, 0.0));
        world.step(1.0 / 60.0);
        let flags = sleeping_flags(&world, &ids);
        assert!(
            flags.iter().all(|flag| !*flag),
            "nudge did not wake the whole island: {flags:?}"
        );

        let mut reslept = false;
        for step in 0..900 {
            world.step(1.0 / 60.0);
            let flags = sleeping_flags(&world, &ids);
            if flags.iter().any(|flag| *flag) {
                assert!(
                    flags.iter().all(|flag| *flag),
                    "resettle step {step}: partial sleep {flags:?}"
                );
            }
            if flags.iter().all(|flag| *flag) {
                reslept = true;
                break;
            }
        }
        assert!(reslept, "nudged stack never settled again");
        assert!(
            world.get_body(ids[0]).unwrap().position != bottom_before,
            "the nudge did not move the bottom body"
        );
    }

    /// Island sleep (c): a body with no support never sleeps, even at the
    /// apex of a throw where its speed is briefly below the threshold.
    #[test]
    fn free_falling_body_never_sleeps() {
        let mut world = PhysicsWorld::new(PhysicsConfig::default());
        let ball = world.create_body(BodyType::Dynamic);
        {
            let body = world.get_body_mut(ball).unwrap();
            body.collider_shape = Some(ColliderShape::Sphere(1.0));
            body.position = Vec3::new(0.0, 100.0, 0.0);
            body.velocity = Vec3::new(0.0, 20.0, 0.0);
        }

        let mut min_speed = f32::INFINITY;
        let mut highest = 100.0f32;
        for step in 0..360 {
            world.step(1.0 / 60.0);
            let body = world.get_body(ball).unwrap();
            min_speed = min_speed.min(body.velocity.length());
            highest = highest.max(body.position.y);
            assert!(
                !body.is_sleeping,
                "free-falling body slept at step {step} (y = {})",
                body.position.y
            );
        }
        assert!(
            min_speed < 0.1,
            "the test never crossed the sleep threshold: min speed {min_speed}"
        );
        assert!(highest > 110.0, "the body never rose: apex {highest}");
        assert!(
            world.get_body(ball).unwrap().position.y < 100.0,
            "the body should have fallen back below its start"
        );
    }

    /// Island sleep (d): the island decision is a set operation, so permuting
    /// the contact order must not change which bodies sleep (or which wake).
    #[test]
    fn island_sleep_decision_is_independent_of_contact_order() {
        fn contact(a: u32, b: u32) -> Contact {
            Contact {
                body_a: a,
                body_b: b,
                point: Vec3::ZERO,
                normal: Vec3::UP,
                penetration: 0.01,
                restitution: 0.0,
                friction: 0.5,
            }
        }

        // plane - bottom - middle - top
        let base = [contact(0, 1), contact(1, 2), contact(2, 3)];
        let orders = [
            [0usize, 1, 2],
            [0, 2, 1],
            [1, 0, 2],
            [1, 2, 0],
            [2, 0, 1],
            [2, 1, 0],
        ];

        for order in orders {
            let mut world = PhysicsWorld::new(PhysicsConfig::default());
            let plane = world.create_body(BodyType::Static);
            let ids: Vec<u32> = (0..3)
                .map(|_| world.create_body(BodyType::Dynamic))
                .collect();
            assert_eq!((plane, ids[0], ids[1], ids[2]), (0, 1, 2, 3));

            world.contacts = order.iter().map(|&i| base[i].clone()).collect();
            for &id in &ids {
                let body = world.get_body_mut(id).unwrap();
                body.sleep_timer = 1.0;
                body.velocity = Vec3::ZERO;
            }

            world.update_sleep_state(1.0 / 60.0);
            let flags = sleeping_flags(&world, &ids);
            assert!(
                flags.iter().all(|flag| *flag),
                "settled stack did not sleep with contact order {order:?}: {flags:?}"
            );
        }

        // One member still settling keeps the island awake in every order,
        // and a sleeping member is woken when its island moves.
        for order in orders {
            let mut world = PhysicsWorld::new(PhysicsConfig::default());
            world.create_body(BodyType::Static);
            let ids: Vec<u32> = (0..3)
                .map(|_| world.create_body(BodyType::Dynamic))
                .collect();
            world.contacts = order.iter().map(|&i| base[i].clone()).collect();
            for &id in &ids {
                let body = world.get_body_mut(id).unwrap();
                body.sleep_timer = 1.0;
                body.velocity = Vec3::ZERO;
            }
            // Middle is freshly woken and still moving; the other two are asleep.
            for &id in &[ids[0], ids[2]] {
                let body = world.get_body_mut(id).unwrap();
                body.is_sleeping = true;
                body.sleep_timer = 0.0;
                body.velocity = Vec3::ZERO;
            }
            {
                let body = world.get_body_mut(ids[1]).unwrap();
                body.sleep_timer = 0.0;
                body.velocity = Vec3::new(1.0, 0.0, 0.0);
            }

            world.update_sleep_state(1.0 / 60.0);
            let flags = sleeping_flags(&world, &ids);
            assert!(
                flags.iter().all(|flag| !*flag),
                "moving member did not keep the island awake with order {order:?}: {flags:?}"
            );
        }
    }

    /// V2-10: thin geometry actually in a fast body's path still forces
    /// substeps, and the safety cap bounds pathological speeds.
    #[test]
    fn thin_geometry_in_path_forces_substeps() {
        let mut world = PhysicsWorld::new(PhysicsConfig::default());
        let mover = world.create_body(BodyType::Dynamic);
        {
            let body = world.get_body_mut(mover).unwrap();
            body.collider_shape = Some(ColliderShape::Sphere(0.1));
            body.velocity = Vec3::new(10.0, 0.0, 0.0);
        }
        let wall = world.create_body(BodyType::Static);
        {
            let body = world.get_body_mut(wall).unwrap();
            body.collider_shape = Some(ColliderShape::Box(Vec3::new(0.05, 5.0, 5.0)));
            body.position = Vec3::new(0.1, 0.0, 0.0);
        }
        assert!(world.substep_count(1.0 / 60.0, 1.0 / 60.0) >= 4);

        world.get_body_mut(mover).unwrap().velocity = Vec3::new(1.0e30, 0.0, 0.0);
        assert_eq!(
            world.substep_count(1.0 / 60.0, 1.0 / 60.0),
            MAX_SUBSTEPS
        );
    }

    /// V2-10, pinned decision: `MAX_SUBSTEPS` bounds the work done per frame, not
    /// the speed, and past its implied bound contact is not guaranteed.
    ///
    /// The measured answer to "does a too-fast body tunnel, or is it clamped":
    /// **neither, uniformly** — nothing clamps the velocity, and past the budget
    /// the body is sampled only 512 times along its path, so whether it is caught
    /// or passes clean through depends on where those samples land. Against one
    /// 5 cm wall: 4.6 km/s is stopped dead, 9.2 km/s passes through, 20 km/s is
    /// stopped again. So the review's "tunnels at >= 20 km/s" is not a threshold
    /// at all, and the implied bound is a *documented* limit:
    /// `MAX_SUBSTEPS * width / dt`, i.e. `30720 * width` m/s at the default
    /// `1/60` s timestep — 1536 m/s against this wall's 5 cm extent.
    ///
    /// Nothing shipped can reach it. The prologue does not drive `PhysicsWorld`
    /// at all (it moves capsules with its own `collision.rs` at `FIXED_DT`), and
    /// the shipped vehicle sim caps itself at `MAX_LINEAR_SPEED = 100` m/s, so
    /// this stays a library bound plus a pinned answer rather than a code change.
    #[test]
    fn substep_budget_bounds_speed_without_clamping_it() {
        let dt = 1.0 / 60.0;
        // 0.1 m sphere against a 5 cm wall: the interaction width is the thinner
        // of the two extents, so `width = 0.05`.
        let width = 0.05f32;
        let bound = MAX_SUBSTEPS as f32 * width / dt;
        assert!(
            (bound - 1536.0).abs() < 1.0e-3,
            "the implied speed bound moved: {bound} m/s"
        );

        // (final x, substep count, speed after one step) for a mover that starts
        // 2 m short of the wall at `speed` m/s.
        let fire = |speed: f32| -> (f32, usize, f32) {
            let mut world = PhysicsWorld::new(PhysicsConfig::default());
            let mover = world.create_body(BodyType::Dynamic);
            {
                let body = world.get_body_mut(mover).unwrap();
                body.collider_shape = Some(ColliderShape::Sphere(0.1));
                body.position = Vec3::new(-2.0, 0.0, 0.0);
                body.velocity = Vec3::new(speed, 0.0, 0.0);
                body.gravity_scale = 0.0;
            }
            let wall = world.create_body(BodyType::Static);
            {
                let body = world.get_body_mut(wall).unwrap();
                body.collider_shape = Some(ColliderShape::Box(Vec3::new(0.05, 5.0, 5.0)));
                body.position = Vec3::ZERO;
            }
            let substeps = world.substep_count(dt, dt);
            world.step(dt);
            let body = world.get_body(mover).unwrap();
            (body.position.x, substeps, body.velocity.length())
        };

        // At the budget: the count saturates exactly at the cap and the wall still
        // stops the body, leaving it in front of the wall with no speed.
        let (x, substeps, speed) = fire(bound);
        assert_eq!(substeps, MAX_SUBSTEPS, "the bound must land on the cap");
        assert!(x < 0.0, "at the bound the wall must stop the body: x = {x}");
        assert!(speed < 1.0e-3, "a caught body must be stopped: |v| = {speed}");

        // 6x the bound: the count is capped, the velocity is untouched, and the
        // samples are too coarse to catch the wall — the body passes through.
        let (x, substeps, speed) = fire(6.0 * bound);
        assert_eq!(substeps, MAX_SUBSTEPS);
        assert!(
            x > 100.0,
            "beyond the budget the body should pass through: x = {x}"
        );
        assert!(
            speed > 9.0e3,
            "nothing clamps the velocity: |v| = {speed} of {}",
            6.0 * bound
        );

        // And the failure is not monotone: 20 km/s is stopped by the same wall
        // that 9.2 km/s went through, three times faster and still caught.
        let (x, substeps, speed) = fire(20_000.0);
        assert_eq!(substeps, MAX_SUBSTEPS);
        assert!(x < 0.0, "20 km/s must be caught by this wall: x = {x}");
        assert!(speed < 1.0e-3, "a caught body must be stopped: |v| = {speed}");
    }

    /// V2-11: one corner touch across substeps must report one event per pair.
    #[test]
    fn collision_events_are_deduplicated_across_substeps() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::Arc;

        let hits = Arc::new(AtomicUsize::new(0));
        let counter = hits.clone();
        let mut world = PhysicsWorld::new(PhysicsConfig::default());
        world.add_collision_callback(move |_| {
            counter.fetch_add(1, Ordering::Relaxed);
        });
        for normal in [Vec3::UP, Vec3::RIGHT] {
            let plane = world.create_body(BodyType::Static);
            world.get_body_mut(plane).unwrap().collider_shape =
                Some(ColliderShape::Plane(normal, 0.0));
        }
        let sphere = world.create_body(BodyType::Dynamic);
        {
            let body = world.get_body_mut(sphere).unwrap();
            body.collider_shape = Some(ColliderShape::Sphere(1.0));
            // Deeply embedded so every substep sees both plane contacts.
            body.position = Vec3::new(-10.0, -10.0, 0.0);
            body.sleep_threshold = 0.0;
            body.gravity_scale = 0.0;
        }

        // 8 base substeps; before dedup this produced one event per pair per
        // substep (up to 16).
        world.step(8.0 / 60.0);
        let count = hits.load(Ordering::Relaxed);
        assert!(count > 0, "no events at all");
        assert!(count <= 2, "events multiplied by substeps: {count}");
    }

    /// Pins the documented lifetime of the diagnostic slices: contacts and
    /// events are per-step scratch, visible to callbacks, cleared on return.
    #[test]
    fn contact_and_event_slices_are_cleared_when_step_returns() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::Arc;

        let seen = Arc::new(AtomicUsize::new(0));
        let counter = seen.clone();
        let mut world = PhysicsWorld::new(PhysicsConfig::default());
        world.add_collision_callback(move |_| {
            counter.fetch_add(1, Ordering::Relaxed);
        });
        let plane = world.create_body(BodyType::Static);
        world.get_body_mut(plane).unwrap().collider_shape =
            Some(ColliderShape::Plane(Vec3::UP, 0.0));
        let sphere = world.create_body(BodyType::Dynamic);
        {
            let body = world.get_body_mut(sphere).unwrap();
            body.collider_shape = Some(ColliderShape::Sphere(1.0));
            body.position = Vec3::new(0.0, -1.0, 0.0);
            body.sleep_threshold = 0.0;
            body.gravity_scale = 0.0;
        }

        world.step(1.0 / 60.0);
        assert!(
            seen.load(Ordering::Relaxed) > 0,
            "callback saw no event, so the slice check below is vacuous"
        );
        assert!(
            world.get_collision_events().is_empty(),
            "collision events outlived the step"
        );
        assert!(
            world.get_contacts().is_empty(),
            "contacts outlived the step"
        );
    }

    /// V2-12: a sleeping body must wake when an awake body hits it.
    #[test]
    fn sleeping_body_wakes_on_impact() {
        let mut world = PhysicsWorld::new(PhysicsConfig::default());
        let sleeper = world.create_body(BodyType::Dynamic);
        {
            let body = world.get_body_mut(sleeper).unwrap();
            body.collider_shape = Some(ColliderShape::Sphere(1.0));
            body.is_sleeping = true;
            body.velocity = Vec3::ZERO;
        }
        let attacker = world.create_body(BodyType::Dynamic);
        {
            let body = world.get_body_mut(attacker).unwrap();
            body.collider_shape = Some(ColliderShape::Sphere(1.0));
            body.position = Vec3::new(-3.0, 0.0, 0.0);
            body.velocity = Vec3::new(10.0, 0.0, 0.0);
            body.gravity_scale = 0.0;
        }

        for _ in 0..60 {
            world.step(1.0 / 60.0);
        }
        let sleeper = world.get_body(sleeper).unwrap();
        assert!(!sleeper.is_sleeping, "sleeper never woke");
        assert!(
            sleeper.position.x > 0.5,
            "sleeper was an immovable wall: x = {}",
            sleeper.position.x
        );
    }

    /// V2-18: a NaN `inv_mass` (public field) must not poison the solver.
    #[test]
    fn nan_inv_mass_does_not_poison_velocity() {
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
            body.inv_mass = f32::NAN;
        }

        world.step(1.0 / 60.0);
        let velocity = world.get_body(sphere).unwrap().velocity;
        assert!(
            velocity.x.is_finite() && velocity.y.is_finite() && velocity.z.is_finite(),
            "velocity poisoned: {velocity:?}"
        );
    }

    /// V2-18, pinned at the root cause rather than through the downstream
    /// impulse guards: a non-finite or negative public `inv_mass` must make the
    /// body immovable (like a static one), so an ordinary body colliding with it
    /// still resolves. Without `effective_inv_mass`'s guard, `inv_sum` is
    /// NaN/∞/0 and the pair silently goes unsolvable instead.
    #[test]
    fn nan_inv_mass_body_is_immovable_not_unsolvable() {
        for inv_mass in [f32::NAN, f32::INFINITY, -1.0] {
            let mut world = PhysicsWorld::new(PhysicsConfig::default());
            let mover = world.create_body(BodyType::Dynamic);
            {
                let body = world.get_body_mut(mover).unwrap();
                body.collider_shape = Some(ColliderShape::Sphere(1.0));
                body.velocity = Vec3::new(1.0, 0.0, 0.0);
                body.gravity_scale = 0.0;
                body.linear_damping = 0.0;
            }
            let immovable = world.create_body(BodyType::Dynamic);
            {
                let body = world.get_body_mut(immovable).unwrap();
                body.collider_shape = Some(ColliderShape::Sphere(1.0));
                body.position = Vec3::new(1.5, 0.0, 0.0);
                body.inv_mass = inv_mass;
                body.gravity_scale = 0.0;
            }

            world.step(1.0 / 60.0);
            let vx = world.get_body(mover).unwrap().velocity.x;
            assert!(
                vx.abs() < 0.5,
                "inv_mass {inv_mass} left the pair unsolvable: vx = {vx}"
            );
        }
    }

    /// Same public-field bypass as V2-18, but through `restitution` /
    /// `friction`: a non-finite material value used to reach `Contact` and
    /// produce a non-finite impulse (`1 + inf`, or `NaN` from two NaN bodies).
    #[test]
    fn non_finite_restitution_does_not_poison_velocity() {
        for value in [f32::INFINITY, f32::NEG_INFINITY, f32::NAN] {
            let mut world = PhysicsWorld::new(PhysicsConfig::default());
            let plane = world.create_body(BodyType::Static);
            {
                let body = world.get_body_mut(plane).unwrap();
                body.collider_shape = Some(ColliderShape::Plane(Vec3::UP, 0.0));
                body.restitution = value;
                body.friction = value;
            }
            let sphere = world.create_body(BodyType::Dynamic);
            {
                let body = world.get_body_mut(sphere).unwrap();
                body.collider_shape = Some(ColliderShape::Sphere(1.0));
                body.position = Vec3::new(0.0, 0.5, 0.0);
                body.velocity = Vec3::new(0.0, -1.0, 0.0);
                body.restitution = value;
                body.friction = value;
            }

            // The sanitised value is what a callback receives, not just what the
            // solver's impulse guard tolerates.
            let contact = collide_bodies(
                world.get_body(plane).unwrap(),
                world.get_body(sphere).unwrap(),
            )
            .expect("overlapping bodies produce a contact");
            assert_eq!(
                contact.restitution, 0.0,
                "restitution {value} reached Contact"
            );
            assert_eq!(contact.friction, 0.0, "friction {value} reached Contact");

            world.step(1.0 / 60.0);
            let body = world.get_body(sphere).unwrap();
            let velocity = body.velocity;
            assert!(
                velocity.x.is_finite() && velocity.y.is_finite() && velocity.z.is_finite(),
                "restitution {value} poisoned velocity: {velocity:?}"
            );
            assert!(
                body.position.x.is_finite()
                    && body.position.y.is_finite()
                    && body.position.z.is_finite(),
                "restitution {value} poisoned position: {:?}",
                body.position
            );
        }
    }

    /// V2-18 class: `Plane` is a public shape, so a non-finite normal or
    /// distance must be rejected like any other unusable collider instead of
    /// reaching the solver through a NaN/∞ penetration. Infinity is included
    /// because `penetration = support_radius - signed` overflows to it.
    #[test]
    fn non_finite_plane_does_not_poison_body_state() {
        for (normal, distance) in [
            (Vec3::new(f32::NAN, 0.0, 0.0), 0.0),
            (Vec3::new(f32::INFINITY, 0.0, 0.0), 0.0),
            (Vec3::UP, f32::NAN),
            (Vec3::UP, f32::INFINITY),
            (Vec3::UP, f32::NEG_INFINITY),
        ] {
            let mut world = PhysicsWorld::new(PhysicsConfig::default());
            let plane = world.create_body(BodyType::Static);
            world.get_body_mut(plane).unwrap().collider_shape =
                Some(ColliderShape::Plane(normal, distance));
            let sphere = world.create_body(BodyType::Dynamic);
            {
                let body = world.get_body_mut(sphere).unwrap();
                body.collider_shape = Some(ColliderShape::Sphere(1.0));
                body.position = Vec3::new(0.0, 0.5, 0.0);
                body.velocity = Vec3::new(0.0, -1.0, 0.0);
            }

            world.step(1.0 / 60.0);
            let body = world.get_body(sphere).unwrap();
            assert!(
                body.position.x.is_finite()
                    && body.position.y.is_finite()
                    && body.position.z.is_finite(),
                "plane {normal:?}/{distance} poisoned position: {:?}",
                body.position
            );
            assert!(
                body.velocity.x.is_finite()
                    && body.velocity.y.is_finite()
                    && body.velocity.z.is_finite(),
                "plane {normal:?}/{distance} poisoned velocity: {:?}",
                body.velocity
            );
        }
    }

    /// Exhaustive O(n²) reference for the substep decision.
    fn brute_substep_count(world: &PhysicsWorld, dt: f32, time_step: f32) -> usize {
        let base = ((dt / time_step).ceil() as usize).max(1);
        let mut needed = 0usize;
        for mover in world.bodies.iter() {
            if mover.body_type != BodyType::Dynamic || mover.is_sleeping {
                continue;
            }
            let speed = mover.velocity.length();
            if !speed.is_finite() || speed <= 0.0 {
                continue;
            }
            let Some((mover_min, mover_max)) = mover.get_aabb() else {
                continue;
            };
            let displacement = mover.velocity * dt;
            let swept_min = Vec3::new(
                mover_min.x.min(mover_min.x + displacement.x),
                mover_min.y.min(mover_min.y + displacement.y),
                mover_min.z.min(mover_min.z + displacement.z),
            );
            let swept_max = Vec3::new(
                mover_max.x.max(mover_max.x + displacement.x),
                mover_max.y.max(mover_max.y + displacement.y),
                mover_max.z.max(mover_max.z + displacement.z),
            );
            let mover_extent = collider_extent(mover.collider_shape.as_ref());

            let mut smallest: Option<f32> = None;
            for other in world.bodies.iter() {
                if other.id == mover.id {
                    continue;
                }
                let Some((other_min, other_max)) = other.get_aabb() else {
                    continue;
                };
                if !(swept_max.x >= other_min.x
                    && swept_min.x <= other_max.x
                    && swept_max.y >= other_min.y
                    && swept_min.y <= other_max.y
                    && swept_max.z >= other_min.z
                    && swept_min.z <= other_max.z)
                {
                    continue;
                }
                let Some(other_extent) = collider_extent(other.collider_shape.as_ref()) else {
                    continue;
                };
                if !other_extent.is_finite() || other_extent <= 0.0 {
                    continue;
                }
                let width = mover_extent
                    .map(|e| e.min(other_extent))
                    .unwrap_or(other_extent);
                smallest = Some(smallest.map_or(width, |s: f32| s.min(width)));
            }
            if let Some(smallest) = smallest {
                needed = needed.max((speed * dt / smallest).ceil() as usize);
            }
        }
        base.max(needed).clamp(1, MAX_SUBSTEPS)
    }

    /// F11 (qa-wave2-merges): the X-sorted, cached-AABB pre-scan must choose
    /// exactly the same substep count as the exhaustive scan.
    #[test]
    fn substep_prefilter_matches_exhaustive_scan() {
        let mut lcg = Lcg::new(2026);
        let dt = 1.0 / 60.0;
        let time_step = 1.0 / 60.0;
        let mut max_seen = 1;
        for scene in 0..40 {
            let mut world = PhysicsWorld::new(PhysicsConfig::default());
            let count = 1 + (lcg.next_u32() % 40) as usize;
            for i in 0..count {
                let body_type = match i % 5 {
                    0 => BodyType::Static,
                    1 => BodyType::Kinematic,
                    _ => BodyType::Dynamic,
                };
                let id = world.create_body(body_type);
                let body = world.get_body_mut(id).unwrap();
                body.position = Vec3::new(
                    lcg.range(-50.0, 50.0),
                    lcg.range(-5.0, 5.0),
                    lcg.range(-50.0, 50.0),
                );
                body.velocity = Vec3::new(
                    lcg.range(-400.0, 400.0),
                    lcg.range(-50.0, 50.0),
                    lcg.range(-400.0, 400.0),
                );
                body.is_sleeping = i % 7 == 0;
                body.collider_shape = Some(match i % 4 {
                    0 => ColliderShape::Sphere(lcg.range(0.001, 2.0)),
                    1 => ColliderShape::Box(Vec3::new(
                        lcg.range(0.01, 2.0),
                        lcg.range(0.01, 2.0),
                        lcg.range(0.01, 2.0),
                    )),
                    2 => ColliderShape::Capsule(lcg.range(0.01, 1.0), lcg.range(0.01, 1.0)),
                    _ => ColliderShape::Plane(Vec3::UP, lcg.range(-2.0, 2.0)),
                });
            }
            // The distant tiny collider that used to defeat the pre-filter.
            let tiny = world.create_body(BodyType::Static);
            {
                let body = world.get_body_mut(tiny).unwrap();
                body.collider_shape = Some(ColliderShape::Sphere(0.001));
                body.position = Vec3::new(10_000.0, 10_000.0, 10_000.0);
            }
            // A NaN-positioned body must be ignored identically on both paths.
            let poisoned = world.create_body(BodyType::Dynamic);
            {
                let body = world.get_body_mut(poisoned).unwrap();
                body.collider_shape = Some(ColliderShape::Sphere(0.5));
                body.position = Vec3::new(f32::NAN, 0.0, 0.0);
                body.velocity = Vec3::new(1.0, 0.0, 0.0);
            }

            let got = world.substep_count(dt, time_step);
            max_seen = max_seen.max(got);
            assert_eq!(
                got,
                brute_substep_count(&world, dt, time_step),
                "scene {scene}"
            );
        }
        assert!(max_seen > 1, "scenes never exercised adaptive substepping");
    }
}
