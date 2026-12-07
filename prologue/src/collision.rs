//! Capsule-vs-AABB collision, ground queries and level raycasts.
//!
//! The engine's `ow_physics` world is not used for the mission: it is a broad
//! framework without a solved narrowphase step. Everything here is direct,
//! allocation-free geometry so the 60 Hz loop stays flat.

use ow_math::Vec3;

use crate::level::{BoxCollider, ColliderTag, Level};

/// Vertical capsule standing on `feet`.
#[derive(Clone, Copy, Debug)]
pub struct Capsule {
    pub feet: Vec3,
    pub radius: f32,
    pub height: f32,
}

impl Capsule {
    pub fn new(feet: Vec3, radius: f32, height: f32) -> Self {
        Self { feet, radius, height }
    }

    pub fn center(&self) -> Vec3 {
        self.feet + Vec3::new(0.0, self.height * 0.5, 0.0)
    }

    /// Eye height for camera / aim origin.
    pub fn eye(&self) -> Vec3 {
        self.feet + Vec3::new(0.0, self.height - 0.14, 0.0)
    }

    /// Approximate chest height for hit tests.
    pub fn chest(&self) -> Vec3 {
        self.feet + Vec3::new(0.0, self.height * 0.62, 0.0)
    }
}

/// Result of a depenetration pass.
#[derive(Clone, Copy, Debug, Default)]
pub struct MoveResult {
    pub hit_wall: bool,
    pub hit_ceiling: bool,
    pub grounded: bool,
}

/// Moves `capsule` by `delta`, resolving penetration against solid colliders.
///
/// Resolution is done per axis in the order Y → X → Z, which keeps wall sliding
/// stable for a boxy level and avoids tunnelling at the mission's speeds
/// (max ~9 m/s at 60 Hz = 15 cm per step).
pub fn move_capsule(level: &Level, capsule: &mut Capsule, delta: Vec3) -> MoveResult {
    let mut res = MoveResult::default();

    // --- Vertical ---
    // Floors carry the vertical support; walls are Solid so they block here too,
    // which is what stops a jump from passing through a ledge.
    capsule.feet.y += delta.y;
    for c in level
        .colliders
        .iter()
        .filter(|c| matches!(c.tag, ColliderTag::Solid | ColliderTag::Floor))
    {
        if !overlaps_xz(capsule, c) {
            continue;
        }
        let (cmin, cmax) = (c.min(), c.max());
        let (cmin_y, cmax_y) = (capsule.feet.y, capsule.feet.y + capsule.height);
        if cmax_y <= cmin.y || cmin_y >= cmax.y {
            continue;
        }
        if delta.y <= 0.0 {
            // Landing on top
            if cmin_y < cmax.y && cmin_y > cmin.y {
                capsule.feet.y = cmax.y;
                res.grounded = true;
            }
        } else {
            // Head bump
            if cmax_y > cmin.y && cmax_y < cmax.y + 0.5 {
                capsule.feet.y = cmin.y - capsule.height;
                res.hit_ceiling = true;
            }
        }
    }

    // --- X ---
    capsule.feet.x += delta.x;
    for c in level.colliders.iter().filter(|c| c.tag == ColliderTag::Solid) {
        if !overlaps_yz(capsule, c) {
            continue;
        }
        let (cmin, cmax) = (c.min(), c.max());
        let r = capsule.radius;
        if capsule.feet.x + r > cmin.x && capsule.feet.x - r < cmax.x {
            // Push out along the nearest face
            let push_left = (capsule.feet.x + r) - cmin.x;
            let push_right = cmax.x - (capsule.feet.x - r);
            if push_left < push_right {
                capsule.feet.x = cmin.x - r;
            } else {
                capsule.feet.x = cmax.x + r;
            }
            res.hit_wall = true;
        }
    }

    // --- Z ---
    capsule.feet.z += delta.z;
    for c in level.colliders.iter().filter(|c| c.tag == ColliderTag::Solid) {
        if !overlaps_xy(capsule, c) {
            continue;
        }
        let (cmin, cmax) = (c.min(), c.max());
        let r = capsule.radius;
        if capsule.feet.z + r > cmin.z && capsule.feet.z - r < cmax.z {
            let push_near = (capsule.feet.z + r) - cmin.z;
            let push_far = cmax.z - (capsule.feet.z - r);
            if push_near < push_far {
                capsule.feet.z = cmin.z - r;
            } else {
                capsule.feet.z = cmax.z + r;
            }
            res.hit_wall = true;
        }
    }

    // Ground probe: a short downward ray.
    if !res.grounded && delta.y <= 0.0 {
        res.grounded = ground_below(level, capsule.feet, 0.08).is_some();
    }

    res
}

