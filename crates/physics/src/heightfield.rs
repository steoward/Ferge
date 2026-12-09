//! Heightfield collision.
//!
//! Provides triangle-accurate raycasts against a regular height grid, plus
//! sphere and axis-aligned box contact queries returning a surface normal and
//! penetration depth. The grid layout matches the terrain chunks used by the
//! world crate: `heights[iz * resolution + ix]` is the Y at
//! `origin + (ix, 0, iz) * cell_size`.
//!
//! Every query (height, normal, raycast, sphere and box contact) evaluates the
//! same triangle surface: each cell is split along the `p10-p01` diagonal.

use ow_math::Vec3;

use crate::collider::{Box as ColliderBox, Collider, ColliderShape, AABB};
use crate::raycast::{Ray, RaycastHit};

/// Tolerance used for barycentric coordinates and axis projections.
const TRIANGLE_EPSILON: f32 = 1.0e-5;

/// A resolved contact between a shape and a heightfield.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct HeightfieldContact {
    /// Closest point on the heightfield surface.
    pub point: Vec3,
    /// Unit surface normal, pointing out of the terrain towards the shape.
    pub normal: Vec3,
    /// Penetration depth along `normal` (always >= 0).
    pub penetration: f32,
}

/// A regular height grid that can be raycast and collided against.
#[derive(Debug, Clone)]
pub struct Heightfield {
    /// World position of sample `(0, 0)`. Only X and Z are meaningful; heights
    /// are absolute world Y values.
    pub origin: Vec3,
    /// Number of samples per side (at least 2).
    pub resolution: usize,
    /// Distance between neighbouring samples.
    pub cell_size: f32,
    /// `resolution * resolution` absolute heights, row-major on XZ.
    pub heights: Vec<f32>,
}

impl Heightfield {
    pub fn new(origin: Vec3, resolution: usize, cell_size: f32, heights: Vec<f32>) -> Self {
        assert!(resolution >= 2, "heightfield resolution must be at least 2");
        assert_eq!(
            heights.len(),
            resolution * resolution,
            "heightfield heights must match resolution^2"
        );
        assert!(cell_size > 0.0, "heightfield cell size must be positive");
        assert!(
            heights.iter().all(|h| h.is_finite()),
            "heightfield heights must be finite"
        );
        Self {
            origin,
            resolution,
            cell_size,
            heights,
        }
    }

    /// A flat heightfield of `resolution` samples covering the same area.
    pub fn flat(origin: Vec3, resolution: usize, cell_size: f32, height: f32) -> Self {
        Self::new(
            origin,
            resolution,
            cell_size,
            vec![height; resolution * resolution],
        )
    }

    pub fn extent(&self) -> f32 {
        (self.resolution - 1) as f32 * self.cell_size
    }

    pub fn sample(&self, ix: usize, iz: usize) -> f32 {
        let ix = ix.min(self.resolution - 1);
        let iz = iz.min(self.resolution - 1);
        self.heights[iz * self.resolution + ix]
    }

    /// Cell index and in-cell coordinates for a world XZ position.
    fn cell_coords(&self, x: f32, z: f32) -> Option<(usize, usize, f32, f32)> {
        let extent = self.extent();
        let lx = x - self.origin.x;
        let lz = z - self.origin.z;
        let epsilon = self.cell_size * 1.0e-3;
        if !lx.is_finite()
            || !lz.is_finite()
            || lx < -epsilon
            || lx > extent + epsilon
            || lz < -epsilon
            || lz > extent + epsilon
        {
            return None;
        }
        let lx = lx.clamp(0.0, extent);
        let lz = lz.clamp(0.0, extent);

        let last_cell = (self.resolution - 2) as f32;
        let gx = lx / self.cell_size;
        let gz = lz / self.cell_size;
        let ix = gx.floor().min(last_cell) as usize;
        let iz = gz.floor().min(last_cell) as usize;
        Some((ix, iz, gx - ix as f32, gz - iz as f32))
    }

    /// Triangle-surface interpolation inside one cell. The two triangles are
    /// `(p00, p01, p10)` and `(p10, p01, p11)`.
    fn interpolate(&self, ix: usize, iz: usize, fx: f32, fz: f32) -> f32 {
        let h00 = self.sample(ix, iz);
        let h10 = self.sample(ix + 1, iz);
        let h01 = self.sample(ix, iz + 1);
        let h11 = self.sample(ix + 1, iz + 1);
        if fx + fz <= 1.0 {
            h00 + fx * (h10 - h00) + fz * (h01 - h00)
        } else {
            let a = 1.0 - fx;
            let b = 1.0 - fz;
            h11 + a * (h01 - h11) + b * (h10 - h11)
        }
    }

    /// Triangle-interpolated height at a world XZ position.
    pub fn height_at(&self, x: f32, z: f32) -> Option<f32> {
        let (ix, iz, fx, fz) = self.cell_coords(x, z)?;
        Some(self.interpolate(ix, iz, fx, fz))
    }

