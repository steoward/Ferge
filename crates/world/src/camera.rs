use ow_math::{Mat4, Quat, Vec3};
use ow_physics::AABB;
use std::f32::consts::TAU;

/// Longest frame delta the rig integrates in one step. Hitches and hostile
/// inputs are clamped so the exponential smoothers never extrapolate.
const MAX_FRAME_DT: f32 = 1.0;

fn finite_vec(v: Vec3) -> bool {
    v.x.is_finite() && v.y.is_finite() && v.z.is_finite()
}

fn finite_or(value: f32, fallback: f32) -> f32 {
    if value.is_finite() {
        value
    } else {
        fallback
    }
}

/// Pitch limits are public tuning fields: they may be reversed or non-finite,
/// and `f32::clamp` panics when `min > max`.
fn pitch_bounds(min: f32, max: f32) -> (f32, f32) {
    let lo = finite_or(min, -std::f32::consts::FRAC_PI_2);
    let hi = finite_or(max, std::f32::consts::FRAC_PI_2);
    if lo <= hi {
        (lo, hi)
    } else {
        (hi, lo)
    }
}

/// Camera operation mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CameraMode {
    /// Over-the-shoulder / 3rd person follow for on-foot characters.
    Character,
    /// Trailing behind a vehicle with velocity-dependent lag and FOV stretch.
    Vehicle,
    /// Free inspection orbit.
    FreeOrbit,
}

/// Advanced 3rd-person follow camera with predictive obstacle collision avoidance (RAGE spring-arm).
#[derive(Debug, Clone)]
pub struct OrbitCameraRig {
    pub mode: CameraMode,
    pub target_position: Vec3,
    pub current_position: Vec3,
    pub current_rotation: Quat,
    /// Yaw angle in radians.
    pub yaw: f32,
    /// Pitch angle in radians.
    pub pitch: f32,
    pub min_pitch: f32,
    pub max_pitch: f32,
    /// Desired unobstructed follow distance.
    pub target_distance: f32,
    /// Actual current distance after collision clamping and spring damping.
    pub current_distance: f32,
    pub min_distance: f32,
    pub height_offset: f32,
    pub shoulder_offset: f32,
    /// Damping speed for positional smoothing.
    pub position_damping: f32,
    /// Damping speed for rotational smoothing.
    pub rotation_damping: f32,
    /// Safety sphere radius used when checking obstacle intersections.
    pub collision_radius: f32,
    /// Field of view in degrees.
    pub fov_degrees: f32,
    /// Distance saved on entering vehicle mode, restored when leaving it.
    vehicle_base_distance: f32,
    /// FOV saved on entering vehicle mode, restored when leaving it.
    vehicle_base_fov: f32,
    /// Distance the rig last wrote while in vehicle mode, used on exit to tell
    /// its own value from one the caller tuned in the same frame.
    vehicle_written_distance: f32,
    /// FOV the rig last wrote while in vehicle mode (see above).
    vehicle_written_fov: f32,
    /// Mode seen on the previous update, used to detect mode changes.
    last_mode: CameraMode,
}

impl Default for OrbitCameraRig {
    fn default() -> Self {
        Self::new()
    }
}

impl OrbitCameraRig {
    pub fn new() -> Self {
        Self {
            mode: CameraMode::Character,
            target_position: Vec3::ZERO,
            current_position: Vec3::new(0.0, 2.0, -4.5),
            current_rotation: Quat::IDENTITY,
            yaw: 0.0,
            pitch: 0.2,      // Slight downward angle
            min_pitch: -1.2, // ~ -70 degrees
            max_pitch: 1.4,  // ~ +80 degrees
            target_distance: 4.5,
            current_distance: 4.5,
            min_distance: 0.8,
            height_offset: 1.6, // Character head/shoulder level
            shoulder_offset: 0.3,
            position_damping: 12.0,
            rotation_damping: 10.0,
            collision_radius: 0.25,
            fov_degrees: 65.0,
            vehicle_base_distance: 4.5,
            vehicle_base_fov: 65.0,
            vehicle_written_distance: 4.5,
            vehicle_written_fov: 65.0,
            last_mode: CameraMode::Character,
        }
    }

