//! Ball, hinge, fixed and distance joints, solved by the world's impulse
//! solver, plus a small ragdoll builder.
//!
//! A joint stores its anchors in the bodies' local frames, so it follows them
//! as they move and rotate. The solver runs inside [`PhysicsWorld::step`]:
//! velocity rows are solved with the contact rows for
//! `PhysicsConfig::velocity_iterations`, then positions are corrected for
//! `PhysicsConfig::position_iterations`. Joints are solved in insertion order,
//! after the contacts of the same iteration, so a fixed scene always performs
//! the same sequence of floating-point operations.
//!
//! # Hostile-input policy
//!
//! Every joint is best effort and never poisons a body. One policy covers all
//! four kinds:
//!
//! - Only awake dynamic bodies with a finite, positive `inv_mass` respond, the
//!   same gate contacts use. A joint whose total effective inverse mass is zero
//!   is skipped for that iteration.
//! - A non-finite anchor, axis or intermediate value makes that constraint
//!   inert for the iteration: no impulse and no correction is applied. A hinge
//!   with one usable axis uses it; with none it solves only its point row.
//! - Coincident distance anchors have no direction, so a distance joint does
//!   nothing until the bodies separate; point joints still solve their point
//!   row. A non-finite `rest_distance` is ignored in favour of the current
//!   separation.
//! - Linear and angular impulses are clamped to [`MAX_JOINT_IMPULSE`] and
//!   position corrections to [`MAX_JOINT_CORRECTION`] per iteration. This
//!   bounds huge impulses from huge relative velocities or a near-zero
//!   effective mass; it is a safety cap, not a physical force limit.

use ow_math::{Quat, Vec3};

use crate::body::{BodyType, RigidBody};
use crate::collider::ColliderShape;
use crate::world::{effective_inv_mass, PhysicsWorld};

/// Largest linear or angular impulse a single joint iteration may apply.
pub const MAX_JOINT_IMPULSE: f32 = 1.0e6;

/// Largest position correction a single joint iteration may apply, in metres.
pub const MAX_JOINT_CORRECTION: f32 = 0.5;

/// Fraction of the remaining error corrected per position iteration.
const JOINT_POSITION_FACTOR: f32 = 0.2;

/// Sentinel parent index for a ragdoll root, mirroring the animation skeleton.
pub const NO_PARENT: u16 = u16::MAX;

fn vec3_finite(v: Vec3) -> bool {
    v.x.is_finite() && v.y.is_finite() && v.z.is_finite()
}

fn quat_finite(q: Quat) -> bool {
    q.x.is_finite() && q.y.is_finite() && q.z.is_finite() && q.w.is_finite()
}

fn sanitized_axis(axis: Vec3) -> Option<Vec3> {
    if !vec3_finite(axis) {
        return None;
    }
    let normalized = axis.normalize();
    (normalized.length_squared() > 0.0).then_some(normalized)
}

/// A hinge axis usable by the solver: the mean of the two body axes when both
/// are valid, the valid one otherwise, and `None` when neither is.
fn hinge_axis(axis_a: Vec3, axis_b: Vec3) -> Option<Vec3> {
    match (sanitized_axis(axis_a), sanitized_axis(axis_b)) {
        (Some(a), Some(b)) => {
            let mean = (a + b).normalize();
            Some(if mean.length_squared() > 0.0 { mean } else { a })
        }
        (Some(a), None) => Some(a),
        (None, Some(b)) => Some(b),
        (None, None) => None,
    }
}