    /// Face normal of the triangle under a world XZ position.
    pub fn normal_at(&self, x: f32, z: f32) -> Option<Vec3> {
        let (ix, iz, fx, fz) = self.cell_coords(x, z)?;
        let (p00, p10, p01, p11) = self.cell_corners(ix, iz);
        if fx + fz <= 1.0 {
            Some(triangle_normal(p00, p01, p10))
        } else {
            Some(triangle_normal(p10, p01, p11))
        }
    }

    /// World-space bounds including the height range.
    pub fn bounds(&self) -> AABB {
        let mut min_y = f32::INFINITY;
        let mut max_y = f32::NEG_INFINITY;
        for &h in &self.heights {
            min_y = min_y.min(h);
            max_y = max_y.max(h);
        }
        AABB::new(
            Vec3::new(self.origin.x, min_y, self.origin.z),
            Vec3::new(
                self.origin.x + self.extent(),
                max_y,
                self.origin.z + self.extent(),
            ),
        )
    }

    /// The four corners of a grid cell: `(p00, p10, p01, p11)`.
    fn cell_corners(&self, ix: usize, iz: usize) -> (Vec3, Vec3, Vec3, Vec3) {
        let x0 = self.origin.x + ix as f32 * self.cell_size;
        let x1 = x0 + self.cell_size;
        let z0 = self.origin.z + iz as f32 * self.cell_size;
        let z1 = z0 + self.cell_size;
        (
            Vec3::new(x0, self.sample(ix, iz), z0),
            Vec3::new(x1, self.sample(ix + 1, iz), z0),
            Vec3::new(x0, self.sample(ix, iz + 1), z1),
            Vec3::new(x1, self.sample(ix + 1, iz + 1), z1),
        )
    }

    /// The two triangles of a cell, wound so their normals point up.
    fn cell_triangles(&self, ix: usize, iz: usize) -> [(Vec3, Vec3, Vec3); 2] {
        let (p00, p10, p01, p11) = self.cell_corners(ix, iz);
        [(p00, p01, p10), (p10, p01, p11)]
    }

    fn triangle_index(&self, ix: usize, iz: usize, triangle: usize) -> u32 {
        ((iz * (self.resolution - 1) + ix) * 2 + triangle) as u32
    }

    /// Casts a ray against every triangle it can reach, returning the closest
    /// hit. `Ray::max_distance` is honoured and the direction is normalised
    /// internally, so literal `Ray` values with non-unit directions still
    /// report distances in world units.
    ///
    /// Rays exactly coplanar with a triangle (for example a horizontal ray at
    /// the height of flat ground) are treated as grazing and may miss.
    pub fn raycast(&self, ray: &Ray) -> Option<RaycastHit> {
        self.raycast_with_body(ray, 0)
    }

    /// Raycast variant tagging hits with a caller-provided body id.
    pub fn raycast_with_body(&self, ray: &Ray, body_id: u32) -> Option<RaycastHit> {
        let dir_len = ray.direction.length();
        if !dir_len.is_finite() || dir_len < 1.0e-12 {
            return None;
        }
        let local = Ray {
            origin: ray.origin,
            direction: ray.direction / dir_len,
            max_distance: ray.max_distance,
        };
        self.raycast_dda(&local, body_id)
    }