fn overlaps_xz(cap: &Capsule, c: &BoxCollider) -> bool {
    let (cmin, cmax) = (c.min(), c.max());
    cap.feet.x + cap.radius > cmin.x
        && cap.feet.x - cap.radius < cmax.x
        && cap.feet.z + cap.radius > cmin.z
        && cap.feet.z - cap.radius < cmax.z
}

fn overlaps_yz(cap: &Capsule, c: &BoxCollider) -> bool {
    let (cmin, cmax) = (c.min(), c.max());
    cap.feet.y + cap.height > cmin.y
        && cap.feet.y < cmax.y
        && cap.feet.z + cap.radius > cmin.z
        && cap.feet.z - cap.radius < cmax.z
}

fn overlaps_xy(cap: &Capsule, c: &BoxCollider) -> bool {
    let (cmin, cmax) = (c.min(), c.max());
    cap.feet.y + cap.height > cmin.y
        && cap.feet.y < cmax.y
        && cap.feet.x + cap.radius > cmin.x
        && cap.feet.x - cap.radius < cmax.x
}

/// Highest walkable surface at or below `from.y + step`.
pub fn ground_below(level: &Level, from: Vec3, step: f32) -> Option<f32> {
    let mut best: Option<f32> = None;
    for c in level
        .colliders
        .iter()
        .filter(|c| matches!(c.tag, ColliderTag::Solid | ColliderTag::Floor))
    {
        let (cmin, cmax) = (c.min(), c.max());
        if from.x < cmin.x || from.x > cmax.x || from.z < cmin.z || from.z > cmax.z {
            continue;
        }
        if cmax.y <= from.y + step {
            best = Some(best.map_or(cmax.y, |b: f32| b.max(cmax.y)));
        }
    }
    best
}

// ---------------------------------------------------------------------------
// Raycasts
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug)]
pub struct RayHit {
    pub t: f32,
    pub point: Vec3,
    pub normal: Vec3,
}

/// Slab test against every solid/floor collider.
pub fn raycast_level(level: &Level, origin: Vec3, dir: Vec3, max_dist: f32) -> Option<RayHit> {
    let mut best: Option<RayHit> = None;
    for c in &level.colliders {
        if c.tag == ColliderTag::Door && c.id == 1 && !level_door_open(level, c) {
            // Closed vault door blocks bullets — handled by the solid test below.
        }
        let (cmin, cmax) = (c.min(), c.max());
        if let Some((t, n)) = ray_aabb(origin, dir, cmin, cmax, max_dist) {
            if best.map_or(true, |b| t < b.t) {
                best = Some(RayHit {
                    t,
                    point: origin + dir * t,
                    normal: n,
                });
            }
        }
    }
    best
}

/// The vault door stays solid until the mission flips its collider tag, so this
/// is always false here — kept as an explicit hook for future doors.
fn level_door_open(_level: &Level, _c: &BoxCollider) -> bool {
    false
}

/// Standard slab intersection. Returns `(t, face_normal)`.
pub fn ray_aabb(origin: Vec3, dir: Vec3, bmin: Vec3, bmax: Vec3, max_dist: f32) -> Option<(f32, Vec3)> {
    let inv = Vec3::new(
        if dir.x.abs() > 1e-8 { 1.0 / dir.x } else { f32::INFINITY },
        if dir.y.abs() > 1e-8 { 1.0 / dir.y } else { f32::INFINITY },
        if dir.z.abs() > 1e-8 { 1.0 / dir.z } else { f32::INFINITY },
    );

    let t0 = Vec3::new((bmin.x - origin.x) * inv.x, (bmin.y - origin.y) * inv.y, (bmin.z - origin.z) * inv.z);
    let t1 = Vec3::new((bmax.x - origin.x) * inv.x, (bmax.y - origin.y) * inv.y, (bmax.z - origin.z) * inv.z);

    let tmin = Vec3::new(t0.x.min(t1.x), t0.y.min(t1.y), t0.z.min(t1.z));
    let tmax = Vec3::new(t0.x.max(t1.x), t0.y.max(t1.y), t0.z.max(t1.z));

    let t_enter = tmin.x.max(tmin.y).max(tmin.z);
    let t_exit = tmax.x.min(tmax.y).min(tmax.z);

    if t_exit < 0.0 || t_enter > t_exit || t_enter > max_dist {
        return None;
    }
    let t = t_enter.max(0.0);

    // Pick the axis that produced t_enter.
    let n = if t_enter == tmin.x {
        Vec3::new(-dir.x.signum(), 0.0, 0.0)
    } else if t_enter == tmin.y {
        Vec3::new(0.0, -dir.y.signum(), 0.0)
    } else {
        Vec3::new(0.0, 0.0, -dir.z.signum())
    };
    Some((t, n))
}