/// Any unit vector perpendicular to `v` (which must be finite and non-zero).
fn perpendicular(v: Vec3) -> Vec3 {
    let helper = if v.x.abs() < 0.9 { Vec3::RIGHT } else { Vec3::UP };
    v.cross(helper).normalize()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JointKind {
    /// Point-to-point: the anchors stay coincident, rotation is free.
    Ball,
    /// Point-to-point plus the two body axes stay aligned; twist is free.
    Hinge,
    /// Point-to-point plus a fixed relative orientation.
    Fixed,
    /// The anchors keep `rest_distance`; direction is otherwise free.
    Distance,
}

/// A constraint between two bodies.
///
/// Anchors and axes are in each body's local frame. The joint is only a
/// description: adding it to a [`PhysicsWorld`] is what makes the solver see it.
#[derive(Debug, Clone, Copy)]
pub struct Joint {
    pub body_a: u32,
    pub body_b: u32,
    pub kind: JointKind,
    pub local_anchor_a: Vec3,
    pub local_anchor_b: Vec3,
    pub local_axis_a: Vec3,
    pub local_axis_b: Vec3,
    /// Rest orientation of B in A's frame, used by [`JointKind::Fixed`].
    /// `None` captures the bodies' orientation when the joint is added.
    pub rest_rotation: Option<Quat>,
    /// Rest separation of the anchors, used by [`JointKind::Distance`].
    pub rest_distance: f32,
}

impl Joint {
    fn new(
        body_a: u32,
        body_b: u32,
        kind: JointKind,
        anchor_a: Vec3,
        anchor_b: Vec3,
    ) -> Self {
        Self {
            body_a,
            body_b,
            kind,
            local_anchor_a: anchor_a,
            local_anchor_b: anchor_b,
            local_axis_a: Vec3::UP,
            local_axis_b: Vec3::UP,
            rest_rotation: None,
            rest_distance: 0.0,
        }
    }

    pub fn ball(body_a: u32, body_b: u32, anchor_a: Vec3, anchor_b: Vec3) -> Self {
        Self::new(body_a, body_b, JointKind::Ball, anchor_a, anchor_b)
    }

    pub fn hinge(
        body_a: u32,
        body_b: u32,
        anchor_a: Vec3,
        anchor_b: Vec3,
        axis_a: Vec3,
        axis_b: Vec3,
    ) -> Self {
        let mut joint = Self::new(body_a, body_b, JointKind::Hinge, anchor_a, anchor_b);
        joint.local_axis_a = axis_a;
        joint.local_axis_b = axis_b;
        joint
    }

    pub fn fixed(body_a: u32, body_b: u32, anchor_a: Vec3, anchor_b: Vec3) -> Self {
        Self::new(body_a, body_b, JointKind::Fixed, anchor_a, anchor_b)
    }

    pub fn distance(
        body_a: u32,
        body_b: u32,
        anchor_a: Vec3,
        anchor_b: Vec3,
        rest_distance: f32,
    ) -> Self {
        let mut joint = Self::new(body_a, body_b, JointKind::Distance, anchor_a, anchor_b);
        joint.rest_distance = rest_distance;
        joint
    }

    pub fn with_rest_rotation(mut self, rest_rotation: Quat) -> Self {
        self.rest_rotation = Some(rest_rotation);
        self
    }

    pub fn with_rest_distance(mut self, rest_distance: f32) -> Self {
        self.rest_distance = rest_distance;
        self
    }

    /// True when the joint refers to body `id`.
    pub fn involves(&self, id: u32) -> bool {
        self.body_a == id || self.body_b == id
    }
}

/// One body's state as the joint solver sees it: pose, velocity and the
/// effective inverse mass (zero for static, kinematic, sleeping or poisoned
/// bodies).
#[derive(Debug, Clone, Copy)]
struct AnchorState {
    inv_mass: f32,
    position: Vec3,
    rotation: Quat,
    velocity: Vec3,
    angular_velocity: Vec3,
}

impl AnchorState {
    fn new(body: &RigidBody) -> Self {
        Self {
            inv_mass: effective_inv_mass(body),
            position: body.position,
            rotation: body.rotation,
            velocity: body.velocity,
            angular_velocity: body.angular_velocity,
        }
    }

    fn velocity_at(&self, r: Vec3) -> Vec3 {
        self.velocity + self.angular_velocity.cross(r)
    }
}

type Mat3 = [[f32; 3]; 3];

fn invert_mat3(m: Mat3) -> Option<Mat3> {
    let [a, b, c] = m[0];
    let [d, e, f] = m[1];
    let [g, h, i] = m[2];
    let det = a * (e * i - f * h) - b * (d * i - f * g) + c * (d * h - e * g);
    if !det.is_finite() || det == 0.0 {
        return None;
    }
    let inv_det = 1.0 / det;
    if !inv_det.is_finite() {
        return None;
    }
    Some([
        [
            (e * i - f * h) * inv_det,
            (c * h - b * i) * inv_det,
            (b * f - c * e) * inv_det,
        ],
        [
            (f * g - d * i) * inv_det,
            (a * i - c * g) * inv_det,
            (c * d - a * f) * inv_det,
        ],
        [
            (d * h - e * g) * inv_det,
            (b * g - a * h) * inv_det,
            (a * e - b * d) * inv_det,
        ],
    ])
}

fn mat3_mul_vec(m: Mat3, v: Vec3) -> Vec3 {
    Vec3::new(
        m[0][0] * v.x + m[0][1] * v.y + m[0][2] * v.z,
        m[1][0] * v.x + m[1][1] * v.y + m[1][2] * v.z,
        m[2][0] * v.x + m[2][1] * v.y + m[2][2] * v.z,
    )
}

/// Effective mass of a point constraint at two anchors, including the angular
/// response (`inv_mass` doubles as the scalar inverse inertia, the same
/// convention [`RigidBody::apply_torque`] uses).
fn point_effective_mass(inv_a: f32, inv_b: f32, r_a: Vec3, r_b: Vec3) -> Mat3 {
    let diagonal = inv_a + inv_b + inv_a * r_a.length_squared() + inv_b * r_b.length_squared();
    let mut m = [[0.0; 3]; 3];
    m[0][0] = diagonal;
    m[1][1] = diagonal;
    m[2][2] = diagonal;
    subtract_outer(&mut m, r_a, inv_a);
    subtract_outer(&mut m, r_b, inv_b);
    m
}

fn subtract_outer(m: &mut Mat3, v: Vec3, scale: f32) {
    let components = [v.x, v.y, v.z];
    for (row, values) in m.iter_mut().enumerate() {
        for (column, value) in values.iter_mut().enumerate() {
            *value -= scale * components[row] * components[column];
        }
    }
}

/// One bone of a ragdoll hierarchy: a capsule plus its parent link.
#[derive(Debug, Clone)]
pub struct RagdollBone {
    /// Index of the parent bone in the same slice, or [`NO_PARENT`].
    pub parent: u16,
    /// Joint position where this bone starts, in world space.
    pub head: Vec3,
    /// Bone orientation in world space; the bone runs along local +Y.
    pub rotation: Quat,
    /// Capsule radius.
    pub radius: f32,
    /// Capsule half-height along the bone axis.
    pub half_height: f32,
    /// Mass; non-positive or non-finite falls back to `RagdollConfig::default_mass`.
    pub mass: f32,
}

impl RagdollBone {
    pub fn new(
        parent: u16,
        head: Vec3,
        rotation: Quat,
        radius: f32,
        half_height: f32,
    ) -> Self {
        Self {
            parent,
            head,
            rotation,
            radius,
            half_height,
            mass: 1.0,
        }
    }

    pub fn with_mass(mut self, mass: f32) -> Self {
        self.mass = mass;
        self
    }
}

#[derive(Debug, Clone)]
pub struct RagdollConfig {
    /// Constraint used for every bone-to-parent link.
    pub joint_kind: JointKind,
    pub linear_damping: f32,
    pub angular_damping: f32,
    /// Mass used for bones without a valid positive mass.
    pub default_mass: f32,
}

impl Default for RagdollConfig {
    fn default() -> Self {
        Self {
            joint_kind: JointKind::Ball,
            linear_damping: 0.05,
            angular_damping: 0.05,
            default_mass: 1.0,
        }
    }
}

/// Bodies and joint indices produced by [`PhysicsWorld::build_ragdoll`].
///
/// Joint indices are positional in the world's joint list, so they shift when
/// an earlier joint is removed.
#[derive(Debug, Clone, Default)]
pub struct Ragdoll {
    pub bodies: Vec<u32>,
    pub joints: Vec<usize>,
}

fn positive_or(value: f32, fallback: f32) -> f32 {
    if value.is_finite() && value > 0.0 {
        value
    } else {
        fallback
    }
}

fn finite_magnitude(value: f32) -> f32 {
    if value.is_finite() {
        value.abs()
    } else {
        0.0
    }
}

fn sanitized_damping(value: f32) -> f32 {
    if value.is_finite() {
        value.clamp(0.0, 1.0)
    } else {
        0.0
    }
}

fn sanitized_rotation(rotation: Quat) -> Quat {
    if !quat_finite(rotation) {
        return Quat::IDENTITY;
    }
    let normalized = rotation.normalize();
    if quat_finite(normalized) && normalized.length() > 0.0 {
        normalized
    } else {
        Quat::IDENTITY
    }
}

impl PhysicsWorld {
    /// Adds a joint and returns its index.
    ///
    /// Joints are stored and solved in insertion order; removing one shifts the
    /// indices of the joints after it. A [`JointKind::Fixed`] joint without an
    /// explicit `rest_rotation` captures the bodies' current relative
    /// orientation. A joint may reference bodies that do not exist: the solver
    /// skips it, and [`PhysicsWorld::destroy_body`] removes joints attached to a
    /// destroyed body.
    pub fn add_joint(&mut self, mut joint: Joint) -> usize {
        if joint.kind == JointKind::Fixed && joint.rest_rotation.is_none() {
            if let (Some(a), Some(b)) =
                (self.get_body(joint.body_a), self.get_body(joint.body_b))
            {
                if quat_finite(a.rotation) && quat_finite(b.rotation) {
                    joint.rest_rotation =
                        Some((a.rotation.conjugate() * b.rotation).normalize());
                }
            }
        }
        self.joints.push(joint);
        self.joints.len() - 1
    }

    pub fn remove_joint(&mut self, index: usize) -> Option<Joint> {
        if index < self.joints.len() {
            Some(self.joints.remove(index))
        } else {
            None
        }
    }

    pub fn clear_joints(&mut self) {
        self.joints.clear();
    }

    pub fn joint_count(&self) -> usize {
        self.joints.len()
    }

    pub fn get_joint(&self, index: usize) -> Option<&Joint> {
        self.joints.get(index)
    }

    pub fn joints(&self) -> &[Joint] {
        &self.joints
    }

    /// True when a joint directly connects the two bodies. Such pairs are
    /// excluded from collision so a ragdoll's overlapping capsules do not
    /// fight their own joints.
    pub(crate) fn joint_connects(&self, a: u32, b: u32) -> bool {
        self.joints.iter().any(|joint| {
            (joint.body_a == a && joint.body_b == b)
                || (joint.body_a == b && joint.body_b == a)
        })
    }

    pub(crate) fn solve_velocity_joint(&mut self, index: usize) {
        let Some(joint) = self.joints.get(index).copied() else {
            return;
        };
        let (Some(body_a), Some(body_b)) =
            (self.get_body(joint.body_a), self.get_body(joint.body_b))
        else {
            return;
        };
        let state_a = AnchorState::new(body_a);
        let state_b = AnchorState::new(body_b);
        if state_a.inv_mass + state_b.inv_mass <= 0.0 {
            return;
        }

        let r_a = state_a.rotation.rotate_vector(joint.local_anchor_a);
        let r_b = state_b.rotation.rotate_vector(joint.local_anchor_b);
        if !vec3_finite(r_a) || !vec3_finite(r_b) {
            return;
        }
        let anchor_a = state_a.position + r_a;
        let anchor_b = state_b.position + r_b;
        if !vec3_finite(anchor_a) || !vec3_finite(anchor_b) {
            return;
        }

        match joint.kind {
            JointKind::Distance => {
                let delta = anchor_b - anchor_a;
                let distance = delta.length();
                if !distance.is_finite() || distance <= 0.0 {
                    // Coincident anchors: no direction to solve along.
                    return;
                }
                let axis = delta / distance;
                let relative =
                    state_b.velocity_at(r_b) - state_a.velocity_at(r_a);
                let normal_speed = relative.dot(&axis);
                if !normal_speed.is_finite() {
                    return;
                }
                let r_a_axis = r_a.cross(axis);
                let r_b_axis = r_b.cross(axis);
                let effective = state_a.inv_mass
                    + state_b.inv_mass
                    + state_a.inv_mass * r_a_axis.length_squared()
                    + state_b.inv_mass * r_b_axis.length_squared();
                if !effective.is_finite() || effective <= 0.0 {
                    return;
                }
                let magnitude = (-normal_speed / effective)
                    .clamp(-MAX_JOINT_IMPULSE, MAX_JOINT_IMPULSE);
                let impulse = axis * magnitude;
                if !vec3_finite(impulse) {
                    return;
                }
                self.apply_joint_impulse(joint.body_b, state_b.inv_mass, impulse, r_b);
                self.apply_joint_impulse(joint.body_a, state_a.inv_mass, -impulse, r_a);
            }
            JointKind::Ball | JointKind::Hinge | JointKind::Fixed => {
                let relative =
                    state_b.velocity_at(r_b) - state_a.velocity_at(r_a);
                if !vec3_finite(relative) {
                    return;
                }
                let effective = point_effective_mass(
                    state_a.inv_mass,
                    state_b.inv_mass,
                    r_a,
                    r_b,
                );
                let Some(inverse) = invert_mat3(effective) else {
                    return;
                };
                let impulse = mat3_mul_vec(inverse, -relative)
                    .clamp_length(MAX_JOINT_IMPULSE);
                if !vec3_finite(impulse) {
                    return;
                }
                self.apply_joint_impulse(joint.body_b, state_b.inv_mass, impulse, r_b);
                self.apply_joint_impulse(joint.body_a, state_a.inv_mass, -impulse, r_a);

                let angular_effective = state_a.inv_mass + state_b.inv_mass;
                if !angular_effective.is_finite() || angular_effective <= 0.0 {
                    return;
                }
                let relative_angular = state_b.angular_velocity - state_a.angular_velocity;
                let angular_impulse = match joint.kind {
                    JointKind::Fixed => -relative_angular / angular_effective,
                    JointKind::Hinge => {
                        let Some(axis) = hinge_axis(
                            state_a.rotation.rotate_vector(joint.local_axis_a),
                            state_b.rotation.rotate_vector(joint.local_axis_b),
                        ) else {
                            return;
                        };
                        let perpendicular_velocity =
                            relative_angular - axis * relative_angular.dot(&axis);
                        -perpendicular_velocity / angular_effective
                    }
                    // Ball has no angular row.
                    _ => return,
                }
                .clamp_length(MAX_JOINT_IMPULSE);
                if !vec3_finite(angular_impulse) {
                    return;
                }
                self.apply_joint_angular_impulse(
                    joint.body_b,
                    state_b.inv_mass,
                    angular_impulse,
                );
                self.apply_joint_angular_impulse(
                    joint.body_a,
                    state_a.inv_mass,
                    -angular_impulse,
                );
            }
        }
    }

    pub(crate) fn solve_position_joint(&mut self, index: usize) {
        let Some(joint) = self.joints.get(index).copied() else {
            return;
        };
        let (Some(body_a), Some(body_b)) =
            (self.get_body(joint.body_a), self.get_body(joint.body_b))
        else {
            return;
        };
        let inv_a = effective_inv_mass(body_a);
        let inv_b = effective_inv_mass(body_b);
        let total = inv_a + inv_b;
        if total <= 0.0 {
            return;
        }
        let position_a = body_a.position;
        let position_b = body_b.position;
        let rotation_a = body_a.rotation;
        let rotation_b = body_b.rotation;

        let r_a = rotation_a.rotate_vector(joint.local_anchor_a);
        let r_b = rotation_b.rotate_vector(joint.local_anchor_b);
        if !vec3_finite(r_a) || !vec3_finite(r_b) {
            return;
        }
        let anchor_a = position_a + r_a;
        let anchor_b = position_b + r_b;
        if !vec3_finite(anchor_a) || !vec3_finite(anchor_b) {
            return;
        }

        match joint.kind {
            JointKind::Distance => {
                let delta = anchor_b - anchor_a;
                let distance = delta.length();
                if !distance.is_finite() || distance <= 0.0 {
                    return;
                }
                let axis = delta / distance;
                let rest = if joint.rest_distance.is_finite() {
                    joint.rest_distance.max(0.0)
                } else {
                    distance
                };
                let error = (distance - rest)
                    .clamp(-MAX_JOINT_CORRECTION, MAX_JOINT_CORRECTION);
                let correction = axis * (error * JOINT_POSITION_FACTOR);
                self.translate_body(joint.body_a, correction * (inv_a / total));
                self.translate_body(joint.body_b, -correction * (inv_b / total));
            }
            JointKind::Ball | JointKind::Hinge | JointKind::Fixed => {
                let error =
                    (anchor_b - anchor_a).clamp_length(MAX_JOINT_CORRECTION);
                self.translate_body(
                    joint.body_a,
                    error * (inv_a / total * JOINT_POSITION_FACTOR),
                );
                self.translate_body(
                    joint.body_b,
                    -error * (inv_b / total * JOINT_POSITION_FACTOR),
                );

                let share_a = inv_a / total * JOINT_POSITION_FACTOR;
                let share_b = inv_b / total * JOINT_POSITION_FACTOR;
                match joint.kind {
                    JointKind::Fixed => {
                        let rest = joint.rest_rotation.unwrap_or(Quat::IDENTITY);
                        if !quat_finite(rest)
                            || !quat_finite(rotation_a)
                            || !quat_finite(rotation_b)
                        {
                            return;
                        }
                        let desired_b = (rotation_a * rest).normalize();
                        let current_b = rotation_b.normalize();
                        let error_rotation =
                            (desired_b * current_b.conjugate()).normalize();
                        if !quat_finite(error_rotation) {
                            return;
                        }
                        self.apply_rotation_error(
                            joint.body_a,
                            joint.body_b,
                            error_rotation,
                            share_a,
                            share_b,
                        );
                    }
                    JointKind::Hinge => {
                        let (Some(current), Some(target)) = (
                            sanitized_axis(rotation_b.rotate_vector(joint.local_axis_b)),
                            sanitized_axis(rotation_a.rotate_vector(joint.local_axis_a)),
                        ) else {
                            return;
                        };
                        let cross = current.cross(target);
                        let sin = cross.length();
                        let cos = current.dot(&target).clamp(-1.0, 1.0);
                        let angle = sin.atan2(cos);
                        if !angle.is_finite() || angle.abs() < 1.0e-6 {
                            return;
                        }
                        let axis = if sin > 0.0 {
                            cross / sin
                        } else {
                            perpendicular(current)
                        };
                        if !vec3_finite(axis) {
                            return;
                        }
                        self.apply_rotation_error(
                            joint.body_a,
                            joint.body_b,
                            Quat::from_axis_angle(axis, angle),
                            share_a,
                            share_b,
                        );
                    }
                    _ => {}
                }
            }
        }
    }

    /// Splits one world-space rotation error between the two bodies.
    fn apply_rotation_error(
        &mut self,
        body_a: u32,
        body_b: u32,
        error: Quat,
        share_a: f32,
        share_b: f32,
    ) {
        if !quat_finite(error) {
            return;
        }
        let rotate_b = Quat::IDENTITY.slerp(&error, share_b);
        let rotate_a = Quat::IDENTITY.slerp(&error.conjugate(), share_a);
        self.rotate_body(body_b, rotate_b);
        self.rotate_body(body_a, rotate_a);
    }

    fn apply_joint_impulse(&mut self, id: u32, inv_mass: f32, impulse: Vec3, r: Vec3) {
        if inv_mass <= 0.0 || !vec3_finite(impulse) || !vec3_finite(r) {
            return;
        }
        let Some(body) = self.get_body_mut(id) else {
            return;
        };
        // Re-check the raw public field: `apply_*` would otherwise accept a
        // negative or non-finite value that the effective gate excluded.
        if body.body_type != BodyType::Dynamic
            || body.is_sleeping
            || !body.inv_mass.is_finite()
            || body.inv_mass <= 0.0
        {
            return;
        }
        body.apply_impulse(impulse);
        body.apply_torque(r.cross(impulse));
    }

    fn apply_joint_angular_impulse(&mut self, id: u32, inv_mass: f32, impulse: Vec3) {
        if inv_mass <= 0.0 || !vec3_finite(impulse) {
            return;
        }
        let Some(body) = self.get_body_mut(id) else {
            return;
        };
        if body.body_type != BodyType::Dynamic
            || body.is_sleeping
            || !body.inv_mass.is_finite()
            || body.inv_mass <= 0.0
        {
            return;
        }
        body.apply_torque(impulse);
    }

    fn translate_body(&mut self, id: u32, delta: Vec3) {
        if !vec3_finite(delta) {
            return;
        }
        let Some(body) = self.get_body_mut(id) else {
            return;
        };
        if body.body_type != BodyType::Dynamic
            || body.is_sleeping
            || !vec3_finite(body.position)
        {
            return;
        }
        body.position += delta;
    }

    fn rotate_body(&mut self, id: u32, delta: Quat) {
        if !quat_finite(delta) {
            return;
        }
        let Some(body) = self.get_body_mut(id) else {
            return;
        };
        if body.body_type != BodyType::Dynamic
            || body.is_sleeping
            || !quat_finite(body.rotation)
        {
            return;
        }
        body.rotation = (delta * body.rotation).normalize();
    }

    /// Builds one dynamic capsule body per bone and links every bone to its
    /// parent with `config.joint_kind`.
    ///
    /// A bone's capsule is centred one half-height along its axis from `head`,
    /// so the capsule spans the bone segment. A parent index that is not an
    /// earlier bone (or [`NO_PARENT`]) is ignored, which also makes cyclic
    /// hierarchies impossible. Non-finite heads/rotations are replaced by the
    /// origin/identity, non-finite extents by zero, and an invalid mass by
    /// `config.default_mass`, so hostile input yields a finite ragdoll instead
    /// of a poisoned world.
    pub fn build_ragdoll(&mut self, bones: &[RagdollBone], config: &RagdollConfig) -> Ragdoll {
        let default_mass = positive_or(config.default_mass, 1.0);
        let linear_damping = sanitized_damping(config.linear_damping);
        let angular_damping = sanitized_damping(config.angular_damping);

        let mut bodies = Vec::with_capacity(bones.len());
        let mut heads = Vec::with_capacity(bones.len());
        for bone in bones {
            let rotation = sanitized_rotation(bone.rotation);
            let head = if vec3_finite(bone.head) {
                bone.head
            } else {
                Vec3::ZERO
            };
            let radius = finite_magnitude(bone.radius);
            let half_height = finite_magnitude(bone.half_height);
            let center = head + rotation.rotate_vector(Vec3::UP) * half_height;
            let position = if vec3_finite(center) { center } else { head };

            let id = self.create_body(BodyType::Dynamic);
            if let Some(body) = self.get_body_mut(id) {
                body.position = position;
                body.rotation = rotation;
                body.collider_shape = Some(ColliderShape::Capsule(radius, half_height));
                body.set_mass(positive_or(bone.mass, default_mass));
                body.linear_damping = linear_damping;
                body.angular_damping = angular_damping;
            }
            bodies.push(id);
            heads.push(head);
        }

        let mut joints = Vec::with_capacity(bones.len());
        for (index, bone) in bones.iter().enumerate() {
            if bone.parent == NO_PARENT {
                continue;
            }
            let parent = bone.parent as usize;
            if parent >= index {
                continue;
            }
            let (parent_id, child_id) = (bodies[parent], bodies[index]);
            let (Some(parent_body), Some(child_body)) =
                (self.get_body(parent_id), self.get_body(child_id))
            else {
                continue;
            };
            let parent_rotation = parent_body.rotation;
            let child_rotation = child_body.rotation;
            let parent_position = parent_body.position;
            let child_position = child_body.position;

            let child_head = heads[index];
            let (parent_anchor_world, child_anchor_world) =
                if config.joint_kind == JointKind::Distance {
                    (heads[parent], child_head)
                } else {
                    (child_head, child_head)
                };
            let parent_local = parent_rotation
                .conjugate()
                .rotate_vector(parent_anchor_world - parent_position);
            let child_local = child_rotation
                .conjugate()
                .rotate_vector(child_anchor_world - child_position);
            if !vec3_finite(parent_local) || !vec3_finite(child_local) {
                continue;
            }

            let joint = match config.joint_kind {
                JointKind::Ball => {
                    Joint::ball(parent_id, child_id, parent_local, child_local)
                }
                JointKind::Hinge => Joint::hinge(
                    parent_id,
                    child_id,
                    parent_local,
                    child_local,
                    Vec3::RIGHT,
                    Vec3::RIGHT,
                ),
                JointKind::Fixed => {
                    Joint::fixed(parent_id, child_id, parent_local, child_local)
                }
                JointKind::Distance => {
                    let rest = (child_anchor_world - parent_anchor_world).length();
                    Joint::distance(parent_id, child_id, parent_local, child_local, rest)
                }
            };
            joints.push(self.add_joint(joint));
        }

        Ragdoll { bodies, joints }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::world::PhysicsConfig;

    fn dynamic(world: &mut PhysicsWorld, position: Vec3) -> u32 {
        let id = world.create_body(BodyType::Dynamic);
        if let Some(body) = world.get_body_mut(id) {
            body.position = position;
            body.sleep_threshold = 0.0;
        }
        id
    }

    fn assert_body_finite(world: &PhysicsWorld, id: u32) {
        let Some(body) = world.get_body(id) else {
            panic!("body {id} disappeared");
        };
        for value in [
            body.position.x,
            body.position.y,
            body.position.z,
            body.velocity.x,
            body.velocity.y,
            body.velocity.z,
            body.angular_velocity.x,
            body.angular_velocity.y,
            body.angular_velocity.z,
            body.rotation.x,
            body.rotation.y,
            body.rotation.z,
            body.rotation.w,
        ] {
            assert!(
                value.is_finite(),
                "body {id} has a non-finite component: {body:?}"
            );
        }
    }

    #[test]
    fn hinged_pendulum_stays_on_its_arc() {
        let mut world = PhysicsWorld::new(PhysicsConfig::default());
        let pivot = world.create_body(BodyType::Static);
        let bob = dynamic(&mut world, Vec3::new(2.0, 0.0, 0.0));
        world.add_joint(Joint::hinge(
            pivot,
            bob,
            Vec3::ZERO,
            Vec3::new(-2.0, 0.0, 0.0),
            Vec3::FORWARD,
            Vec3::FORWARD,
        ));

        let mut lowest = f32::MAX;
        for step in 0..600 {
            world.step(1.0 / 60.0);
            assert_body_finite(&world, bob);
            let position = world.get_body(bob).unwrap().position;
            let radius = position.length();
            assert!(
                (radius - 2.0).abs() < 0.02,
                "step {step}: left the arc (radius {radius}, position {position:?})"
            );
            lowest = lowest.min(position.y);
        }
        assert!(lowest < -1.5, "pendulum never swung down: lowest y {lowest}");
    }

    #[test]
    fn fixed_joint_holds_pose_against_gravity() {
        // Static anchor: gravity must not sag or twist the attached body.
        let mut world = PhysicsWorld::new(PhysicsConfig::default());
        let anchor = world.create_body(BodyType::Static);
        let body = dynamic(&mut world, Vec3::new(1.5, 2.0, 0.0));
        world.get_body_mut(body).unwrap().rotation =
            Quat::from_axis_angle(Vec3::FORWARD, 0.7);
        let offset = {
            let b = world.get_body(body).unwrap();
            b.rotation.conjugate().rotate_vector(-b.position)
        };
        world.add_joint(Joint::fixed(anchor, body, Vec3::ZERO, offset));
        let start_position = world.get_body(body).unwrap().position;
        let start_rotation = world.get_body(body).unwrap().rotation;

        for _ in 0..300 {
            world.step(1.0 / 60.0);
        }

        let b = world.get_body(body).unwrap();
        assert!(
            (b.position - start_position).length() < 0.05,
            "fixed joint sagged: {:?} -> {:?}",
            start_position,
            b.position
        );
        assert!(
            (b.rotation.dot(&start_rotation).abs() - 1.0).abs() < 0.02,
            "fixed joint twisted: {:?} -> {:?}",
            start_rotation,
            b.rotation
        );
    }

    #[test]
    fn fixed_joint_keeps_relative_pose_of_two_dynamic_bodies() {
        let mut world = PhysicsWorld::new(PhysicsConfig::default());
        let a = dynamic(&mut world, Vec3::new(0.0, 5.0, 0.0));
        let b = dynamic(&mut world, Vec3::new(1.0, 5.0, 0.0));
        world.get_body_mut(b).unwrap().rotation =
            Quat::from_axis_angle(Vec3::FORWARD, 0.4);
        world.get_body_mut(a).unwrap().angular_velocity = Vec3::new(0.0, 1.5, 0.0);
        let offset = {
            let body = world.get_body(b).unwrap();
            body.rotation
                .conjugate()
                .rotate_vector(world.get_body(a).unwrap().position - body.position)
        };
        world.add_joint(Joint::fixed(a, b, Vec3::ZERO, offset));

        let relative_rotation = {
            let (a, b) = (world.get_body(a).unwrap(), world.get_body(b).unwrap());
            (a.rotation.conjugate() * b.rotation).normalize()
        };

        for _ in 0..300 {
            world.step(1.0 / 60.0);
        }

        let (a_body, b_body) = (world.get_body(a).unwrap(), world.get_body(b).unwrap());
        // The anchor on B is held at A's centre...
        let anchor_world = b_body.position + b_body.rotation.rotate_vector(offset);
        assert!(
            (anchor_world - a_body.position).length() < 0.1,
            "fixed anchor separated: {:?} vs {:?}",
            anchor_world,
            a_body.position
        );
        // ...and B keeps its orientation relative to A.
        let current = (a_body.rotation.conjugate() * b_body.rotation).normalize();
        assert!(
            (current.dot(&relative_rotation).abs() - 1.0).abs() < 0.05,
            "relative rotation drifted: {:?} -> {:?}",
            relative_rotation,
            current
        );
    }

    #[test]
    fn five_capsule_ragdoll_settles_without_nan() {
        let mut world = PhysicsWorld::new(PhysicsConfig::default());
        let plane = world.create_body(BodyType::Static);
        world.get_body_mut(plane).unwrap().collider_shape =
            Some(ColliderShape::Plane(Vec3::UP, 0.0));

        let arm = Quat::from_axis_angle(Vec3::FORWARD, std::f32::consts::FRAC_PI_2);
        let bones = [
            RagdollBone::new(NO_PARENT, Vec3::new(0.0, 2.0, 0.0), Quat::IDENTITY, 0.12, 0.15),
            RagdollBone::new(0, Vec3::new(0.0, 2.3, 0.0), Quat::IDENTITY, 0.12, 0.12),
            RagdollBone::new(1, Vec3::new(0.0, 2.6, 0.0), Quat::IDENTITY, 0.10, 0.10),
            RagdollBone::new(1, Vec3::new(-0.15, 2.45, 0.0), arm, 0.06, 0.12),
            RagdollBone::new(3, Vec3::new(-0.39, 2.45, 0.0), arm, 0.05, 0.10),
        ];
        let ragdoll = world.build_ragdoll(&bones, &RagdollConfig::default());
        assert_eq!(ragdoll.bodies.len(), 5);
        assert_eq!(ragdoll.joints.len(), 4);

        for step in 0..900 {
            world.step(1.0 / 60.0);
            for &id in &ragdoll.bodies {
                assert_body_finite(&world, id);
                let position = world.get_body(id).unwrap().position;
                assert!(
                    position.y > -0.5,
                    "step {step}: ragdoll fell through the ground at {position:?}"
                );
            }
        }

        let final_speed = ragdoll
            .bodies
            .iter()
            .map(|&id| world.get_body(id).unwrap().velocity.length())
            .fold(0.0f32, f32::max);
        assert!(
            final_speed < 0.5,
            "ragdoll never settled: max speed {final_speed}"
        );
    }

    #[test]
    fn ragdoll_builder_rejects_hostile_hierarchies() {
        let mut world = PhysicsWorld::new(PhysicsConfig::default());
        let bones = [
            // Future parent (cycle attempt).
            RagdollBone::new(1, Vec3::new(0.0, 1.0, 0.0), Quat::IDENTITY, 0.1, 0.1),
            RagdollBone::new(0, Vec3::new(0.0, 1.2, 0.0), Quat::IDENTITY, 0.1, 0.1),
            // Out of range parent.
            RagdollBone::new(99, Vec3::new(0.0, 1.4, 0.0), Quat::IDENTITY, 0.1, 0.1),
            // Self parent.
            RagdollBone::new(3, Vec3::new(0.0, 1.6, 0.0), Quat::IDENTITY, 0.1, 0.1),
            // Non-finite transform and mass.
            RagdollBone::new(0, Vec3::new(f32::NAN, 1.8, 0.0), Quat::new(f32::NAN, 0.0, 0.0, 1.0), f32::INFINITY, f32::NAN)
                .with_mass(f32::NAN),
        ];
        let ragdoll = world.build_ragdoll(&bones, &RagdollConfig::default());
        assert_eq!(ragdoll.bodies.len(), bones.len());
        // Only bone 1 (parent 0) and bone 4 (parent 0) are valid links.
        assert_eq!(ragdoll.joints.len(), 2);
        for &id in &ragdoll.bodies {
            assert_body_finite(&world, id);
        }
        for _ in 0..60 {
            world.step(1.0 / 60.0);
        }
        for &id in &ragdoll.bodies {
            assert_body_finite(&world, id);
        }
    }

    #[test]
    fn hostile_joint_input_follows_the_documented_policy() {
        let mut world = PhysicsWorld::new(PhysicsConfig::default());
        let anchor = world.create_body(BodyType::Static);
        let body = world.create_body(BodyType::Dynamic);
        {
            let b = world.get_body_mut(body).unwrap();
            b.position = Vec3::new(1.0, 2.0, 0.0);
            b.velocity = Vec3::new(3.0, 0.0, 0.0);
            b.angular_velocity = Vec3::new(0.0, 0.0, 4.0);
            b.sleep_threshold = 0.0;
            b.gravity_scale = 0.0;
        }

        // Coincident distance anchors: no direction, so the joint is inert.
        let coincident = world.add_joint(Joint::distance(
            body,
            anchor,
            Vec3::new(-1.0, -2.0, 0.0),
            Vec3::ZERO,
            1.0,
        ));
        let velocity_before = world.get_body(body).unwrap().velocity;
        let position_before = world.get_body(body).unwrap().position;
        world.solve_velocity_joint(coincident);
        world.solve_position_joint(coincident);
        assert_eq!(
            world.get_body(body).unwrap().velocity,
            velocity_before,
            "coincident anchors must apply no impulse"
        );
        assert_eq!(
            world.get_body(body).unwrap().position,
            position_before,
            "coincident anchors must apply no correction"
        );

        // Non-finite hinge axis: the point row still runs, the angular row not.
        let hinge = world.add_joint(Joint::hinge(
            body,
            anchor,
            Vec3::ZERO,
            Vec3::ZERO,
            Vec3::new(f32::NAN, 0.0, 0.0),
            Vec3::ZERO,
        ));
        let angular_before = world.get_body(body).unwrap().angular_velocity;
        world.solve_velocity_joint(hinge);
        assert_eq!(
            world.get_body(body).unwrap().angular_velocity,
            angular_before,
            "unusable hinge axes must not produce an angular impulse"
        );
        assert_body_finite(&world, body);

        // Non-finite anchor: the whole joint is inert for the iteration.
        let poisoned = world.add_joint(Joint::ball(
            body,
            anchor,
            Vec3::new(f32::INFINITY, 0.0, 0.0),
            Vec3::ZERO,
        ));
        let velocity_before = world.get_body(body).unwrap().velocity;
        let angular_before = world.get_body(body).unwrap().angular_velocity;
        world.solve_velocity_joint(poisoned);
        world.solve_position_joint(poisoned);
        assert_eq!(world.get_body(body).unwrap().velocity, velocity_before);
        assert_eq!(world.get_body(body).unwrap().angular_velocity, angular_before);

        // Zero effective mass: two immovable bodies stay untouched.
        let other_anchor = world.create_body(BodyType::Static);
        let zero_mass = world.add_joint(Joint::ball(anchor, other_anchor, Vec3::ZERO, Vec3::ZERO));
        world.solve_velocity_joint(zero_mass);
        world.solve_position_joint(zero_mass);
        assert_eq!(world.get_body(anchor).unwrap().position, Vec3::ZERO);
        assert_eq!(world.get_body(other_anchor).unwrap().position, Vec3::ZERO);

        // Huge impulse: the per-iteration clamp bounds the velocity change.
        let mut world = PhysicsWorld::new(PhysicsConfig::default());
        let a = world.create_body(BodyType::Dynamic);
        let b = world.create_body(BodyType::Dynamic);
        {
            let body = world.get_body_mut(b).unwrap();
            body.position = Vec3::new(1.0, 0.0, 0.0);
            body.velocity = Vec3::new(1.0e8, 0.0, 0.0);
        }
        let huge = world.add_joint(Joint::distance(a, b, Vec3::ZERO, Vec3::ZERO, 1.0));
        world.solve_velocity_joint(huge);
        let va = world.get_body(a).unwrap().velocity.x;
        let vb = world.get_body(b).unwrap().velocity.x;
        assert!(
            (va - MAX_JOINT_IMPULSE).abs() < 1.0,
            "clamp on A not applied: {va}"
        );
        assert!(
            (vb - (1.0e8 - MAX_JOINT_IMPULSE)).abs() < 64.0,
            "clamp on B not applied: {vb}"
        );
        for _ in 0..30 {
            world.step(1.0 / 60.0);
        }
        assert_body_finite(&world, a);
        assert_body_finite(&world, b);
    }

    #[test]
    fn joint_connected_bodies_do_not_collide() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::Arc;

        let run = |jointed: bool| {
            let hits = Arc::new(AtomicUsize::new(0));
            let counter = hits.clone();
            let mut world = PhysicsWorld::new(PhysicsConfig::default());
            world.add_collision_callback(move |_| {
                counter.fetch_add(1, Ordering::Relaxed);
            });
            let a = world.create_body(BodyType::Dynamic);
            world.get_body_mut(a).unwrap().collider_shape =
                Some(ColliderShape::Sphere(1.0));
            let b = world.create_body(BodyType::Dynamic);
            {
                let body = world.get_body_mut(b).unwrap();
                body.collider_shape = Some(ColliderShape::Sphere(1.0));
                body.position = Vec3::new(1.5, 0.0, 0.0);
            }
            if jointed {
                world.add_joint(Joint::ball(a, b, Vec3::ZERO, Vec3::ZERO));
            }
            world.step(1.0 / 60.0);
            hits.load(Ordering::Relaxed)
        };

        assert!(run(false) > 0, "the overlapping pair must collide without a joint");
        assert_eq!(run(true), 0, "a joint-connected pair must not collide");
    }

    #[test]
    fn joint_storage_is_positional_and_destroy_body_removes_joints() {
        let mut world = PhysicsWorld::new(PhysicsConfig::default());
        let a = world.create_body(BodyType::Dynamic);
        let b = world.create_body(BodyType::Dynamic);
        let c = world.create_body(BodyType::Dynamic);
        let first = world.add_joint(Joint::ball(a, b, Vec3::ZERO, Vec3::ZERO));
        let second = world.add_joint(Joint::ball(b, c, Vec3::ZERO, Vec3::ZERO));
        assert_eq!(world.joint_count(), 2);
        assert_eq!((first, second), (0, 1));
        assert!(world.get_joint(first).unwrap().involves(a));

        assert!(world.remove_joint(first).is_some());
        assert_eq!(world.joint_count(), 1);
        // The remaining joint shifted down to index 0.
        assert!(world.get_joint(0).unwrap().involves(c));
        assert!(world.remove_joint(1).is_none());

        world.destroy_body(c);
        assert_eq!(world.joint_count(), 0, "destroying a body must drop its joints");
    }

    #[test]
    fn fixed_joint_captures_rest_rotation_when_added() {
        let mut world = PhysicsWorld::new(PhysicsConfig::default());
        let a = world.create_body(BodyType::Dynamic);
        let b = world.create_body(BodyType::Dynamic);
        world.get_body_mut(a).unwrap().rotation =
            Quat::from_axis_angle(Vec3::UP, 0.3);
        world.get_body_mut(b).unwrap().rotation =
            Quat::from_axis_angle(Vec3::RIGHT, -0.8);
        let expected = {
            let (a, b) = (world.get_body(a).unwrap(), world.get_body(b).unwrap());
            (a.rotation.conjugate() * b.rotation).normalize()
        };
        let index = world.add_joint(Joint::fixed(a, b, Vec3::ZERO, Vec3::ZERO));
        let rest = world.get_joint(index).unwrap().rest_rotation.unwrap();
        assert!((rest.dot(&expected).abs() - 1.0).abs() < 1.0e-6);
    }

    #[test]
    fn joint_solving_is_deterministic() {
        fn run() -> Vec<Vec3> {
            let mut world = PhysicsWorld::new(PhysicsConfig::default());
            let pivot = world.create_body(BodyType::Static);
            let bob = world.create_body(BodyType::Dynamic);
            {
                let body = world.get_body_mut(bob).unwrap();
                body.position = Vec3::new(2.0, 0.0, 0.0);
                body.sleep_threshold = 0.0;
            }
            world.add_joint(Joint::hinge(
                pivot,
                bob,
                Vec3::ZERO,
                Vec3::new(-2.0, 0.0, 0.0),
                Vec3::FORWARD,
                Vec3::FORWARD,
            ));
            for _ in 0..120 {
                world.step(1.0 / 60.0);
            }
            let body = world.get_body(bob).unwrap();
            vec![body.position, body.velocity, Vec3::new(
                body.rotation.x,
                body.rotation.y,
                body.rotation.z,
            )]
        }
        assert_eq!(run(), run());
    }
}