    /// Handles mouse / right stick look input.
    pub fn rotate(&mut self, delta_yaw: f32, delta_pitch: f32) {
        // Hostile deltas used to stick NaN into yaw/pitch permanently.
        if !delta_yaw.is_finite() || !delta_pitch.is_finite() {
            return;
        }
        let yaw = finite_or(self.yaw, 0.0);
        // Keep yaw bounded: at 1e7 rad an f32 ulp is about 1 rad, so an
        // unbounded accumulator silently loses the look direction.
        //
        // Both operands are wrapped *before* they are added: two individually
        // finite values can still sum to `+∞` (3e38 + 3e38), and
        // `∞.rem_euclid(TAU)` is NaN, which would leave the public `yaw` field
        // non-finite between calls. Each wrapped term is below `TAU`, so the
        // sum cannot overflow.
        self.yaw = (yaw.rem_euclid(TAU) + delta_yaw.rem_euclid(TAU)).rem_euclid(TAU);
        let (lo, hi) = pitch_bounds(self.min_pitch, self.max_pitch);
        self.pitch = (finite_or(self.pitch, 0.0) + delta_pitch).clamp(lo, hi);
    }

    /// Yaw used for math, wrapped to one turn and sanitized.
    fn effective_yaw(&self) -> f32 {
        if self.yaw.is_finite() {
            self.yaw.rem_euclid(TAU)
        } else {
            0.0
        }
    }

    /// Pitch used for math, clamped to the (sanitized) configured limits.
    fn effective_pitch(&self) -> f32 {
        let (lo, hi) = pitch_bounds(self.min_pitch, self.max_pitch);
        finite_or(self.pitch, 0.0).clamp(lo, hi)
    }

    fn effective_min_distance(&self) -> f32 {
        finite_or(self.min_distance, 0.0).max(0.0)
    }

    fn effective_target_distance(&self) -> f32 {
        self.effective_min_distance()
            .max(finite_or(self.target_distance, 0.0))
    }

    fn effective_collision_radius(&self) -> f32 {
        finite_or(self.collision_radius, 0.0).max(0.0)
    }

    /// Computes the look-at pivot point from the target position and offsets.
    ///
    /// The fields are finite-checked individually, but their *sums* are not:
    /// `target_position = (3e38, 3e38, 0)` and `height_offset = 3e38` are both
    /// finite and add to `+∞`. Each sum is therefore re-checked and falls back
    /// to the last finite term instead of propagating an infinite pivot into
    /// the collision ray and the view matrix.
    pub fn compute_pivot(&self) -> Vec3 {
        let target = if finite_vec(self.target_position) {
            self.target_position
        } else {
            Vec3::ZERO
        };
        let lifted = target + Vec3::new(0.0, finite_or(self.height_offset, 0.0), 0.0);
        let base_pivot = if finite_vec(lifted) { lifted } else { target };
        let yaw = self.effective_yaw();
        let right_dir = Vec3::new(yaw.cos(), 0.0, -yaw.sin()).normalize();
        let pivot = base_pivot + right_dir * finite_or(self.shoulder_offset, 0.0);
        if finite_vec(pivot) {
            pivot
        } else {
            base_pivot
        }
    }

    /// Computes the ideal unobstructed camera position based on yaw, pitch, and target distance.
    pub fn compute_ideal_position(&self, pivot: Vec3, distance: f32) -> Vec3 {
        // The pivot is an argument, not a field: sanitise it here instead of
        // trusting every caller (QA-wave5-prologue L-06).
        let pivot = if finite_vec(pivot) { pivot } else { Vec3::ZERO };
        let distance = finite_or(distance, 0.0).max(0.0);
        let pitch = self.effective_pitch();
        let yaw = self.effective_yaw();
        let cos_p = pitch.cos();
        let sin_p = pitch.sin();
        let cos_y = yaw.cos();
        let sin_y = yaw.sin();

        // Direction pointing back toward the camera from the pivot
        let offset_dir = Vec3::new(sin_y * cos_p, sin_p, cos_y * cos_p);

        let position = pivot + offset_dir * distance;
        // Pivot and distance are each finite, but their sum can still overflow
        // f32 when both are near `f32::MAX`.
        if finite_vec(position) {
            position
        } else {
            pivot
        }
    }

    /// Performs raycast obstacle inspection against world bounding boxes to prevent clipping inside walls.
    pub fn resolve_collision_distance(&self, pivot: Vec3, colliders: &[AABB]) -> f32 {
        self.resolve_collision(pivot, colliders).0
    }