    fn raycast_dda(&self, ray: &Ray, body_id: u32) -> Option<RaycastHit> {
        // Expand by a fraction of a cell so rays exactly on the footprint edge
        // (within f32 rounding) are not rejected by the slab test.
        let epsilon = self.cell_size * 1.0e-3;
        let raw = self.bounds();
        let bounds = AABB::new(raw.min - Vec3::splat(epsilon), raw.max + Vec3::splat(epsilon));
        let (t_enter, t_exit) = ray_aabb(ray, &bounds)?;
        let max_t = ray.max_distance.min(t_exit);
        if t_enter > max_t {
            return None;
        }

        let start = ray.get_point(t_enter.max(0.0));
        let last_cell = (self.resolution - 2) as i32;
        let inv_cell = 1.0 / self.cell_size;

        let mut ix = ((start.x - self.origin.x) * inv_cell)
            .floor()
            .clamp(0.0, last_cell as f32) as i32;
        let mut iz = ((start.z - self.origin.z) * inv_cell)
            .floor()
            .clamp(0.0, last_cell as f32) as i32;

        let step_x = if ray.direction.x > 0.0 {
            1
        } else if ray.direction.x < 0.0 {
            -1
        } else {
            0
        };
        let step_z = if ray.direction.z > 0.0 {
            1
        } else if ray.direction.z < 0.0 {
            -1
        } else {
            0
        };

        let boundary_x = self.origin.x + (ix + if step_x > 0 { 1 } else { 0 }) as f32 * self.cell_size;
        let boundary_z = self.origin.z + (iz + if step_z > 0 { 1 } else { 0 }) as f32 * self.cell_size;
        let mut t_max_x = if step_x != 0 {
            (boundary_x - ray.origin.x) / ray.direction.x
        } else {
            f32::INFINITY
        };
        let mut t_max_z = if step_z != 0 {
            (boundary_z - ray.origin.z) / ray.direction.z
        } else {
            f32::INFINITY
        };
        let t_delta_x = if step_x != 0 {
            (self.cell_size / ray.direction.x).abs()
        } else {
            f32::INFINITY
        };
        let t_delta_z = if step_z != 0 {
            (self.cell_size / ray.direction.z).abs()
        } else {
            f32::INFINITY
        };

        let mut best: Option<RaycastHit> = None;
        // The slab exit can coincide with the hit (e.g. a ray starting above a
        // flat field whose bounds are a zero-thickness slab), so compare with
        // a small tolerance rather than rejecting the hit on rounding noise.
        let max_t_epsilon = 1.0e-5 * max_t.abs().max(1.0);
        loop {
            if let Some(hit) = self.raycast_cell(ray, ix as usize, iz as usize, body_id) {
                if hit.distance <= max_t + max_t_epsilon
                    && best
                        .as_ref()
                        .map(|b| hit.distance < b.distance)
                        .unwrap_or(true)
                {
                    best = Some(hit);
                }
            }

            let t_next = t_max_x.min(t_max_z);
            if !t_next.is_finite() || t_next > max_t {
                break;
            }
            if best.as_ref().map(|b| b.distance <= t_next).unwrap_or(false) {
                break;
            }

            if t_max_x < t_max_z {
                ix += step_x;
                if ix < 0 || ix > last_cell {
                    break;
                }
                t_max_x += t_delta_x;
            } else {
                iz += step_z;
                if iz < 0 || iz > last_cell {
                    break;
                }
                t_max_z += t_delta_z;
            }
        }
        best
    }

    fn raycast_cell(
        &self,
        ray: &Ray,
        ix: usize,
        iz: usize,
        body_id: u32,
    ) -> Option<RaycastHit> {
        let mut best: Option<RaycastHit> = None;
        for (tri, (a, b, c)) in self.cell_triangles(ix, iz).into_iter().enumerate() {
            if let Some((t, normal)) = ray_triangle(ray, a, b, c) {
                let closer = best.as_ref().map(|h| t < h.distance).unwrap_or(true);
                if closer {
                    best = Some(RaycastHit {
                        point: ray.get_point(t),
                        normal,
                        distance: t,
                        body_id,
                        triangle_index: self.triangle_index(ix, iz, tri),
                    });
                }
            }
        }
        best
    }

    /// Clamps a world-space rectangle to the heightfield and returns the
    /// inclusive cell span covering it.
    fn cell_span(
        &self,
        min_x: f32,
        max_x: f32,
        min_z: f32,
        max_z: f32,
    ) -> Option<(usize, usize, usize, usize)> {
        let extent = self.extent();
        let min_x = min_x.max(self.origin.x);
        let max_x = max_x.min(self.origin.x + extent);
        let min_z = min_z.max(self.origin.z);
        let max_z = max_z.min(self.origin.z + extent);
        if min_x > max_x || min_z > max_z {
            return None;
        }
        let last = self.resolution - 2;
        let ix0 = (((min_x - self.origin.x) / self.cell_size).floor() as usize).min(last);
        let ix1 = (((max_x - self.origin.x) / self.cell_size).floor() as usize).min(last);
        let iz0 = (((min_z - self.origin.z) / self.cell_size).floor() as usize).min(last);
        let iz1 = (((max_z - self.origin.z) / self.cell_size).floor() as usize).min(last);
        Some((ix0, ix1, iz0, iz1))
    }

    /// Sphere vs heightfield contact. Returns the deepest overlap found.
    pub fn sphere_contact(&self, center: Vec3, radius: f32) -> Option<HeightfieldContact> {
        let radius = radius.abs();
        if !radius.is_finite() || radius <= 0.0 {
            return None;
        }
        let (ix0, ix1, iz0, iz1) =
            self.cell_span(center.x - radius, center.x + radius, center.z - radius, center.z + radius)?;

        let mut best: Option<HeightfieldContact> = None;
        for iz in iz0..=iz1 {
            for ix in ix0..=ix1 {
                for (a, b, c) in self.cell_triangles(ix, iz) {
                    let closest = closest_point_on_triangle(center, a, b, c);
                    let delta = center - closest;
                    let dist_sq = delta.length_squared();
                    if dist_sq > radius * radius {
                        continue;
                    }
                    let dist = dist_sq.sqrt();
                    let tri_normal = triangle_normal(a, b, c);
                    let mut normal = if dist > 1.0e-6 {
                        delta / dist
                    } else {
                        tri_normal
                    };
                    // Keep the normal on the outside hemisphere: a centre that
                    // tunnelled below the surface must still be pushed up.
                    if normal.dot(&tri_normal) < 0.0 {
                        normal = -normal;
                    }
                    let signed = (center - closest).dot(&normal);
                    let penetration = radius - signed;
                    if penetration <= 0.0 {
                        continue;
                    }
                    if best.map(|b| penetration > b.penetration).unwrap_or(true) {
                        best = Some(HeightfieldContact {
                            point: closest,
                            normal,
                            penetration,
                        });
                    }
                }
            }
        }
        best
    }

