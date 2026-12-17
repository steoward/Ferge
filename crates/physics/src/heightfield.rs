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

// Test-only probe: how many cells the last `Heightfield::raycast_dda` call on
// this thread examined.
//
// It counts the *real* traversal (one increment per loop iteration, i.e. per
// cell whose two triangles are tested) rather than re-implementing the walk, so
// the cost pin cannot drift away from the shipped code. The increment is
// `#[cfg(test)]`, so a shipped build keeps the loop exactly as it was, and the
// per-thread cell keeps parallel tests from observing each other's counts.
#[cfg(test)]
thread_local! {
    static CELLS_VISITED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    // Test-only probe: how many height samples the last query on this thread
    // read, through `sample()` or the `bounds()` scan. `bounds()` is O(N), so a
    // per-ray call to it reads the whole height array; this proves the raycast
    // no longer does that.
    static HEIGHTS_READ: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// A resolved contact between a shape and a heightfield.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct HeightfieldContact {
    /// Contact point on the heightfield surface, clamped into the shape's
    /// world-space bounds so it never lies outside the shape that produced
    /// the contact.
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
        // The fields are public, so a struct literal can bypass `new` and
        // leave `resolution` at 0 or 1; never underflow here.
        if self.resolution < 2 {
            return 0.0;
        }
        (self.resolution - 1) as f32 * self.cell_size
    }

    pub fn sample(&self, ix: usize, iz: usize) -> f32 {
        #[cfg(test)]
        HEIGHTS_READ.with(|read| read.set(read.get() + 1));
        if self.resolution == 0 {
            return 0.0;
        }
        let ix = ix.min(self.resolution - 1);
        let iz = iz.min(self.resolution - 1);
        self.heights
            .get(iz * self.resolution + ix)
            .copied()
            .unwrap_or(0.0)
    }

    /// Cell index and in-cell coordinates for a world XZ position.
    ///
    /// The footprint is strict (`[0, extent]`), matching
    /// `TerrainChunk::contains_xz`: a point even slightly outside belongs to
    /// no cell. Raycasts keep their own tolerance band (see [`Self::raycast`]).
    fn cell_coords(&self, x: f32, z: f32) -> Option<(usize, usize, f32, f32)> {
        if self.resolution < 2 {
            return None;
        }
        let extent = self.extent();
        let lx = x - self.origin.x;
        let lz = z - self.origin.z;
        if !lx.is_finite()
            || !lz.is_finite()
            || lx < 0.0
            || lx > extent
            || lz < 0.0
            || lz > extent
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
        let height = self.interpolate(ix, iz, fx, fz);
        height.is_finite().then_some(height)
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
    ///
    /// Non-finite heights (only reachable through the public fields) are
    /// ignored so the returned box stays finite and usable.
    pub fn bounds(&self) -> AABB {
        let mut min_y = f32::INFINITY;
        let mut max_y = f32::NEG_INFINITY;
        for &h in &self.heights {
            #[cfg(test)]
            HEIGHTS_READ.with(|read| read.set(read.get() + 1));
            if h.is_finite() {
                min_y = min_y.min(h);
                max_y = max_y.max(h);
            }
        }
        if !min_y.is_finite() || !max_y.is_finite() {
            min_y = self.origin.y;
            max_y = self.origin.y;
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

    /// Cell corners in heightfield-local XZ space (x/z measured from
    /// `origin`, Y still absolute).
    ///
    /// Coordinates are multiplicative (`ix * cell_size`), matching how
    /// callers compute sample positions (`origin + k * cell_size`); building
    /// them cumulatively (`x0 + cell_size`) drifts by one f32 ULP per cell and
    /// breaks far-edge rays at large world offsets.
    fn cell_corners_local(&self, ix: usize, iz: usize) -> (Vec3, Vec3, Vec3, Vec3) {
        let x0 = ix as f32 * self.cell_size;
        let x1 = (ix + 1) as f32 * self.cell_size;
        let z0 = iz as f32 * self.cell_size;
        let z1 = (iz + 1) as f32 * self.cell_size;
        (
            Vec3::new(x0, self.sample(ix, iz), z0),
            Vec3::new(x1, self.sample(ix + 1, iz), z0),
            Vec3::new(x0, self.sample(ix, iz + 1), z1),
            Vec3::new(x1, self.sample(ix + 1, iz + 1), z1),
        )
    }

    /// The two triangles of a cell in local XZ space.
    fn cell_triangles_local(&self, ix: usize, iz: usize) -> [(Vec3, Vec3, Vec3); 2] {
        let (p00, p10, p01, p11) = self.cell_corners_local(ix, iz);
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
    ///
    /// Hit acceptance is widened by a barycentric tolerance: `1e-5` plus the
    /// coordinate rounding at the ray origin (a few `f32` ULPs), capped at a
    /// quarter cell. A miss-ray grazing the footprint edge within that band
    /// (at most ~1e-5 of a cell, larger at huge world offsets) can therefore
    /// register a hit; positions are never clamped into the footprint.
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
        if self.resolution < 2 {
            return None;
        }
        // Traverse in heightfield-local XZ space. At large world offsets one
        // f32 ULP of the world coordinate exceeds the barycentric tolerance,
        // so a ray exactly on a sample/grid line misses even though it lies on
        // a triangle edge. Subtracting the origin in f64 keeps the local
        // coordinates exact up to the caller's own rounding.
        let local = Ray {
            origin: Vec3::new(
                (ray.origin.x as f64 - self.origin.x as f64) as f32,
                ray.origin.y,
                (ray.origin.z as f64 - self.origin.z as f64) as f32,
            ),
            direction: ray.direction,
            max_distance: ray.max_distance,
        };
        // The caller's world coordinate is already rounded to an f32 ULP, so
        // at large offsets a sample ray can sit up to half an ULP outside the
        // footprint even though it was meant to be exactly on it. Widen the
        // tolerances by that rounding instead of a fixed fraction of a cell.
        let world_scale = ray.origin.x.abs().max(ray.origin.z.abs()).max(1.0);
        let rounding = world_scale * f32::EPSILON * 4.0;
        let epsilon = self.cell_size * 1.0e-3 + rounding;
        let bary_epsilon = ray_barycentric_epsilon(world_scale, self.cell_size);
        let extent = self.extent();
        // Only the XZ footprint bounds the traversal. The DDA walks cells in
        // XZ and the per-cell triangle tests reject anything above or below the
        // surface exactly, so a Y slab could only prune work, never change a
        // result. Computing it needed `bounds()`, which scans every height
        // (O(N) per ray); the infinite Y slab keeps `ray_aabb`'s XZ math with
        // no height scan at all.
        let footprint = AABB::new(
            Vec3::new(-epsilon, f32::NEG_INFINITY, -epsilon),
            Vec3::new(extent + epsilon, f32::INFINITY, extent + epsilon),
        );
        let (t_enter, t_exit) = ray_aabb(&local, &footprint)?;
        let max_t = local.max_distance.min(t_exit);
        if t_enter > max_t {
            return None;
        }

        let start = local.get_point(t_enter.max(0.0));
        let last_cell = (self.resolution - 2) as i32;
        let inv_cell = 1.0 / self.cell_size;

        let mut ix = (start.x * inv_cell)
            .floor()
            .clamp(0.0, last_cell as f32) as i32;
        let mut iz = (start.z * inv_cell)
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

        let boundary_x = (ix + if step_x > 0 { 1 } else { 0 }) as f32 * self.cell_size;
        let boundary_z = (iz + if step_z > 0 { 1 } else { 0 }) as f32 * self.cell_size;
        let mut t_max_x = if step_x != 0 {
            (boundary_x - local.origin.x) / local.direction.x
        } else {
            f32::INFINITY
        };
        let mut t_max_z = if step_z != 0 {
            (boundary_z - local.origin.z) / local.direction.z
        } else {
            f32::INFINITY
        };
        let t_delta_x = if step_x != 0 {
            (self.cell_size / local.direction.x).abs()
        } else {
            f32::INFINITY
        };
        let t_delta_z = if step_z != 0 {
            (self.cell_size / local.direction.z).abs()
        } else {
            f32::INFINITY
        };

        let mut best: Option<RaycastHit> = None;
        // The slab exit can coincide with the hit (e.g. a ray starting above a
        // flat field whose bounds are a zero-thickness slab), so compare with
        // a small tolerance rather than rejecting the hit on rounding noise.
        let max_t_epsilon = 1.0e-5 * max_t.abs().max(1.0);
        loop {
            #[cfg(test)]
            CELLS_VISITED.with(|visited| visited.set(visited.get() + 1));
            if let Some(mut hit) =
                self.raycast_cell_local(&local, ix as usize, iz as usize, body_id, bary_epsilon)
            {
                hit.point.x += self.origin.x;
                hit.point.z += self.origin.z;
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

    fn raycast_cell_local(
        &self,
        ray: &Ray,
        ix: usize,
        iz: usize,
        body_id: u32,
        bary_epsilon: f32,
    ) -> Option<RaycastHit> {
        let mut best: Option<RaycastHit> = None;
        for (tri, (a, b, c)) in self.cell_triangles_local(ix, iz).into_iter().enumerate() {
            if let Some((t, normal)) = ray_triangle(ray, a, b, c, bary_epsilon) {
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
        if self.resolution < 2 {
            return None;
        }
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
                    if !dist_sq.is_finite() || dist_sq > radius * radius {
                        continue;
                    }
                    let tri_normal = triangle_normal(a, b, c);
                    // A centre behind this triangle's plane is resolved by the
                    // containing-triangle branch below: an edge-closest
                    // candidate there would report a sideways normal and an
                    // inflated penetration.
                    if delta.dot(&tri_normal) < 0.0 {
                        continue;
                    }
                    let dist = dist_sq.sqrt();
                    let normal = if dist > 1.0e-6 {
                        delta / dist
                    } else {
                        tri_normal
                    };
                    let penetration = radius - dist;
                    if !penetration.is_finite() || penetration <= 0.0 {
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

        // Buried centre: the closest-point search above is unsound when the
        // centre is behind the surface (far edge points can win). Resolve
        // along the face normal of the triangle directly under the centre.
        if let Some((ix, iz, fx, fz)) = self.cell_coords(center.x, center.z) {
            let (p00, p10, p01, p11) = self.cell_corners(ix, iz);
            let (a, b, c) = if fx + fz <= 1.0 {
                (p00, p01, p10)
            } else {
                (p10, p01, p11)
            };
            let normal = triangle_normal(a, b, c);
            let height = self.interpolate(ix, iz, fx, fz);
            if height.is_finite() {
                let surface = Vec3::new(center.x, height, center.z);
                let plane_signed = (center - surface).dot(&normal);
                if plane_signed.is_finite() && plane_signed < 0.0 {
                    let penetration = radius - plane_signed;
                    if best.map(|b| penetration > b.penetration).unwrap_or(true) {
                        best = Some(HeightfieldContact {
                            point: surface,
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
            // exact largest surface height under the footprint: clip every
            // triangle's XZ polygon to the footprint rectangle and take the
            // maximum (the height is affine over each triangle, so its maximum
            // over the clipped convex polygon is at a vertex).
            let rect_min_x = (center.x - half.x).max(self.origin.x);
            let rect_max_x = (center.x + half.x).min(self.origin.x + self.extent());
            let rect_min_z = (center.z - half.z).max(self.origin.z);
            let rect_max_z = (center.z + half.z).min(self.origin.z + self.extent());
            let mut highest = f32::NEG_INFINITY;
            for iz in iz0..=iz1 {
                for ix in ix0..=ix1 {
                    for (a, b, c) in self.cell_triangles(ix, iz) {
                        let mut polygon = vec![a, b, c];
                        polygon = clip_polygon_xz(&polygon, 0, rect_min_x, true);
                        polygon = clip_polygon_xz(&polygon, 0, rect_max_x, false);
                        polygon = clip_polygon_xz(&polygon, 2, rect_min_z, true);
                        polygon = clip_polygon_xz(&polygon, 2, rect_max_z, false);
                        for vertex in polygon {
                            if vertex.y.is_finite() {
                                highest = highest.max(vertex.y);
                            }
                        }
                    }
                }
            }
            let bottom = center.y - half.y;
            let vertical = highest - bottom;
            if vertical.is_finite() && vertical > 0.0 {
                best = Some(HeightfieldContact {
                    point: Vec3::new(
                        center.x,
                        highest.clamp(center.y - half.y, center.y + half.y),
                        center.z,
                    ),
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

/// Barycentric tolerance for edge-rounded rays.
///
/// Widened by the world-coordinate rounding (an f32 ULP at large offsets can
/// exceed a whole cell), but capped at a quarter cell: an uncapped value
/// (≈95 at offset 1e7 with cell 0.1) accepts plane hits arbitrarily far
/// outside the triangle.
fn ray_barycentric_epsilon(world_scale: f32, cell_size: f32) -> f32 {
    let rounding = world_scale * f32::EPSILON * 4.0;
    let cell = cell_size.abs().max(f32::MIN_POSITIVE);
    (TRIANGLE_EPSILON + 2.0 * rounding / cell).min(0.25)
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
/// normal oriented against the ray direction. `bary_epsilon` widens the
/// accepted barycentric range so rays rounded onto a triangle edge still hit.
fn ray_triangle(
    ray: &Ray,
    a: Vec3,
    b: Vec3,
    c: Vec3,
    bary_epsilon: f32,
) -> Option<(f32, Vec3)> {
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
    if !(-bary_epsilon..=1.0 + bary_epsilon).contains(&u) {
        return None;
    }
    let qvec = tvec.cross(edge1);
    let v = ray.direction.dot(&qvec) * inv_det;
    if v < -bary_epsilon || u + v > 1.0 + bary_epsilon {
        return None;
    }
    let t = edge2.dot(&qvec) * inv_det;
    if t < 0.0 || t > ray.max_distance {
        return None;
    }

    let mut normal = triangle_normal(a, b, c);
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
    let closest = closest_point_on_triangle(center, a, b, c);
    // Clamp the surface point into the box so consumers never receive a
    // contact location outside the shape that produced it.
    let point = Vec3::new(
        closest.x.clamp(center.x - half.x, center.x + half.x),
        closest.y.clamp(center.y - half.y, center.y + half.y),
        closest.z.clamp(center.z - half.z, center.z + half.z),
    );
    Some(HeightfieldContact {
        point,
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
    // Scale-relative degeneracy test: an absolute threshold drops every axis
    // for tiny cells (the triangle normal is ~cell^2), producing false
    // positives. Normalise by the largest component so the test is invariant
    // under uniform scaling.
    let max = axis.x.abs().max(axis.y.abs()).max(axis.z.abs());
    if !max.is_finite() || max == 0.0 {
        return true;
    }
    let scaled = axis / max;
    let len_scaled = scaled.length();
    if !len_scaled.is_finite() || len_scaled == 0.0 || len == 0.0 {
        return true;
    }
    let n = scaled / len_scaled;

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
    if !tri_min.is_finite()
        || !tri_max.is_finite()
        || !box_center.is_finite()
        || !box_radius.is_finite()
    {
        return false;
    }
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

/// Unit face normal of the triangle `(a, b, c)`.
///
/// The cross product is formed in f64. The f32 products leave the f32 range
/// long before the inputs do: an edge of `1e-30` gives a cross of ~`1e-60`
/// (underflows to zero) and an edge of `1e30` gives ~`1e60` (overflows to
/// infinity), so any post-cross rescale receives zero or infinity and collapses
/// the normal to UP. f64 covers the whole f32 input range with room to spare,
/// so the direction survives at every finite extent. Degenerate (zero or
/// non-finite) triangles fall back to UP.
fn triangle_normal(a: Vec3, b: Vec3, c: Vec3) -> Vec3 {
    let ab = b - a;
    let ac = c - a;
    let nx = ab.y as f64 * ac.z as f64 - ab.z as f64 * ac.y as f64;
    let ny = ab.z as f64 * ac.x as f64 - ab.x as f64 * ac.z as f64;
    let nz = ab.x as f64 * ac.y as f64 - ab.y as f64 * ac.x as f64;
    let len = nx.hypot(ny).hypot(nz);
    if !len.is_finite() || len == 0.0 {
        return Vec3::UP;
    }
    Vec3::new((nx / len) as f32, (ny / len) as f32, (nz / len) as f32)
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

/// Sutherland–Hodgman clip of an XZ polygon (vertices carry affine heights in
/// `y`) against one axis-aligned half-plane. `axis` is 0 for x or 2 for z;
/// `keep_greater` selects `coord >= bound`, otherwise `coord <= bound`.
fn clip_polygon_xz(polygon: &[Vec3], axis: usize, bound: f32, keep_greater: bool) -> Vec<Vec3> {
    let mut out = Vec::with_capacity(polygon.len() + 1);
    let Some(&last) = polygon.last() else {
        return out;
    };
    let coord = |p: &Vec3| if axis == 0 { p.x } else { p.z };
    let inside = |p: &Vec3| {
        let c = coord(p);
        if keep_greater {
            c >= bound
        } else {
            c <= bound
        }
    };

    let mut prev = last;
    let mut prev_inside = inside(&prev);
    for &current in polygon {
        let current_inside = inside(&current);
        if current_inside != prev_inside {
            let prev_coord = coord(&prev);
            let current_coord = coord(&current);
            let denom = current_coord - prev_coord;
            let t = if denom == 0.0 {
                0.0
            } else {
                ((bound - prev_coord) / denom).clamp(0.0, 1.0)
            };
            out.push(prev + (current - prev) * t);
        }
        if current_inside {
            out.push(current);
        }
        prev = current;
        prev_inside = current_inside;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn approx(a: f32, b: f32, eps: f32) {
        assert!((a - b).abs() < eps, "{a} != {b}");
    }

    fn finite(v: Vec3) -> bool {
        v.x.is_finite() && v.y.is_finite() && v.z.is_finite()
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
                    if let Some((t, _)) = ray_triangle(&local, a, b, c, TRIANGLE_EPSILON) {
                        best = best.min(t);
                    }
                }
            }
        }
        best.is_finite().then_some(best)
    }

    /// The heightfield the raycast fuzz/cost pins share: a deterministic 8x8
    /// surface with heights in `0..10 m`.
    fn fuzz_field() -> Heightfield {
        let mut heights = Vec::new();
        let mut lcg = 999u32;
        for _ in 0..64 {
            lcg = lcg.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            heights.push((lcg % 1000) as f32 / 100.0);
        }
        Heightfield::new(Vec3::ZERO, 8, 1.0, heights)
    }

    /// The pseudo-random ray set shared by [`raycast_fuzz_matches_brute_force`]
    /// and [`raycast_dda_visits_fewer_candidates_than_brute_force`], so the cost
    /// claim is measured over exactly the rays the correctness pin checks.
    fn fuzz_rays() -> Vec<Ray> {
        let mut rays = Vec::new();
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
            rays.push(Ray::new(origin, direction).with_max_distance(50.0));
        }
        rays
    }

    fn reset_cell_visits() {
        CELLS_VISITED.with(|visited| visited.set(0));
    }

    fn cell_visits() -> usize {
        CELLS_VISITED.with(|visited| visited.get())
    }

    fn reset_height_reads() {
        HEIGHTS_READ.with(|read| read.set(0));
    }

    fn height_reads() -> usize {
        HEIGHTS_READ.with(|read| read.get())
    }

    #[test]
    fn raycast_fuzz_matches_brute_force() {
        let field = fuzz_field();
        for (trial, ray) in fuzz_rays().into_iter().enumerate() {
            let fast = field.raycast(&ray).map(|h| h.distance);
            let slow = brute_force_raycast(&field, &ray);
            match (fast, slow) {
                (Some(a), Some(b)) => approx(a, b, 1.0e-3),
                (None, None) => {}
                other => panic!("trial {trial}: DDA/brute mismatch {other:?}"),
            }
        }
    }

    /// The DDA must be *cheaper*, not merely correct.
    ///
    /// For every ray of the shared fuzz set this compares the cells the real
    /// traversal examines (one cell = two triangles, via the test-only probe)
    /// against the triangles [`brute_force_raycast`] walks. Without this pin a
    /// refactor could quietly turn the DDA into a full sweep and every
    /// correctness test would still pass.
    #[test]
    fn raycast_dda_visits_fewer_candidates_than_brute_force() {
        let field = fuzz_field();
        let triangles = 2 * (field.resolution - 1) * (field.resolution - 1);

        let mut rays = 0usize;
        let mut hits = 0usize;
        let mut strictly_fewer = 0usize;
        let mut cells_total = 0usize;
        let mut cells_hit_total = 0usize;
        let mut worst_cells = 0usize;
        for (trial, ray) in fuzz_rays().into_iter().enumerate() {
            reset_cell_visits();
            let fast = field.raycast(&ray);
            let cells = cell_visits();
            rays += 1;
            cells_total += cells;
            worst_cells = worst_cells.max(cells);

            assert!(
                cells <= triangles,
                "trial {trial}: the DDA examined {cells} cells ({} triangles) but the \
                 brute-force reference only has {triangles} triangles — the fast path \
                 degenerated into a sweep",
                cells * 2
            );
            // Same ray, same answer: the cost comparison must not silently
            // compare different queries.
            let slow = brute_force_raycast(&field, &ray);
            assert_eq!(
                fast.is_some(),
                slow.is_some(),
                "trial {trial}: hit/miss disagreement between DDA and brute force"
            );
            if fast.is_some() {
                hits += 1;
                cells_hit_total += cells;
                if cells < triangles {
                    strictly_fewer += 1;
                }
            }
        }

        assert!(rays > 0 && hits > 0, "no hitting ray: the comparison is vacuous");
        assert!(
            strictly_fewer > 0,
            "the DDA never examined fewer candidates than the brute force"
        );
        // Concrete margin on the observed set: the average ray must touch far
        // fewer than half the brute force's triangles, and no ray may come near
        // a full sweep.
        assert!(
            cells_total * 2 < rays * triangles,
            "mean candidates: {:.2} cells ({} triangles) vs {triangles} brute-force \
             triangles over {rays} rays",
            cells_total as f64 / rays as f64,
            cells_total as f64 * 2.0 / rays as f64
        );
        assert!(
            worst_cells * 4 < triangles,
            "worst ray examined {worst_cells} cells ({} triangles) of {triangles} \
             ({:.3} of the brute-force DDA)",
            worst_cells * 2,
            worst_cells as f64 * 2.0 / triangles as f64
        );
        // Hitting rays are the interesting case: even they must stay well under
        // half the brute-force candidate count.
        assert!(
            cells_hit_total < hits * triangles / 2,
            "hitting rays examined {:.2} cells ({} triangles) on average vs {triangles} \
             brute-force triangles, over {hits} hitting rays ({strictly_fewer} of {rays} \
             rays examined strictly fewer than the full triangle set)",
            cells_hit_total as f64 / hits as f64,
            cells_hit_total as f64 * 2.0 / hits as f64
        );
    }

    /// The raycast cost must be bounded by the cells the ray crosses, not by
    /// the number of stored heights.
    ///
    /// `raycast_dda` used to call `bounds()` once per ray, and `bounds()` scans
    /// every height (O(N) on top of the traversal). The probe counts every
    /// height read from both `sample()` and `bounds()`, so a reintroduced scan
    /// fails here even though the DDA itself still visits few cells.
    #[test]
    fn raycast_height_reads_are_bounded_by_the_traversal() {
        let resolution = 256usize;
        let mut heights = Vec::with_capacity(resolution * resolution);
        for iz in 0..resolution {
            for ix in 0..resolution {
                heights.push(((ix * 7 + iz * 13) % 11) as f32 * 0.25);
            }
        }
        let field = Heightfield::new(Vec3::ZERO, resolution, 1.0, heights);

        // A DDA crosses at most `resolution - 1` cells per axis, and each cell
        // reads its four corners. No ray may come near the O(N) bounds scan.
        let per_ray_limit = 8 * resolution + 64;
        let mut worst = 0usize;
        let mut total = 0usize;
        let mut rays = 0usize;
        for (trial, ray) in fuzz_rays().into_iter().enumerate() {
            reset_height_reads();
            let _ = field.raycast(&ray);
            let reads = height_reads();
            worst = worst.max(reads);
            total += reads;
            rays += 1;
            assert!(
                reads <= per_ray_limit,
                "trial {trial}: raycast read {reads} heights, over the {per_ray_limit} \
                 bound implied by the traversal (field holds {})",
                field.heights.len()
            );
        }
        assert!(rays > 0);
        // Concrete margin: the mean ray must read a tiny fraction of the field,
        // so the pin fails loudly if the traversal ever degenerates.
        assert!(
            total < rays * field.heights.len() / 8,
            "mean height reads: {:.1} per ray vs {} stored heights",
            total as f64 / rays as f64,
            field.heights.len()
        );
        assert!(
            worst < field.heights.len() / 4,
            "worst ray read {worst} heights of {}",
            field.heights.len()
        );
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

    /// V2-01: far-edge sample rays at large world offsets used to miss because
    /// cell corners were built cumulatively while callers used `origin + k*cell`.
    #[test]
    fn raycast_far_edge_sample_rays_hit() {
        for &origin in &[-100.0f32, -10.0, 0.0, 10.0, 100.0, -10_000.0, 10_000.0] {
            for &cell in &[0.1f32, 1.0, 10.0] {
                let field = Heightfield::flat(Vec3::new(origin, 0.0, origin), 8, cell, 0.0);
                for k in 0..8 {
                    for j in 0..8 {
                        let p = Vec3::new(origin + k as f32 * cell, 5.0, origin + j as f32 * cell);
                        let ray = Ray::new(p, Vec3::DOWN);
                        assert!(
                            field.raycast(&ray).is_some(),
                            "miss at origin={origin} cell={cell} sample=({k},{j})"
                        );
                    }
                }
            }
        }
    }

    /// V2-03: a centre buried behind a steep triangle must resolve along the
    /// face normal with the true plane penetration, not a sideways edge normal.
    #[test]
    fn sphere_below_steep_slope_reports_true_exit() {
        let mut heights = Vec::new();
        for _z in 0..4 {
            for x in 0..4 {
                heights.push(x as f32 * 1000.0);
            }
        }
        let field = Heightfield::new(Vec3::ZERO, 4, 1.0, heights);
        let contact = field
            .sphere_contact(Vec3::new(1.2, 1199.5, 1.5), 1.0)
            .expect("buried sphere should contact");
        approx(contact.penetration, 1.0005, 1.0e-2);
        approx(contact.normal.x, -1.0, 1.0e-2);
        approx(contact.normal.y, 0.001, 1.0e-2);
        // Moving along the returned normal by the penetration must exit the
        // plane y = 1000x, i.e. g(p) = p.y - 1000 * p.x becomes positive.
        let exit = Vec3::new(1.2, 1199.5, 1.5) + contact.normal * contact.penetration;
        assert!(
            exit.y - 1000.0 * exit.x > 0.0,
            "normal does not exit the slope: {exit:?}"
        );
    }

    /// V2-04: the buried-box fallback must take the exact maximum over the
    /// footprint, including interior samples past the last cell index.
    #[test]
    fn buried_box_uses_exact_footprint_max() {
        let mut heights = vec![0.0; 9];
        heights[3 + 2] = 10.0; // sample (ix=2, iz=1): inside the footprint, past last cell
        let field = Heightfield::new(Vec3::ZERO, 3, 1.0, heights);
        let b = ColliderBox::new(Vec3::new(1.5, -3.0, 1.5), Vec3::splat(1.0));
        let contact = field.box_contact(&b).expect("buried box should contact");
        approx(contact.penetration, 14.0, 1.0e-3);
        approx(contact.normal.y, 1.0, 1.0e-4);
    }

    /// V2-05: the SAT axis skip used to be absolute (1e-8), so at cell 1e-9
    /// every triangle axis was dropped and a separated box reported a contact.
    #[test]
    fn box_sat_tiny_cells_no_false_positive() {
        let cell = 1.0e-9f32;
        // h00=0, h10=1, h01=0, h11=1 -> near-horizontal triangle normals.
        let field = Heightfield::new(Vec3::ZERO, 2, cell, vec![0.0, 1.0, 0.0, 1.0]);
        let b = ColliderBox::new(
            Vec3::new(0.0, 0.5, cell * 0.5),
            Vec3::new(cell * 0.1, 0.2, cell * 0.1),
        );
        assert!(
            field.box_contact(&b).is_none(),
            "separated box must not produce a contact at tiny cells"
        );
    }

    /// V2-06: the contact point must lie inside the box that produced it.
    #[test]
    fn box_contact_point_stays_within_box() {
        let mut lcg = 424242u32;
        let mut rand = |min: f32, max: f32| {
            lcg = lcg.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            min + (lcg as f32 / u32::MAX as f32) * (max - min)
        };
        let mut heights = Vec::new();
        for _ in 0..36 {
            heights.push(rand(0.0, 5.0));
        }
        let field = Heightfield::new(Vec3::ZERO, 6, 1.0, heights);
        let mut contacts = 0;
        for _ in 0..2000 {
            let center = Vec3::new(rand(0.0, 5.0), rand(-1.0, 6.0), rand(0.0, 5.0));
            let half = Vec3::new(rand(0.05, 1.0), rand(0.05, 1.0), rand(0.05, 1.0));
            let b = ColliderBox::new(center, half);
            if let Some(contact) = field.box_contact(&b) {
                contacts += 1;
                let slack = 1.0e-3;
                assert!(
                    (contact.point.x - center.x).abs() <= half.x + slack
                        && (contact.point.y - center.y).abs() <= half.y + slack
                        && (contact.point.z - center.z).abs() <= half.z + slack,
                    "contact {:?} outside box centre {center:?} half {half:?}",
                    contact.point
                );
            }
        }
        assert!(contacts > 0, "test scene produced no contacts");
    }

    /// V2-22: triangle normals must stay finite and unit at extreme scales.
    #[test]
    fn triangle_normals_survive_extreme_scales() {
        for &cell in &[1.0e-12f32, 1.0e-20] {
            let field = Heightfield::flat(Vec3::ZERO, 4, cell, 0.0);
            let n = field
                .normal_at(cell * 1.5, cell * 1.5)
                .expect("inside the field");
            approx(n.y, 1.0, 1.0e-4);
        }

        let field = Heightfield::new(Vec3::ZERO, 2, 1.0, vec![0.0, 1.0e38, 0.0, 1.0e38]);
        for (x, z) in [(0.25, 0.25), (0.75, 0.75), (0.9, 0.1)] {
            let n = field.normal_at(x, z).expect("inside the field");
            assert!(finite(n), "normal not finite: {n:?}");
            approx(n.length(), 1.0, 1.0e-3);
        }
    }

    /// V2-22 (remaining): the same surface at a different extent must give the
    /// same normal. The edge cross product scales as extent^2, so at 1e-30 it
    /// underflows f32 to zero and at 1e30 it overflows to infinity; the
    /// post-cross rescale then saw zero/inf and collapsed the normal to UP.
    /// A flat field cannot see this (UP is the right answer there), so the
    /// sweep uses a slope where the true normal is (-1, 1, 0)/sqrt(2) at every
    /// scale.
    #[test]
    fn triangle_normals_are_scale_invariant() {
        let expected = Vec3::new(-1.0, 1.0, 0.0).normalize();
        for exp in -30..=30 {
            let scale = 10.0f32.powi(exp);
            // h = x: a 45-degree plane, uniformly scaled.
            let mut heights = Vec::new();
            for _z in 0..4 {
                for x in 0..4 {
                    heights.push(x as f32 * scale);
                }
            }
            let field = Heightfield::new(Vec3::ZERO, 4, scale, heights);
            // Interior points on both triangles of a cell.
            for (x, z) in [(0.5f32, 0.25f32), (0.25, 0.5), (0.75, 0.75), (2.5, 1.5), (1.5, 2.5)] {
                let n = field
                    .normal_at(x * scale, z * scale)
                    .unwrap_or_else(|| panic!("scale {scale:e}: query ({x}, {z}) outside"));
                assert!(finite(n), "scale {scale:e}: non-finite normal {n:?}");
                approx(n.length(), 1.0, 1.0e-4);
                approx(n.x, expected.x, 1.0e-3);
                approx(n.y, expected.y, 1.0e-3);
                approx(n.z, expected.z, 1.0e-3);
            }
        }
    }

    /// V2-22: a triangle whose edges mix huge and tiny components has a
    /// well-defined normal, but the f32 cross terms cancel to zero (or
    /// overflow) before any post-cross rescale can help.
    #[test]
    fn triangle_normal_handles_mixed_magnitude_edges() {
        let a = Vec3::ZERO;
        // Edge components span 1e38 down to 1e-30.
        let b = Vec3::new(1.0e38, 1.0e-30, 0.0);
        let c = Vec3::new(1.0e38, 0.0, 1.0e-30);
        let n = triangle_normal(a, b, c);
        assert!(finite(n), "non-finite normal {n:?}");
        approx(n.length(), 1.0, 1.0e-3);
        // ab x ac = (1e-60, -1e8, -1e8): the y/z terms dominate.
        approx(n.x, 0.0, 1.0e-3);
        approx(n.y, -std::f32::consts::FRAC_1_SQRT_2, 1.0e-3);
        approx(n.z, -std::f32::consts::FRAC_1_SQRT_2, 1.0e-3);
    }

    /// V2-02: the height query footprint is strict, matching
    /// `TerrainChunk::contains_xz`, instead of extending 1e-3 cell past it.
    #[test]
    fn height_query_footprint_is_strict() {
        let field = Heightfield::flat(Vec3::ZERO, 4, 1.0, 2.0);
        assert_eq!(field.height_at(-0.0005, 1.5), None);
        assert_eq!(field.height_at(0.0, 1.5), Some(2.0));
        assert_eq!(field.height_at(3.0, 1.5), Some(2.0));
        assert_eq!(field.height_at(3.0005, 1.5), None);
    }

    /// V2-23: struct-literal construction and post-construction mutation
    /// (public fields) must not panic or produce non-finite contacts.
    #[test]
    fn public_fields_cannot_panic() {
        let empty = Heightfield {
            origin: Vec3::ZERO,
            resolution: 0,
            cell_size: 1.0,
            heights: Vec::new(),
        };
        assert_eq!(empty.extent(), 0.0);
        assert!(empty.height_at(0.0, 0.0).is_none());
        assert!(empty.normal_at(0.0, 0.0).is_none());
        assert!(empty.raycast(&Ray::new(Vec3::new(0.0, 5.0, 0.0), Vec3::DOWN)).is_none());
        assert!(empty.sphere_contact(Vec3::ZERO, 1.0).is_none());
        assert!(empty
            .box_contact(&ColliderBox::new(Vec3::ZERO, Vec3::ONE))
            .is_none());
        assert!(empty.bounds().min.y.is_finite());

        let mut field = Heightfield::flat(Vec3::ZERO, 4, 1.0, 0.0);
        field.heights[0] = f32::NAN;
        let bounds = field.bounds();
        assert!(bounds.min.y.is_finite() && bounds.max.y.is_finite());
        assert!(field.height_at(0.0, 0.0).is_none());
        let normal = field.normal_at(0.0, 0.0).unwrap();
        assert!(finite(normal));
        if let Some(contact) = field.sphere_contact(Vec3::new(0.2, 0.5, 0.2), 1.0) {
            assert!(finite(contact.normal) && contact.penetration.is_finite());
        }
        if let Some(contact) = field
            .box_contact(&ColliderBox::new(Vec3::new(0.5, 0.5, 0.5), Vec3::splat(0.5)))
        {
            assert!(finite(contact.normal) && contact.penetration.is_finite());
        }
    }

    /// F10 (qa-wave2-merges): at extreme world offsets the barycentric
    /// tolerance grew without bound (≈95 at offset 1e7, cell 0.1), accepting
    /// plane hits far outside the footprint. A ray one world unit past the
    /// far edge must miss.
    #[test]
    fn raycast_far_outside_footprint_still_misses_at_large_offsets() {
        let origin = Vec3::new(1.0e7, 0.0, 1.0e7);
        let field = Heightfield::flat(origin, 8, 0.1, 0.0);
        let extent = field.extent();
        let ray = Ray::new(
            Vec3::new(origin.x + extent + 1.0, 5.0, origin.z + extent * 0.5),
            Vec3::DOWN,
        );
        assert!(
            field.raycast(&ray).is_none(),
            "ray far outside the footprint must not hit"
        );
        // The tolerance itself stays bounded no matter how large the offset is.
        assert!(ray_barycentric_epsilon(1.0e7, 0.1) <= 0.25);
        assert!(ray_barycentric_epsilon(1.0e30, 1.0e-3) <= 0.25);
        assert!(ray_barycentric_epsilon(0.0, 1.0) < 0.25);
    }
}