    /// Ray-march the spring arm and report `(distance, started_inside)`.
    ///
    /// When the pivot starts inside a collider the returned distance is the
    /// one that leaves every containing box (it may exceed the requested arm
    /// length), so the resolved point is never parked inside geometry.
    fn resolve_collision(&self, pivot: Vec3, colliders: &[AABB]) -> (f32, bool) {
        let min_distance = self.effective_min_distance();
        let target_distance = self.effective_target_distance();

        if !finite_vec(pivot) {
            return (target_distance, false);
        }

        let ideal_pos = self.compute_ideal_position(pivot, target_distance);
        let ray_dir = ideal_pos - pivot;
        let total_dist = ray_dir.length();

        if !total_dist.is_finite() || total_dist < 1e-4 {
            return (target_distance, false);
        }

        let dir_norm = ray_dir.normalize();
        let padding = Vec3::splat(self.effective_collision_radius());
        let mut nearest_hit = target_distance;
        let mut containing_exit = f32::NEG_INFINITY;

        for aabb in colliders {
            if !finite_vec(aabb.min) || !finite_vec(aabb.max) {
                continue;
            }
            let expanded_min = aabb.min - padding;
            let expanded_max = aabb.max + padding;

            if let Some((t_enter, t_exit)) =
                intersect_ray_box_range(pivot, dir_norm, expanded_min, expanded_max)
            {
                if t_enter <= 0.0 {
                    // The pivot is inside this box: remember how far the ray
                    // must travel to leave it.
                    containing_exit = containing_exit.max(t_exit);
                } else if t_enter < nearest_hit {
                    nearest_hit = t_enter;
                }
            }
        }

        if containing_exit.is_finite() {
            // The exit face of the padded box already clears the real geometry
            // by `collision_radius`; the epsilon keeps it strictly outside.
            // Both the epsilon and `max(min_distance)` move the point further
            // along the ray, possibly into a collider that starts after the
            // first escape, so the *adjusted* point is what gets rechecked:
            // walk it forward until it is clear of every box.
            let mut resolved = (containing_exit + 1e-4).max(min_distance);
            for _ in 0..=colliders.len() {
                let probe = pivot + dir_norm * resolved;
                let mut pushed = resolved;
                for aabb in colliders {
                    if !finite_vec(aabb.min) || !finite_vec(aabb.max) {
                        continue;
                    }
                    let expanded_min = aabb.min - padding;
                    let expanded_max = aabb.max + padding;
                    if point_inside_aabb(probe, expanded_min, expanded_max) {
                        if let Some((_, t_exit)) =
                            intersect_ray_box_range(pivot, dir_norm, expanded_min, expanded_max)
                        {
                            if t_exit.is_finite() {
                                pushed = pushed.max(t_exit + 1e-4);
                            }
                        }
                    }
                }
                if pushed <= resolved {
                    break;
                }
                resolved = pushed;
            }
            return (resolved, true);
        }

        (nearest_hit.clamp(min_distance, target_distance), false)
    }