    /// Axis-aligned box vs heightfield contact.
    ///
    /// Each triangle under the box footprint is tested with the separating-axis
    /// theorem, so side contacts on steep slopes and peaks on the last sample
    /// row/column are handled exactly like any other triangle.
    pub fn box_contact(&self, box_shape: &ColliderBox) -> Option<HeightfieldContact> {
        let half = Vec3::new(
            box_shape.half_extents.x.abs(),
            box_shape.half_extents.y.abs(),
            box_shape.half_extents.z.abs(),
        );
        let center = box_shape.center;
        let (ix0, ix1, iz0, iz1) = self.cell_span(
            center.x - half.x,
            center.x + half.x,
            center.z - half.z,
            center.z + half.z,
        )?;

        let mut best: Option<HeightfieldContact> = None;
        for iz in iz0..=iz1 {
            for ix in ix0..=ix1 {
                for (a, b, c) in self.cell_triangles(ix, iz) {
                    if let Some(contact) = box_triangle_contact(center, half, a, b, c) {
                        if best.map(|b| contact.penetration > b.penetration).unwrap_or(true) {
                            best = Some(contact);
                        }
                    }
                }
            }
        }

        if best.is_none() {
            // A box entirely below the surface never intersects a triangle but
            // is still inside the heightfield solid. Resolve it upwards by the
            // largest vertical overlap under the footprint.
            let bottom = center.y - half.y;
            let mut highest = f32::NEG_INFINITY;
            for iz in iz0..=iz1.min(self.resolution - 1) {
                for ix in ix0..=ix1.min(self.resolution - 1) {
                    highest = highest.max(self.sample(ix, iz));
                }
            }
            for &(x, z) in &[
                (center.x - half.x, center.z - half.z),
                (center.x + half.x, center.z - half.z),
                (center.x - half.x, center.z + half.z),
                (center.x + half.x, center.z + half.z),
            ] {
                if let Some(h) = self.height_at(x, z) {
                    highest = highest.max(h);
                }
            }
            let vertical = highest - bottom;
            if vertical > 0.0 {
                best = Some(HeightfieldContact {
                    point: Vec3::new(center.x, highest, center.z),
                    normal: Vec3::UP,
                    penetration: vertical,
                });
            }
        }
        best
    }

    /// Contact query for the sphere/box variants of [`Collider`]. The
    /// collider's offset is treated as its world-space position.
    pub fn collider_contact(&self, collider: &Collider) -> Option<HeightfieldContact> {
        match collider.shape {
            ColliderShape::Sphere(radius) => self.sphere_contact(collider.offset, radius),
            ColliderShape::Box(half_extents) => {
                self.box_contact(&ColliderBox::new(collider.offset, half_extents))
            }
            _ => None,
        }
    }
}

/// Slab test returning the ray parameter range inside `aabb`.
fn ray_aabb(ray: &Ray, aabb: &AABB) -> Option<(f32, f32)> {
    let mut t_min = f32::NEG_INFINITY;
    let mut t_max = f32::INFINITY;

    let axes = [
        (ray.origin.x, ray.direction.x, aabb.min.x, aabb.max.x),
        (ray.origin.y, ray.direction.y, aabb.min.y, aabb.max.y),
        (ray.origin.z, ray.direction.z, aabb.min.z, aabb.max.z),
    ];
    for (origin, dir, min, max) in axes {
        if dir.abs() < 1.0e-12 {
            if origin < min || origin > max {
                return None;
            }
        } else {
            let inv = 1.0 / dir;
            let mut t1 = (min - origin) * inv;
            let mut t2 = (max - origin) * inv;
            if t1 > t2 {
                std::mem::swap(&mut t1, &mut t2);
            }
            t_min = t_min.max(t1);
            t_max = t_max.min(t2);
            if t_min > t_max {
                return None;
            }
        }
    }

    t_min = t_min.max(0.0);
    t_max = t_max.min(ray.max_distance);
    if t_min > t_max {
        None
    } else {
        Some((t_min, t_max))
    }
}