/// Ray vs vertical capsule. Returns the distance to the first hit.
pub fn ray_capsule(origin: Vec3, dir: Vec3, feet: Vec3, radius: f32, height: f32, max_dist: f32) -> Option<f32> {
    // Segment from feet+radius to feet+height-radius, then a cylinder test.
    let a = feet + Vec3::new(0.0, radius, 0.0);
    let b = feet + Vec3::new(0.0, (height - radius).max(radius), 0.0);
    let ab = b - a;
    let ao = origin - a;

    let ab_dot = ab.dot(&ab).max(1e-6);
    let ab_d = ab.dot(&dir);
    let ab_ao = ab.dot(&ao);

    // Solve |ao + t*dir - s*ab|^2 = r^2 for the infinite cylinder.
    let oc = ao - ab * (ab_ao / ab_dot);
    let d = dir - ab * (ab_d / ab_dot);
    let a_q = d.dot(&d);
    let b_q = 2.0 * oc.dot(&d);
    let c_q = oc.dot(&oc) - radius * radius;

    let mut best: Option<f32> = None;
    if a_q.abs() > 1e-8 {
        let disc = b_q * b_q - 4.0 * a_q * c_q;
        if disc >= 0.0 {
            let sq = disc.sqrt();
            let t0 = (-b_q - sq) / (2.0 * a_q);
            let t1 = (-b_q + sq) / (2.0 * a_q);
            for t in [t0, t1] {
                if t < 0.0 || t > max_dist {
                    continue;
                }
                let p = origin + dir * t;
                let s = (p - a).dot(&ab) / ab_dot;
                if (0.0..=1.0).contains(&s) {
                    best = Some(best.map_or(t, |bt: f32| bt.min(t)));
                    break;
                }
            }
        }
    }

    // Spherical caps
    for center in [a, b] {
        let oc = origin - center;
        let bq = oc.dot(&dir);
        let cq = oc.dot(&oc) - radius * radius;
        let disc = bq * bq - cq;
        if disc < 0.0 {
            continue;
        }
        let t = -bq - disc.sqrt();
        if t >= 0.0 && t <= max_dist {
            best = Some(best.map_or(t, |bt: f32| bt.min(t)));
        }
    }

    best
}

/// True when `point` is inside any solid collider.
pub fn point_in_solid(level: &Level, point: Vec3) -> bool {
    level
        .colliders
        .iter()
        .any(|c| c.tag == ColliderTag::Solid && c.contains(point, 0.0))
}

/// Pushes a point out of the nearest solid, if any. Used for actor spawns.
pub fn resolve_spawn(level: &Level, mut p: Vec3) -> Vec3 {
    for _ in 0..4 {
        let mut moved = false;
        for c in level.colliders.iter().filter(|c| c.tag == ColliderTag::Solid) {
            if !c.contains(p, 0.3) {
                continue;
            }
            let (cmin, cmax) = (c.min(), c.max());
            // Move along the axis with the smallest penetration.
            let dx_min = (p.x - cmin.x).abs();
            let dx_max = (cmax.x - p.x).abs();
            let dz_min = (p.z - cmin.z).abs();
            let dz_max = (cmax.z - p.z).abs();
            let m = dx_min.min(dx_max).min(dz_min).min(dz_max);
            if m == dx_min {
                p.x = cmin.x - 0.35;
            } else if m == dx_max {
                p.x = cmax.x + 0.35;
            } else if m == dz_min {
                p.z = cmin.z - 0.35;
            } else {
                p.z = cmax.z + 0.35;
            }
            moved = true;
        }
        if !moved {
            break;
        }
    }
    p
}

/// Simple 2D distance helper used by trigger volumes.
pub fn dist_xz(a: Vec3, b: Vec3) -> f32 {
    ((a.x - b.x) * (a.x - b.x) + (a.z - b.z) * (a.z - b.z)).sqrt()
}