    /// Updates camera positioning, damping, and collision resolution each frame.
    pub fn update(
        &mut self,
        dt: f32,
        target_pos: Vec3,
        target_velocity: Vec3,
        world_colliders: &[AABB],
    ) {
        // Hostile frame deltas used to produce NaN or negative blends in the
        // exponential smoothers, corrupting the rig state permanently.
        let dt = if dt.is_finite() {
            dt.clamp(0.0, MAX_FRAME_DT)
        } else {
            0.0
        };

        if finite_vec(target_pos) {
            self.target_position = target_pos;
        }
        let target_velocity = if finite_vec(target_velocity) {
            target_velocity
        } else {
            Vec3::ZERO
        };

        // Vehicle mode derives distance/FOV from the tuning present on entry
        // and restores it on exit, instead of leaking the last speed's values.
        if self.mode == CameraMode::Vehicle {
            if self.last_mode != CameraMode::Vehicle {
                self.vehicle_base_distance = finite_or(self.target_distance, 4.5);
                self.vehicle_base_fov = finite_or(self.fov_degrees, 65.0);
            }
            let speed_kmh = target_velocity.length() * 3.6;
            let speed_factor = if speed_kmh.is_finite() {
                (speed_kmh / 150.0).clamp(0.0, 1.0)
            } else {
                0.0
            };
            self.target_distance = self.vehicle_base_distance + speed_factor * 3.0; // Distance extends at high speeds
            self.fov_degrees = self.vehicle_base_fov + speed_factor * 15.0; // High-speed FOV rush
            self.vehicle_written_distance = self.target_distance;
            self.vehicle_written_fov = self.fov_degrees;
        } else if self.last_mode == CameraMode::Vehicle {
            // Hand back the pre-vehicle tuning, but only for values the rig
            // still owns: a caller that sets its own `target_distance` or
            // `fov_degrees` in the same frame as the mode change keeps it
            // instead of having it silently overwritten with the stale base.
            if self.target_distance == self.vehicle_written_distance {
                self.target_distance = self.vehicle_base_distance;
            }
            if self.fov_degrees == self.vehicle_written_fov {
                self.fov_degrees = self.vehicle_base_fov;
            }
        }
        self.last_mode = self.mode;

        let pivot = self.compute_pivot();

        // Check for physical obstacles between pivot and camera
        let (clamped_dist, started_inside) = self.resolve_collision(pivot, world_colliders);

        if !self.current_distance.is_finite() {
            self.current_distance = clamped_dist;
        }

        if started_inside {
            // Never spend a smoothing frame inside geometry: place the arm at
            // the distance that clears every containing collider.
            self.current_distance = clamped_dist;
        } else {
            // Exponential smoothing toward the clamped distance
            let dist_speed = if clamped_dist < self.current_distance {
                // Instant snap forward on collision to avoid popping inside geometry
                25.0
            } else {
                // Smooth release back to full distance
                4.0
            };
            let dist_blend = (dist_speed * dt).clamp(0.0, 1.0);
            // The difference of two finite extremes can be infinite, and
            // `inf * 0` is NaN when the blend is zero: fall back to the exact
            // clamped distance instead of poisoning `current_distance`.
            let delta = clamped_dist - self.current_distance;
            let blended = if delta.is_finite() {
                self.current_distance + delta * dist_blend
            } else {
                clamped_dist
            };
            self.current_distance = if blended.is_finite() {
                blended
            } else {
                clamped_dist
            };
            self.current_distance = self.current_distance.clamp(
                self.effective_min_distance(),
                self.effective_target_distance(),
            );
        }

        let ideal_pos = self.compute_ideal_position(pivot, self.current_distance);

        // Smooth camera translation
        let position_damping = finite_or(self.position_damping, 0.0).max(0.0);
        let pos_blend = (position_damping * dt).clamp(0.0, 1.0);
        self.current_position = if started_inside || !finite_vec(self.current_position) {
            // Escaping a collider must not be smoothed through the geometry.
            ideal_pos
        } else {
            self.current_position + (ideal_pos - self.current_position) * pos_blend
        };
        // `ideal - current` can overflow for two finite extremes even with a
        // blend below one; never store a non-finite position.
        if !finite_vec(self.current_position) {
            self.current_position = if finite_vec(ideal_pos) {
                ideal_pos
            } else {
                pivot
            };
        }

        // Compute rotation matching yaw and pitch
        let target_rot = Quat::from_euler(0.0, self.effective_pitch(), self.effective_yaw());
        let rotation_damping = finite_or(self.rotation_damping, 0.0).max(0.0);
        let rot_blend = (rotation_damping * dt).clamp(0.0, 1.0);
        let blended = self.current_rotation.slerp(&target_rot, rot_blend);
        self.current_rotation = if blended.length().is_finite() && blended.length() > 0.0 {
            blended.normalize()
        } else {
            target_rot
        };
    }

    /// Computes the view matrix corresponding to the current camera state.
    pub fn compute_view_matrix(&self) -> Mat4 {
        let pivot = self.compute_pivot();
        let pivot = if finite_vec(pivot) { pivot } else { Vec3::ZERO };
        let eye = if finite_vec(self.current_position) {
            self.current_position
        } else {
            pivot
        };

        // `look_at` normalizes (target - eye): a coincident pair collapses to
        // a degenerate basis, so fall back to a deterministic forward offset.
        // The difference of two finite extremes can also overflow to infinity,
        // which would poison the basis with NaN.
        let forward = pivot - eye;
        if !finite_vec(forward) || forward.length() < 1e-4 {
            return Mat4::look_at(eye, eye + Vec3::FORWARD, Vec3::UP);
        }

        // Looking straight up/down makes `up.cross(forward)` vanish. Instead
        // of switching to a different up vector at a threshold (which popped
        // the view between neighbouring pitches), project UP perpendicular to
        // the view. `look_at` only uses the component of `up` orthogonal to
        // `forward`, so non-pole poses produce the exact same basis as UP, and
        // the result varies continuously as the view approaches the pole.
        let normalized = forward.normalize();
        let projected = Vec3::UP - normalized * normalized.dot(&Vec3::UP);
        let up = if projected.length_squared() > 1.0e-6 {
            projected.normalize()
        } else {
            Vec3::FORWARD
        };
        Mat4::look_at(eye, pivot, up)
    }
}