/// Möller–Trumbore ray/triangle intersection. Returns the hit distance and a
/// normal oriented against the ray direction.
fn ray_triangle(ray: &Ray, a: Vec3, b: Vec3, c: Vec3) -> Option<(f32, Vec3)> {
    let edge1 = b - a;
    let edge2 = c - a;
    let pvec = ray.direction.cross(edge2);
    let det = edge1.dot(&pvec);
    // Scale-relative epsilon: an absolute one rejects tiny cells entirely.
    let det_epsilon = 1.0e-12 * edge1.length() * edge2.length();
    if det.abs() <= det_epsilon {
        return None;
    }
    let inv_det = 1.0 / det;
    let tvec = ray.origin - a;
    let u = tvec.dot(&pvec) * inv_det;
    if !(-TRIANGLE_EPSILON..=1.0 + TRIANGLE_EPSILON).contains(&u) {
        return None;
    }
    let qvec = tvec.cross(edge1);
    let v = ray.direction.dot(&qvec) * inv_det;
    if v < -TRIANGLE_EPSILON || u + v > 1.0 + TRIANGLE_EPSILON {
        return None;
    }
    let t = edge2.dot(&qvec) * inv_det;
    if t < 0.0 || t > ray.max_distance {
        return None;
    }

    let mut normal = edge1.cross(edge2).normalize();
    if normal.dot(&ray.direction) > 0.0 {
        normal = -normal;
    }
    Some((t, normal))
}

/// Separating-axis test between an axis-aligned box and a triangle.
fn box_triangle_contact(
    center: Vec3,
    half: Vec3,
    a: Vec3,
    b: Vec3,
    c: Vec3,
) -> Option<HeightfieldContact> {
    let triangle = [a, b, c];
    let mut best: Option<(f32, Vec3)> = None;

    for axis in [Vec3::RIGHT, Vec3::UP, Vec3::FORWARD] {
        if !test_sat_axis(axis, &triangle, center, half, &mut best) {
            return None;
        }
    }

    let tri_normal = (b - a).cross(c - a);
    if !test_sat_axis(tri_normal, &triangle, center, half, &mut best) {
        return None;
    }

    for edge in [b - a, c - b, a - c] {
        for axis in [Vec3::RIGHT, Vec3::UP, Vec3::FORWARD] {
            if !test_sat_axis(axis.cross(edge), &triangle, center, half, &mut best) {
                return None;
            }
        }
    }

    let (penetration, normal) = best?;
    Some(HeightfieldContact {
        point: closest_point_on_triangle(center, a, b, c),
        normal,
        penetration,
    })
}

/// Projects the triangle and box onto `axis`. Returns false when the axis
/// separates them; otherwise records the overlap if it is the smallest so far.
fn test_sat_axis(
    axis: Vec3,
    triangle: &[Vec3; 3],
    center: Vec3,
    half: Vec3,
    best: &mut Option<(f32, Vec3)>,
) -> bool {
    let len = axis.length();
    if len < 1.0e-8 {
        return true;
    }
    let n = axis / len;

    let mut tri_min = f32::INFINITY;
    let mut tri_max = f32::NEG_INFINITY;
    for p in triangle {
        let d = p.dot(&n);
        tri_min = tri_min.min(d);
        tri_max = tri_max.max(d);
    }

    let box_center = center.dot(&n);
    let box_radius =
        half.x * n.x.abs() + half.y * n.y.abs() + half.z * n.z.abs();
    let box_min = box_center - box_radius;
    let box_max = box_center + box_radius;
    // Minimum translation along this axis (also correct when one interval
    // contains the other, which a zero-thickness triangle always triggers).
    let overlap = (tri_max - box_min).min(box_max - tri_min);
    if overlap <= 0.0 {
        return false;
    }

    // Orient the normal from the triangle towards the box.
    let tri_center = (tri_min + tri_max) * 0.5;
    let oriented = if box_center >= tri_center { n } else { -n };
    let better = match best {
        Some((depth, _)) => overlap < *depth,
        None => true,
    };
    if better {
        *best = Some((overlap, oriented));
    }
    true
}

fn triangle_normal(a: Vec3, b: Vec3, c: Vec3) -> Vec3 {
    (b - a).cross(c - a).normalize()
}

/// Closest point on triangle `(a, b, c)` to `p` (Ericson, Real-Time
/// Collision Detection, §5.1.5).
fn closest_point_on_triangle(p: Vec3, a: Vec3, b: Vec3, c: Vec3) -> Vec3 {
    let ab = b - a;
    let ac = c - a;
    let ap = p - a;
    let d1 = ab.dot(&ap);
    let d2 = ac.dot(&ap);
    if d1 <= 0.0 && d2 <= 0.0 {
        return a;
    }

    let bp = p - b;
    let d3 = ab.dot(&bp);
    let d4 = ac.dot(&bp);
    if d3 >= 0.0 && d4 <= d3 {
        return b;
    }

    let vc = d1 * d4 - d3 * d2;
    if vc <= 0.0 && d1 >= 0.0 && d3 <= 0.0 {
        let v = d1 / (d1 - d3);
        return a + ab * v;
    }

    let cp = p - c;
    let d5 = ab.dot(&cp);
    let d6 = ac.dot(&cp);
    if d6 >= 0.0 && d5 <= d6 {
        return c;
    }

    let vb = d5 * d2 - d1 * d6;
    if vb <= 0.0 && d2 >= 0.0 && d6 <= 0.0 {
        let w = d2 / (d2 - d6);
        return a + ac * w;
    }

    let va = d3 * d6 - d5 * d4;
    if va <= 0.0 && (d4 - d3) >= 0.0 && (d5 - d6) >= 0.0 {
        let w = (d4 - d3) / ((d4 - d3) + (d5 - d6));
        return b + (c - b) * w;
    }

    let denom = 1.0 / (va + vb + vc);
    let v = vb * denom;
    let w = vc * denom;
    a + ab * v + ac * w
}

#[cfg(test)]
mod tests {
    use super::*;

    fn approx(a: f32, b: f32, eps: f32) {
        assert!((a - b).abs() < eps, "{a} != {b}");
    }

    /// h(x, z) = x on a 5x5 grid with unit cells.
    fn slope() -> Heightfield {
        let mut heights = Vec::new();
        for _z in 0..5 {
            for x in 0..5 {
                heights.push(x as f32);
            }
        }
        Heightfield::new(Vec3::ZERO, 5, 1.0, heights)
    }

    #[test]
    fn height_query_is_triangle_surface() {
        let field = Heightfield::new(Vec3::ZERO, 2, 1.0, vec![0.0, 0.0, 0.0, 100.0]);
        // Inside the first triangle (p00, p01, p10) the spike does not reach.
        approx(field.height_at(0.25, 0.25).unwrap(), 0.0, 1e-4);
        approx(field.height_at(0.5, 0.5).unwrap(), 0.0, 1e-4);
        // Inside the second triangle (p10, p01, p11) it does.
        approx(field.height_at(0.75, 0.75).unwrap(), 50.0, 1e-4);
        assert_eq!(field.height_at(2.0, 0.0), None);
    }

    #[test]
    fn raycast_matches_height_query() {
        let mut lcg = 12345u32;
        let mut rand = |min: f32, max: f32| {
            lcg = lcg.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            min + (lcg as f32 / u32::MAX as f32) * (max - min)
        };
        let mut heights = Vec::new();
        for _ in 0..36 {
            heights.push(rand(0.0, 5.0));
        }
        let field = Heightfield::new(Vec3::ZERO, 6, 1.0, heights);

        for _ in 0..200 {
            let x = rand(0.0, 5.0);
            let z = rand(0.0, 5.0);
            let expected = field.height_at(x, z).unwrap();
            let ray = Ray::new(Vec3::new(x, 100.0, z), Vec3::DOWN);
            let hit = field.raycast(&ray).unwrap();
            approx(hit.point.y, expected, 1.0e-3);
        }
    }

    #[test]
    fn raycast_hits_flat_ground_from_above() {
        let field = Heightfield::flat(Vec3::ZERO, 4, 2.0, 0.0);
        let ray = Ray::new(Vec3::new(2.0, 10.0, 3.0), Vec3::DOWN);
        let hit = field.raycast(&ray).expect("ray should hit the ground");
        approx(hit.point.x, 2.0, 1e-4);
        approx(hit.point.y, 0.0, 1e-4);
        approx(hit.point.z, 3.0, 1e-4);
        approx(hit.distance, 10.0, 1e-4);
        approx(hit.normal.y, 1.0, 1e-4);
    }

    #[test]
    fn raycast_misses_outside_footprint() {
        let field = Heightfield::flat(Vec3::ZERO, 4, 2.0, 0.0);
        let ray = Ray::new(Vec3::new(-5.0, 10.0, 3.0), Vec3::DOWN);
        assert!(field.raycast(&ray).is_none());
    }

    #[test]
    fn raycast_respects_max_distance() {
        let field = Heightfield::flat(Vec3::ZERO, 4, 2.0, 0.0);
        let ray = Ray::new(Vec3::new(2.0, 10.0, 3.0), Vec3::DOWN).with_max_distance(5.0);
        assert!(field.raycast(&ray).is_none());
        let ray = Ray::new(Vec3::new(2.0, 10.0, 3.0), Vec3::DOWN).with_max_distance(20.0);
        assert!(field.raycast(&ray).is_some());
    }

    #[test]
    fn raycast_hits_slope_at_expected_height() {
        let field = slope();
        let ray = Ray::new(Vec3::new(2.5, 10.0, 2.5), Vec3::DOWN);
        let hit = field.raycast(&ray).unwrap();
        approx(hit.point.y, 2.5, 1e-3);
        approx(hit.distance, 7.5, 1e-3);
    }

    #[test]
    fn raycast_from_below_flips_normal() {
        let field = Heightfield::flat(Vec3::ZERO, 4, 2.0, 0.0);
        let ray = Ray::new(Vec3::new(2.0, -5.0, 2.0), Vec3::UP);
        let hit = field.raycast(&ray).unwrap();
        approx(hit.point.y, 0.0, 1e-4);
        approx(hit.distance, 5.0, 1e-4);
        approx(hit.normal.y, -1.0, 1e-4);
    }