/// Ray-AABB slab intersection returning `(t_enter, t_exit)` along `dir`.
///
/// `t_enter` is negative when the origin is already inside the box. Parallel
/// rays are handled by slab containment instead of `0 * inf`.
fn intersect_ray_box_range(origin: Vec3, dir: Vec3, min: Vec3, max: Vec3) -> Option<(f32, f32)> {
    let mut tmin = f32::NEG_INFINITY;
    let mut tmax = f32::INFINITY;

    for (o, d, lo, hi) in [
        (origin.x, dir.x, min.x, max.x),
        (origin.y, dir.y, min.y, max.y),
        (origin.z, dir.z, min.z, max.z),
    ] {
        if d.abs() < 1e-6 {
            // Parallel to this slab: miss unless the origin is inside it.
            // This avoids the `0 * inf = NaN` of the reciprocal form.
            if o < lo || o > hi {
                return None;
            }
        } else {
            let inv = 1.0 / d;
            let mut t1 = (lo - o) * inv;
            let mut t2 = (hi - o) * inv;
            if t1 > t2 {
                std::mem::swap(&mut t1, &mut t2);
            }
            tmin = tmin.max(t1);
            tmax = tmax.min(t2);
            if tmin > tmax {
                return None;
            }
        }
    }

    if tmax < 0.0 {
        return None;
    }
    Some((tmin, tmax))
}