    #[test]
    fn raycast_normalizes_literal_direction() {
        let field = Heightfield::flat(Vec3::ZERO, 4, 2.0, 0.0);
        let ray = Ray {
            origin: Vec3::new(2.0, 10.0, 2.0),
            direction: Vec3::new(0.0, -2.0, 0.0),
            max_distance: 15.0,
        };
        let hit = field.raycast(&ray).unwrap();
        approx(hit.distance, 10.0, 1e-4);
    }

    #[test]
    fn raycast_on_grid_lines_and_sample_points() {
        let field = Heightfield::flat(Vec3::ZERO, 8, 0.1, 0.0);
        let mut misses = 0;
        let mut total = 0;
        for k in 0..7 {
            for j in 0..7 {
                for offset in [0.0f32, 0.2] {
                    let x = k as f32 * 0.1 + offset;
                    let z = j as f32 * 0.1 + offset;
                    if x > field.extent() || z > field.extent() {
                        continue;
                    }
                    let ray = Ray::new(Vec3::new(x, 5.0, z), Vec3::DOWN);
                    total += 1;
                    if field.raycast(&ray).is_none() {
                        misses += 1;
                    }
                }
            }
        }
        assert_eq!(misses, 0, "{misses}/{total} grid-line rays missed");
    }

    /// Test-only brute force over every triangle, independent of the DDA.
    fn brute_force_raycast(field: &Heightfield, ray: &Ray) -> Option<f32> {
        let dir_len = ray.direction.length();
        let local = Ray {
            origin: ray.origin,
            direction: ray.direction / dir_len,
            max_distance: ray.max_distance,
        };
        let mut best = f32::INFINITY;
        for iz in 0..field.resolution - 1 {
            for ix in 0..field.resolution - 1 {
                for (a, b, c) in field.cell_triangles(ix, iz) {
                    if let Some((t, _)) = ray_triangle(&local, a, b, c) {
                        best = best.min(t);
                    }
                }
            }
        }
        best.is_finite().then_some(best)
    }

    #[test]
    fn raycast_fuzz_matches_brute_force() {
        let mut heights = Vec::new();
        let mut lcg = 999u32;
        for _ in 0..64 {
            lcg = lcg.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            heights.push((lcg % 1000) as f32 / 100.0);
        }
        let field = Heightfield::new(Vec3::ZERO, 8, 1.0, heights);

        let mut lcg = 7u32;
        let mut rand = |min: f32, max: f32| {
            lcg = lcg.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            min + (lcg as f32 / u32::MAX as f32) * (max - min)
        };

        for trial in 0..1000 {
            let origin = Vec3::new(rand(-1.0, 8.0), rand(-2.0, 12.0), rand(-1.0, 8.0));
            let direction = if trial % 3 == 0 {
                Vec3::DOWN
            } else {
                Vec3::new(rand(-1.0, 1.0), rand(-1.0, 1.0), rand(-1.0, 1.0))
            };
            if direction.length() < 1.0e-3 {
                continue;
            }
            let ray = Ray::new(origin, direction).with_max_distance(50.0);
            let fast = field.raycast(&ray).map(|h| h.distance);
            let slow = brute_force_raycast(&field, &ray);
            match (fast, slow) {
                (Some(a), Some(b)) => approx(a, b, 1.0e-3),
                (None, None) => {}
                other => panic!("trial {trial}: DDA/brute mismatch {other:?}"),
            }
        }
    }

    #[test]
    fn raycast_at_reported_grid_line_origin() {
        // Exact origin from the QA report: every sample-point ray missed.
        let origin = Vec3::new(-3.0921936, 0.0, 3.8927479);
        let field = Heightfield::flat(origin, 3, 0.1, 0.0);
        for kx in 0..3 {
            for kz in 0..3 {
                let p = Vec3::new(
                    origin.x + kx as f32 * 0.1,
                    5.0,
                    origin.z + kz as f32 * 0.1,
                );
                let ray = Ray::new(p, Vec3::DOWN);
                let fast = field.raycast(&ray);
                assert!(
                    fast.is_some(),
                    "miss at sample ({kx}, {kz}): fast={fast:?} brute={:?}",
                    brute_force_raycast(&field, &ray)
                );
            }
        }
    }

    #[test]
    fn raycast_hits_tiny_cells() {
        let field = Heightfield::flat(Vec3::ZERO, 4, 1.0e-6, 0.0);
        let ray = Ray::new(Vec3::new(1.5e-6, 1.0, 1.5e-6), Vec3::DOWN);
        assert!(field.raycast(&ray).is_some());
    }

    #[test]
    fn sphere_contact_on_flat_ground() {
        let field = Heightfield::flat(Vec3::ZERO, 4, 2.0, 0.0);
        let contact = field
            .sphere_contact(Vec3::new(2.0, 0.5, 2.0), 1.0)
            .expect("sphere should touch the ground");
        approx(contact.normal.y, 1.0, 1e-4);
        approx(contact.penetration, 0.5, 1e-4);
        approx(contact.point.y, 0.0, 1e-4);

        assert!(field.sphere_contact(Vec3::new(2.0, 2.0, 2.0), 1.0).is_none());
    }

    #[test]
    fn sphere_below_surface_still_points_up() {
        let field = Heightfield::flat(Vec3::ZERO, 4, 2.0, 0.0);
        let contact = field
            .sphere_contact(Vec3::new(2.0, -0.5, 2.0), 1.0)
            .expect("buried sphere should still contact");
        approx(contact.normal.y, 1.0, 1e-4);
        approx(contact.penetration, 1.5, 1e-4);
    }

    #[test]
    fn sphere_contact_on_slope_has_upward_normal() {
        let field = slope();
        let contact = field
            .sphere_contact(Vec3::new(2.5, 3.2, 2.5), 1.0)
            .expect("sphere should touch the slope");
        assert!(contact.normal.y > 0.7, "{:?}", contact.normal);
        assert!(contact.penetration > 0.0);
    }

    #[test]
    fn box_contact_on_flat_ground() {
        let field = Heightfield::flat(Vec3::ZERO, 4, 2.0, 0.0);
        let b = ColliderBox::new(Vec3::new(2.0, 0.5, 2.0), Vec3::splat(1.0));
        let contact = field.box_contact(&b).expect("box should touch the ground");
        approx(contact.normal.y, 1.0, 1e-4);
        approx(contact.penetration, 0.5, 1e-4);

        let floating = ColliderBox::new(Vec3::new(2.0, 3.0, 2.0), Vec3::splat(1.0));
        assert!(field.box_contact(&floating).is_none());
    }

    #[test]
    fn box_contact_sees_peak_on_last_row_and_column() {
        let mut heights = vec![0.0; 9];
        heights[3 + 2] = 10.0; // sample (ix=2, iz=1), last column
        let field = Heightfield::new(Vec3::ZERO, 3, 1.0, heights);
        let b = ColliderBox::new(Vec3::new(1.0, 4.0, 1.0), Vec3::splat(1.0));
        let contact = field.box_contact(&b).expect("box should hit the peak");
        assert!(contact.penetration > 0.0);
        assert!(contact.normal.y > 0.0);

        let mut heights = vec![0.0; 9];
        heights[6 + 1] = 10.0; // sample (ix=1, iz=2), last row
        let field = Heightfield::new(Vec3::ZERO, 3, 1.0, heights);
        let b = ColliderBox::new(Vec3::new(1.0, 4.0, 1.0), Vec3::splat(1.0));
        assert!(field.box_contact(&b).is_some());
    }

    #[test]
    fn box_contact_on_steep_slope() {
        // A near-vertical wall of triangles: 1000 units of rise per cell.
        let mut heights = Vec::new();
        for _z in 0..4 {
            for x in 0..4 {
                heights.push(x as f32 * 1000.0);
            }
        }
        let field = Heightfield::new(Vec3::ZERO, 4, 1.0, heights);
        let b = ColliderBox::new(Vec3::new(1.0, 400.0, 1.0), Vec3::splat(0.5));
        let contact = field
            .box_contact(&b)
            .expect("box should contact the steep slope");
        assert!(contact.penetration > 100.0, "{contact:?}");
    }

    #[test]
    fn collider_contact_dispatches_sphere_and_box() {
        let field = Heightfield::flat(Vec3::ZERO, 4, 2.0, 0.0);
        let sphere = Collider::sphere(1.0).with_offset(Vec3::new(2.0, 0.5, 2.0));
        assert!(field.collider_contact(&sphere).is_some());

        let b = Collider::collider_box(Vec3::splat(1.0)).with_offset(Vec3::new(2.0, 0.5, 2.0));
        assert!(field.collider_contact(&b).is_some());

        let capsule = Collider::capsule(0.5, 1.0).with_offset(Vec3::new(2.0, 0.5, 2.0));
        assert!(field.collider_contact(&capsule).is_none());
    }

    #[test]
    fn closest_point_on_triangle_interior_and_edges() {
        let a = Vec3::new(0.0, 0.0, 0.0);
        let b = Vec3::new(1.0, 0.0, 0.0);
        let c = Vec3::new(0.0, 0.0, 1.0);

        let p = closest_point_on_triangle(Vec3::new(0.25, 2.0, 0.25), a, b, c);
        approx(p.x, 0.25, 1e-4);
        approx(p.y, 0.0, 1e-4);
        approx(p.z, 0.25, 1e-4);

        let p = closest_point_on_triangle(Vec3::new(2.0, 0.0, 0.0), a, b, c);
        approx(p.x, 1.0, 1e-4);
        approx(p.z, 0.0, 1e-4);
    }

    #[test]
    #[should_panic(expected = "finite")]
    fn non_finite_heights_rejected() {
        Heightfield::new(Vec3::ZERO, 2, 1.0, vec![f32::NAN, 0.0, 0.0, 0.0]);
    }
}