fn point_inside_aabb(p: Vec3, min: Vec3, max: Vec3) -> bool {
    p.x >= min.x && p.x <= max.x && p.y >= min.y && p.y <= max.y && p.z >= min.z && p.z <= max.z
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rotate_ignores_non_finite_and_keeps_yaw_bounded() {
        let mut cam = OrbitCameraRig::new();

        cam.rotate(f32::NAN, 0.1);
        assert_eq!(cam.yaw, 0.0, "NaN yaw delta must be ignored");
        cam.rotate(0.1, f32::NAN);
        assert_eq!(cam.pitch, 0.2, "NaN pitch delta must be ignored");

        // At 1e7 rad an f32 step is ~1 rad; wrapping keeps precision.
        cam.rotate(1.0e7, 0.0);
        assert!(cam.yaw >= 0.0 && cam.yaw < TAU, "yaw = {}", cam.yaw);
    }

    #[test]
    fn rotate_handles_reversed_and_non_finite_pitch_limits() {
        let mut cam = OrbitCameraRig::new();
        cam.min_pitch = 1.0;
        cam.max_pitch = -1.0;
        cam.rotate(0.0, 0.5); // f32::clamp would panic with min > max
        assert!((-1.0..=1.0).contains(&cam.pitch), "pitch = {}", cam.pitch);

        cam.min_pitch = f32::NAN;
        cam.max_pitch = f32::NAN;
        cam.rotate(0.0, 2.0);
        assert!(cam.pitch.is_finite());
        assert!(cam.pitch <= std::f32::consts::FRAC_PI_2);
    }

    #[test]
    fn ideal_position_is_finite_for_hostile_orientation() {
        let mut cam = OrbitCameraRig::new();
        cam.yaw = f32::NAN;
        cam.pitch = f32::INFINITY;
        let p = cam.compute_ideal_position(cam.compute_pivot(), f32::NAN);
        assert!(finite_vec(p), "ideal position = {p:?}");
    }

    #[test]
    fn pivot_inside_collider_resolves_outside_the_box() {
        let mut cam = OrbitCameraRig::new();
        cam.height_offset = 0.0;
        cam.shoulder_offset = 0.0;
        cam.target_distance = 6.0;
        cam.min_distance = 0.8;

        let pivot = cam.compute_pivot();
        let collider = AABB::new(Vec3::splat(-2.0), Vec3::splat(2.0));
        let d = cam.resolve_collision_distance(pivot, &[collider]);
        let resolved = cam.compute_ideal_position(pivot, d);

        assert!(d > 0.0, "distance = {d}");
        assert!(
            !point_inside_aabb(resolved, collider.min, collider.max),
            "resolved {resolved:?} must be outside {collider:?}"
        );

        // The rig must also place the camera outside after update, without
        // smoothing through the geometry.
        cam.update(1.0 / 60.0, Vec3::ZERO, Vec3::ZERO, &[collider]);
        assert!(
            !point_inside_aabb(cam.current_position, collider.min, collider.max),
            "camera {:?} must be outside {collider:?}",
            cam.current_position
        );
    }

    #[test]
    fn escape_distance_is_rechecked_after_min_distance_push() {
        let mut cam = OrbitCameraRig::new();
        cam.height_offset = 0.0;
        cam.shoulder_offset = 0.0;
        cam.yaw = 0.0;
        cam.pitch = 0.0;
        cam.target_distance = 20.0;
        cam.min_distance = 10.5;

        // The pivot starts inside `near` (padded exit z = 2.0). `min_distance`
        // pushes the resolved point past it into `far` (padded z = 9.75..11.25),
        // which the old code returned without rechecking.
        let near = AABB::new(Vec3::new(-1.0, -1.0, -1.0), Vec3::new(1.0, 1.0, 1.75));
        let far = AABB::new(Vec3::new(-1.0, -1.0, 10.0), Vec3::new(1.0, 1.0, 11.0));

        let pivot = Vec3::ZERO;
        let d = cam.resolve_collision_distance(pivot, &[near, far]);
        let resolved = cam.compute_ideal_position(pivot, d);
        assert!(d > 11.25, "distance = {d}");
        assert!(
            !point_inside_aabb(resolved, far.min, far.max),
            "resolved {resolved:?} must be outside {far:?}"
        );
        assert!(
            !point_inside_aabb(resolved, near.min, near.max),
            "resolved {resolved:?} must be outside {near:?}"
        );
    }

    #[test]
    fn escape_epsilon_cannot_park_inside_a_touching_collider() {
        let mut cam = OrbitCameraRig::new();
        cam.height_offset = 0.0;
        cam.shoulder_offset = 0.0;
        cam.yaw = 0.0;
        cam.pitch = 0.0;
        cam.target_distance = 10.0;
        cam.min_distance = 0.0;

        // `near`'s padded exit is exactly z = 2.0 and `far` starts at
        // z = 2.00005, so the +1e-4 epsilon (2.0001) lands inside `far`.
        let near = AABB::new(Vec3::new(-1.0, -1.0, -1.0), Vec3::new(1.0, 1.0, 1.75));
        let far = AABB::new(Vec3::new(-1.0, -1.0, 2.25005), Vec3::new(1.0, 1.0, 3.0));

        let d = cam.resolve_collision_distance(Vec3::ZERO, &[near, far]);
        let resolved = cam.compute_ideal_position(Vec3::ZERO, d);
        assert!(
            !point_inside_aabb(resolved, far.min, far.max),
            "resolved {resolved:?} must be outside {far:?}"
        );
    }

    #[test]
    fn pivot_outside_collider_keeps_nearest_hit_behaviour() {
        let mut cam = OrbitCameraRig::new();
        cam.height_offset = 0.0;
        cam.shoulder_offset = 0.0;
        cam.yaw = 0.0;
        cam.pitch = 0.0;
        cam.target_distance = 10.0;
        cam.min_distance = 0.8;

        // Ray from the origin along +z (yaw = pitch = 0).
        let wall = AABB::new(Vec3::new(-5.0, -5.0, 3.0), Vec3::new(5.0, 5.0, 4.0));
        let d = cam.resolve_collision_distance(Vec3::ZERO, &[wall]);
        // Padded entry face: 3.0 - collision_radius (0.25).
        assert!((d - 2.75).abs() < 1e-5, "distance = {d}");
        assert!(d < cam.target_distance);
    }

    #[test]
    fn reversed_distance_limits_and_nan_target_do_not_panic() {
        let mut cam = OrbitCameraRig::new();
        cam.min_distance = 10.0;
        cam.target_distance = 1.0;
        let d = cam.resolve_collision_distance(Vec3::ZERO, &[]);
        assert!(d.is_finite() && d >= 10.0 - 1e-6, "distance = {d}");

        cam.target_distance = f32::NAN;
        let d = cam.resolve_collision_distance(Vec3::ZERO, &[]);
        assert!(d.is_finite(), "distance = {d}");

        // Same inverted limits with a containing collider: the escape distance
        // is combined with min_distance without ever forming an invalid clamp.
        let collider = AABB::new(Vec3::splat(-1.0), Vec3::splat(1.0));
        let d = cam.resolve_collision_distance(Vec3::ZERO, &[collider]);
        assert!(d.is_finite() && d >= 10.0 - 1e-6, "distance = {d}");
    }

    #[test]
    fn non_finite_collider_is_ignored() {
        let mut cam = OrbitCameraRig::new();
        cam.height_offset = 0.0;
        cam.shoulder_offset = 0.0;
        let bad = AABB::new(Vec3::new(f32::NAN, 0.0, 0.0), Vec3::new(1.0, 1.0, 1.0));
        let d = cam.resolve_collision_distance(cam.compute_pivot(), &[bad]);
        assert_eq!(d, cam.target_distance);
    }

    #[test]
    fn ray_box_parallel_to_slab_plane_has_no_nan() {
        // Origin exactly on the min-x plane, ray parallel to x: the reciprocal
        // form produced 0 * inf = NaN and missed the box.
        let hit = intersect_ray_box_range(
            Vec3::new(0.0, 0.5, 0.5),
            Vec3::new(0.0, 0.0, 1.0),
            Vec3::ZERO,
            Vec3::new(1.0, 1.0, 1.0),
        );
        assert!(hit.is_some());
        let (enter, exit) = hit.unwrap();
        assert!(
            enter.is_finite() && exit.is_finite(),
            "enter = {enter}, exit = {exit}"
        );
    }

    #[test]
    fn update_sanitizes_hostile_inputs() {
        let mut cam = OrbitCameraRig::new();
        cam.update(
            f32::NAN,
            Vec3::new(f32::NAN, 0.0, 0.0),
            Vec3::new(f32::NAN, f32::INFINITY, 0.0),
            &[],
        );
        assert!(finite_vec(cam.target_position));
        assert!(finite_vec(cam.current_position));
        assert!(cam.current_distance.is_finite());
        assert!(cam.current_rotation.length().is_finite());

        cam.update(-1.0, Vec3::ZERO, Vec3::ZERO, &[]);
        assert!(finite_vec(cam.current_position));
        assert!(cam.current_distance.is_finite());

        cam.position_damping = f32::NAN;
        cam.rotation_damping = f32::INFINITY;
        cam.update(1.0 / 60.0, Vec3::ZERO, Vec3::ZERO, &[]);
        assert!(finite_vec(cam.current_position));
        assert!(cam.current_rotation.length().is_finite());
    }

    #[test]
    fn vehicle_mode_does_not_leak_distance_or_fov() {
        let mut cam = OrbitCameraRig::new();
        let base_distance = cam.target_distance;
        let base_fov = cam.fov_degrees;

        cam.mode = CameraMode::Vehicle;
        cam.update(1.0 / 60.0, Vec3::ZERO, Vec3::new(0.0, 0.0, 50.0), &[]);
        assert!(cam.target_distance > base_distance);
        assert!(cam.fov_degrees > base_fov);

        cam.mode = CameraMode::Character;
        cam.update(1.0 / 60.0, Vec3::ZERO, Vec3::ZERO, &[]);
        assert_eq!(cam.target_distance, base_distance);
        assert_eq!(cam.fov_degrees, base_fov);
    }

    /// Two finite yaw operands can still overflow: `3e38 + 3e38` is `+∞`, and
    /// `∞.rem_euclid(TAU)` is NaN, which the old single-wrap left in the public
    /// `yaw` field.
    #[test]
    fn rotate_wraps_operands_so_huge_finite_yaw_cannot_overflow() {
        let mut cam = OrbitCameraRig::new();
        cam.yaw = 3.0e38;
        cam.rotate(3.0e38, 0.0);
        assert!(
            cam.yaw.is_finite(),
            "a finite sum must not overflow to NaN: yaw = {}",
            cam.yaw
        );
        assert!((0.0..TAU).contains(&cam.yaw), "yaw = {}", cam.yaw);
    }

    /// The rig hands back pre-vehicle tuning on exit, but it must not clobber a
    /// value the caller tuned in the same frame as the mode change.
    #[test]
    fn vehicle_exit_keeps_tuning_set_in_the_same_frame() {
        let mut cam = OrbitCameraRig::new();
        let base_distance = cam.target_distance;
        let base_fov = cam.fov_degrees;

        cam.mode = CameraMode::Vehicle;
        cam.update(
            1.0 / 60.0,
            Vec3::ZERO,
            Vec3::new(0.0, 0.0, 50.0),
            &[],
        );
        assert_ne!(cam.target_distance, base_distance);
        assert_ne!(cam.fov_degrees, base_fov);

        // Caller leaves vehicle mode and retunes the arm in the same frame.
        // The values must differ from the ones vehicle mode just wrote
        // (7.5 / 80.0 at this speed) so the rig cannot mistake them for its own.
        cam.mode = CameraMode::Character;
        cam.target_distance = 9.0;
        cam.fov_degrees = 92.0;
        cam.update(1.0 / 60.0, Vec3::ZERO, Vec3::ZERO, &[]);
        assert_eq!(
            cam.target_distance, 9.0,
            "manual tuning set on the exit frame must survive"
        );
        assert_eq!(cam.fov_degrees, 92.0, "manual FOV must survive");

        // An untouched exit still restores the pre-vehicle values.
        cam.mode = CameraMode::Vehicle;
        cam.update(
            1.0 / 60.0,
            Vec3::ZERO,
            Vec3::new(0.0, 0.0, 50.0),
            &[],
        );
        cam.mode = CameraMode::Character;
        cam.update(1.0 / 60.0, Vec3::ZERO, Vec3::ZERO, &[]);
        assert_eq!(cam.target_distance, 9.0);
        assert_eq!(cam.fov_degrees, 92.0);
    }

    /// Each offset is finite on its own, yet `target + height` and
    /// `base + shoulder` can each sum to `+∞`; the pivot must stay finite.
    #[test]
    fn compute_pivot_rejects_overflowing_offset_sums() {
        let mut cam = OrbitCameraRig::new();
        cam.target_position = Vec3::new(3.0e38, 3.0e38, 0.0);
        cam.height_offset = 3.0e38;
        cam.shoulder_offset = 3.0e38;
        let pivot = cam.compute_pivot();
        assert!(finite_vec(pivot), "pivot = {pivot:?}");

        // The same fields with a normal target still track exactly.
        cam.target_position = Vec3::new(10.0, 0.0, -4.0);
        cam.height_offset = 1.6;
        cam.shoulder_offset = 0.0;
        assert_eq!(cam.compute_pivot(), Vec3::new(10.0, 1.6, -4.0));
    }

    #[test]
    fn view_matrix_is_finite_for_degenerate_poses() {
        let mut cam = OrbitCameraRig::new();
        cam.target_position = Vec3::ZERO;
        cam.height_offset = 0.0;
        cam.shoulder_offset = 0.0;

        // Coincident eye and pivot used to collapse the look-at basis.
        cam.current_position = cam.compute_pivot();
        let view = cam.compute_view_matrix();
        assert!(view.m.iter().all(|v| v.is_finite()));
        assert_eq!(view.m[15], 1.0);

        // Looking exactly at the pole makes `up.cross(forward)` vanish.
        cam.max_pitch = std::f32::consts::FRAC_PI_2;
        cam.pitch = std::f32::consts::FRAC_PI_2;
        cam.current_position = Vec3::new(0.0, -1.0, 0.0);
        let view = cam.compute_view_matrix();
        assert!(view.m.iter().all(|v| v.is_finite()));
    }

    /// The up vector used to switch from `UP` to `FORWARD` at
    /// `|forward·UP| > 0.999`, so two neighbouring pitches produced unrelated
    /// view bases (a visible pop). Projecting `UP` perpendicular to the view
    /// keeps it continuous; this compares poses straddling the old threshold.
    #[test]
    fn up_vector_does_not_pop_near_the_pole() {
        let mut cam = OrbitCameraRig::new();
        cam.target_position = Vec3::ZERO;
        cam.height_offset = 0.0;
        cam.shoulder_offset = 0.0;
        let view = |tilt: f32| {
            let forward = Vec3::new(tilt, 1.0, 0.0).normalize();
            let mut probe = cam.clone();
            probe.current_position = probe.compute_pivot() - forward * 5.0;
            probe.compute_view_matrix()
        };
        // |forward·UP| is 0.9992 at tilt 0.04 (old code: FORWARD) and 0.99875
        // at 0.05 (old code: UP).
        let a = view(0.04);
        let b = view(0.05);
        let max_diff = a
            .m
            .iter()
            .zip(b.m.iter())
            .map(|(x, y)| (x - y).abs())
            .fold(0.0f32, f32::max);
        assert!(
            max_diff < 0.05,
            "view basis popped between neighbouring pitches: {max_diff}"
        );
    }

    /// Finite fields can still overflow their f32 combination: an eye and a
    /// pivot at opposite `f32::MAX` ends make `pivot - eye` infinite, which
    /// used to feed NaN into the look-at basis.
    #[test]
    fn extreme_eye_to_pivot_span_keeps_the_view_matrix_finite() {
        let mut cam = OrbitCameraRig::new();
        cam.height_offset = 0.0;
        cam.shoulder_offset = 0.0;
        cam.target_position = Vec3::new(f32::MAX, 0.0, 0.0);
        cam.current_position = Vec3::new(-f32::MAX, 0.0, 0.0);
        let view = cam.compute_view_matrix();
        assert!(
            view.m.iter().all(|v| v.is_finite()),
            "view must stay finite: {:?}",
            view.m
        );
    }

    /// Huge-but-finite arm values used to overflow inside `update`: the ideal
    /// position went infinite, and a zero blend with opposite extremes gave
    /// `inf * 0 = NaN` in `current_distance`.
    #[test]
    fn extreme_finite_arm_values_never_leave_non_finite_state() {
        let mut cam = OrbitCameraRig::new();
        cam.target_position = Vec3::splat(f32::MAX);
        cam.target_distance = f32::MAX;
        cam.update(1.0 / 60.0, Vec3::splat(f32::MAX), Vec3::ZERO, &[]);
        assert!(
            finite_vec(cam.current_position),
            "position = {:?}",
            cam.current_position
        );
        assert!(
            cam.current_distance.is_finite(),
            "distance = {}",
            cam.current_distance
        );

        let mut cam = OrbitCameraRig::new();
        cam.current_distance = -f32::MAX;
        cam.target_distance = f32::MAX;
        cam.update(0.0, Vec3::ZERO, Vec3::ZERO, &[]);
        assert!(
            cam.current_distance.is_finite(),
            "distance = {}",
            cam.current_distance
        );
    }
}
