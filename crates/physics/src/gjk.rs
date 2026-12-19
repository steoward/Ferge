//! Convex narrowphase collision detection.
//!
//! Implements the Gilbert-Johnson-Keerthi (GJK) algorithm for intersection
//! testing and the Expanding Polytope Algorithm (EPA) for penetration depth
//! and contact normal.
//!
//! Shapes are described only by their support mapping — the farthest point in a
//! given direction. This is the minimal information GJK/EPA require, so any
//! convex shape (sphere, box, capsule, point cloud, convex hull) can be used.

use ow_math::Vec3;

/// 1/√3, defined locally because `f32::consts::FRAC_1_SQRT_3` is still unstable
/// on this toolchain. Used only to build the seed spread directions, so the
/// extra digits buy nothing — the exact value is recomputed where it matters.
#[allow(clippy::approx_constant)]
const FRAC_1_SQRT_3: f32 = 0.577_350_26;

/// Maximum simplex evolution iterations before giving up.
pub const GJK_MAX_ITERATIONS: usize = 64;

/// Maximum polytope expansion iterations before giving up. EPA normally
/// converges in a handful of steps; the budget is generous to absorb shapes
/// with many faces. Deep, nearly symmetric overlaps (concentric capsules or
/// spheres) tessellate slowly and need a few hundred expansions before the
/// closest face is accurate; a 64-step cap returned a normal pointing nearly
/// the wrong way for those.
pub const EPA_MAX_ITERATIONS: usize = 256;

/// Convergence threshold for EPA.
pub const EPA_TOLERANCE: f32 = 1e-3;

/// Number of support directions tried when rebuilding a degenerate seed.
const SEED_SPREAD_LEN: usize = 14;

/// A point in the Minkowski difference space, remembering which support point
/// of each shape produced it. Retaining the witness points is what lets EPA
/// reconstruct a contact normal without re-running the support function.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SupportPoint {
    /// `support_a(direction) - support_b(-direction)`
    pub vertex: Vec3,
    /// Witness point on shape A.
    pub support_a: Vec3,
    /// Witness point on shape B.
    pub support_b: Vec3,
}

impl SupportPoint {
    pub fn new(vertex: Vec3, support_a: Vec3, support_b: Vec3) -> Self {
        Self {
            vertex,
            support_a,
            support_b,
        }
    }
}

/// Something that can answer "what is the farthest point you have in this
/// direction?". This is the only contract GJK/EPA need.
pub trait SupportGeometry {
    fn support(&self, direction: Vec3) -> Vec3;

    /// Optional primitive description. When both shapes expose one, `collide`
    /// can take an exact analytic path instead of GJK/EPA (the same
    /// specialization RAGE applies to its `phBoundSphere`/`phBoundBox` types).
    fn primitive(&self) -> Option<Primitive> {
        None
    }
}

/// A primitive shape that has an exact contact routine.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Primitive {
    Sphere { center: Vec3, radius: f32 },
    Box { center: Vec3, half_extents: Vec3 },
    Capsule { point_a: Vec3, point_b: Vec3, radius: f32 },
}

/// Spherical support: the farthest point is the centre plus the radius along
/// the direction.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SphereSupport {
    pub center: Vec3,
    pub radius: f32,
}

impl SphereSupport {
    pub fn new(center: Vec3, radius: f32) -> Self {
        Self { center, radius }
    }
}

impl SupportGeometry for SphereSupport {
    fn support(&self, direction: Vec3) -> Vec3 {
        let d = direction.normalize();
        // Match `primitive()`: a negative radius is handled as its magnitude,
        // so GJK and the analytic path describe the same shape.
        let r = self.radius.abs();
        self.center + Vec3::new(d.x * r, d.y * r, d.z * r)
    }

    fn primitive(&self) -> Option<Primitive> {
        Some(Primitive::Sphere {
            center: self.center,
            radius: self.radius.abs(),
        })
    }
}

/// A convex hull stored as a point cloud. The support function scans every
/// vertex — O(n) but exact, and adequate for hulls up to a few thousand
/// vertices (real hulls are far smaller, typically < 64 faces).
#[derive(Debug, Clone, PartialEq)]
pub struct ConvexHull {
    pub center: Vec3,
    pub points: Vec<Vec3>,
}

impl ConvexHull {
    /// Builds a hull from world-space points.
    pub fn new(points: Vec<Vec3>) -> Self {
        let center = if points.is_empty() {
            Vec3::ZERO
        } else {
            let mut c = Vec3::ZERO;
            for p in &points {
                c += *p;
            }
            Vec3::new(
                c.x / points.len() as f32,
                c.y / points.len() as f32,
                c.z / points.len() as f32,
            )
        };
        Self { center, points }
    }

    /// Builds a cube centred at the origin with the given half-extent — handy
    /// for tests and for box colliders that need a hull representation.
    pub fn unit_cube(center: Vec3, half: f32) -> Self {
        let h = half.abs();
        Self::new(vec![
            center + Vec3::new(-h, -h, -h),
            center + Vec3::new(h, -h, -h),
            center + Vec3::new(-h, h, -h),
            center + Vec3::new(h, h, -h),
            center + Vec3::new(-h, -h, h),
            center + Vec3::new(h, -h, h),
            center + Vec3::new(-h, h, h),
            center + Vec3::new(h, h, h),
        ])
    }

    pub fn vertex_count(&self) -> usize {
        self.points.len()
    }

    /// Radius of the smallest sphere centred at the centroid containing every
    /// vertex. Used as a conservative bounding radius for early rejection.
    pub fn bounding_radius(&self) -> f32 {
        self.points
            .iter()
            .map(|p| (*p - self.center).length())
            .fold(0.0f32, f32::max)
    }
}

impl SupportGeometry for ConvexHull {
    fn support(&self, direction: Vec3) -> Vec3 {
        if self.points.is_empty() {
            return self.center;
        }
        let mut best = self.points[0];
        let mut best_dot = best.dot(&direction);
        for p in &self.points[1..] {
            let d = p.dot(&direction);
            if d > best_dot {
                best_dot = d;
                best = *p;
            }
        }
        best
    }
}

/// An axis-aligned box. Its support point is exact and O(1).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BoxSupport {
    pub center: Vec3,
    pub half_extents: Vec3,
}

impl BoxSupport {
    pub fn new(center: Vec3, half_extents: Vec3) -> Self {
        Self {
            center,
            half_extents: Vec3::new(
                half_extents.x.abs(),
                half_extents.y.abs(),
                half_extents.z.abs(),
            ),
        }
    }
}

impl SupportGeometry for BoxSupport {
    fn support(&self, direction: Vec3) -> Vec3 {
        let s = Vec3::new(
            if direction.x >= 0.0 {
                self.half_extents.x
            } else {
                -self.half_extents.x
            },
            if direction.y >= 0.0 {
                self.half_extents.y
            } else {
                -self.half_extents.y
            },
            if direction.z >= 0.0 {
                self.half_extents.z
            } else {
                -self.half_extents.z
            },
        );
        self.center + s
    }

    fn primitive(&self) -> Option<Primitive> {
        Some(Primitive::Box {
            center: self.center,
            half_extents: Vec3::new(
                self.half_extents.x.abs(),
                self.half_extents.y.abs(),
                self.half_extents.z.abs(),
            ),
        })
    }
}

/// A capsule as two hemispheres joined by a cylinder.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CapsuleSupport {
    pub point_a: Vec3,
    pub point_b: Vec3,
    pub radius: f32,
}

impl CapsuleSupport {
    pub fn new(point_a: Vec3, point_b: Vec3, radius: f32) -> Self {
        Self {
            point_a,
            point_b,
            radius,
        }
    }
}

impl SupportGeometry for CapsuleSupport {
    fn support(&self, direction: Vec3) -> Vec3 {
        let d = direction.normalize();
        let r = self.radius.abs();
        let a = self.point_a + d * r;
        let b = self.point_b + d * r;
        if a.dot(&direction) >= b.dot(&direction) {
            a
        } else {
            b
        }
    }

    fn primitive(&self) -> Option<Primitive> {
        Some(Primitive::Capsule {
            point_a: self.point_a,
            point_b: self.point_b,
            radius: self.radius.abs(),
        })
    }
}

/// A degenerate single point. Useful as an immutable body type.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PointSupport {
    pub point: Vec3,
}

impl SupportGeometry for PointSupport {
    fn support(&self, _direction: Vec3) -> Vec3 {
        self.point
    }
}

/// Computes the support point of the Minkowski difference `A - B` along
/// `direction`: the farthest point of A along `direction` paired with the
/// farthest point of B along `-direction`.
pub fn minkowski_support(
    a: &impl SupportGeometry,
    b: &impl SupportGeometry,
    direction: Vec3,
) -> SupportPoint {
    let sa = a.support(direction);
    let sb = b.support(-direction);
    SupportPoint::new(Vec3::new(sa.x - sb.x, sa.y - sb.y, sa.z - sb.z), sa, sb)
}

/// A growing simplex of up to four points. Index 0 always holds the most
/// recently added point.
#[derive(Debug, Clone, Copy)]
pub struct Simplex {
    points: [SupportPoint; 4],
    count: usize,
}

impl Simplex {
    pub fn new() -> Self {
        let zero = SupportPoint::new(Vec3::ZERO, Vec3::ZERO, Vec3::ZERO);
        Self {
            points: [zero; 4],
            count: 0,
        }
    }

    pub fn count(&self) -> usize {
        self.count
    }

    /// Inserts `p` at index 0, shifting existing points up.
    pub fn push_front(&mut self, p: SupportPoint) {
        if self.count >= 4 {
            self.count = 3;
        }
        for i in (1..=self.count).rev() {
            self.points[i] = self.points[i - 1];
        }
        self.points[0] = p;
        if self.count < 4 {
            self.count += 1;
        }
    }
}

impl Default for Simplex {
    fn default() -> Self {
        Self::new()
    }
}

/// Result of a GJK query.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum GjkResult {
    /// Shapes are separated by `distance`.
    Separated { distance: f32 },
    /// Shapes intersect.
    Intersecting,
    /// The iteration budget was exhausted; the answer is unknown.
    Exhausted,
}

/// Interior-point estimate used to seed the first search direction. Averaging
/// support points over the basis vectors yields a point inside any convex set.
fn interior_point(g: &impl SupportGeometry) -> Vec3 {
    let mut sum = Vec3::ZERO;
    let basis = [Vec3::RIGHT, Vec3::UP, Vec3::FORWARD];
    for d in basis {
        let s = g.support(d);
        sum += s;
    }
    Vec3::new(sum.x / 3.0, sum.y / 3.0, sum.z / 3.0)
}

/// Closest point to `p` on the boundary edges of the triangle `(a, b, c)`.
/// Used when the triangle is degenerate and the area-based barycentric solve
/// below would divide by zero.
fn closest_point_on_triangle_edges(p: Vec3, a: Vec3, b: Vec3, c: Vec3) -> Vec3 {
    let mut best = closest_point_on_segment(p, a, b);
    let mut best_d = (best - p).length_squared();
    for q in [
        closest_point_on_segment(p, a, c),
        closest_point_on_segment(p, b, c),
    ] {
        let d = (q - p).length_squared();
        if d < best_d {
            best_d = d;
            best = q;
        }
    }
    best
}

/// Closest point to `p` on the triangle `(a, b, c)` (Ericson, *Real-Time
/// Collision Detection*, section 5.1.5).
fn closest_point_on_triangle(p: Vec3, a: Vec3, b: Vec3, c: Vec3) -> Vec3 {
    let ab = b - a;
    let ac = c - a;
    if ab.cross(ac).length() == 0.0 {
        return closest_point_on_triangle_edges(p, a, b, c);
    }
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

    let denom = va + vb + vc;
    if denom <= 0.0 || !denom.is_finite() {
        return closest_point_on_triangle_edges(p, a, b, c);
    }
    let inv = 1.0 / denom;
    let v = vb * inv;
    let w = vc * inv;
    a + ab * v + ac * w
}

/// Closest point to `p` on the segment `(a, b)`.
///
/// The parameter is computed in `f64`: `|ab|^2` overflows `f32` at spans above
/// ~1.8e19 and endpoint subtraction at ~3.4e38, which used to snap the answer
/// to `a` regardless of the true closest point (qa-wave15-merges F8).
fn closest_point_on_segment(p: Vec3, a: Vec3, b: Vec3) -> Vec3 {
    let ab = [
        b.x as f64 - a.x as f64,
        b.y as f64 - a.y as f64,
        b.z as f64 - a.z as f64,
    ];
    let denom = ab[0] * ab[0] + ab[1] * ab[1] + ab[2] * ab[2];
    if denom <= 0.0 || !denom.is_finite() {
        return a;
    }
    let pa = [
        p.x as f64 - a.x as f64,
        p.y as f64 - a.y as f64,
        p.z as f64 - a.z as f64,
    ];
    let t = ((pa[0] * ab[0] + pa[1] * ab[1] + pa[2] * ab[2]) / denom).clamp(0.0, 1.0);
    if !t.is_finite() {
        return a;
    }
    Vec3::new(
        (a.x as f64 + ab[0] * t) as f32,
        (a.y as f64 + ab[1] * t) as f32,
        (a.z as f64 + ab[2] * t) as f32,
    )
}

/// Closest point to `p` on the tetrahedron `(a, b, c, d)`.
fn closest_point_on_tetrahedron(p: Vec3, v: [Vec3; 4]) -> Vec3 {
    let faces = [
        (0usize, 1usize, 2usize, 3usize),
        (0, 2, 3, 1),
        (0, 3, 1, 2),
        (1, 3, 2, 0),
    ];
    // A degenerate (flat) tetrahedron has no interior. Requiring a meaningful
    // volume keeps duplicated GJK vertices from claiming the origin lies
    // inside a zero-volume simplex.
    let volume = (v[1] - v[0]).dot(&(v[2] - v[0]).cross(v[3] - v[0])) as f64;
    let scale = [v[1] - v[0], v[2] - v[0], v[3] - v[0]]
        .iter()
        .map(|e| e.length() as f64)
        .fold(0.0f64, f64::max);
    let mut inside = scale > 0.0 && volume.abs() > 1e-6 * scale * scale * scale;
    if inside {
        // `p` is inside when it lies on the same side of every face as the
        // opposite vertex.
        for (a, b, c, opposite) in faces {
            let n = (v[b] - v[a]).cross(v[c] - v[a]);
            let side_p = n.dot(&(p - v[a]));
            let side_opposite = n.dot(&(v[opposite] - v[a]));
            if side_p != 0.0
                && side_opposite != 0.0
                && (side_p > 0.0) != (side_opposite > 0.0)
            {
                inside = false;
            }
        }
    }
    if inside {
        return p;
    }
    let mut best = v[0];
    let mut best_d = f32::INFINITY;
    for (a, b, c, _) in faces {
        let q = closest_point_on_triangle(p, v[a], v[b], v[c]);
        let d = (q - p).length_squared();
        if d < best_d {
            best_d = d;
            best = q;
        }
    }
    best
}

/// Reduces the simplex to the smallest sub-simplex that contains the point
/// closest to the origin, and returns that point. Checking every subset is
/// cheap (at most 15 of them) and avoids the mis-reductions a hand-written
/// Voronoi case analysis can make on near-degenerate simplices.
fn reduce_simplex(simplex: &mut Simplex) -> Vec3 {
    let n = simplex.count();
    if n <= 1 {
        return if n == 1 { simplex.points[0].vertex } else { Vec3::ZERO };
    }

    let mut best_mask = 1u32;
    let mut best = simplex.points[0].vertex;
    let mut best_d = best.length_squared();
    // `Simplex::points` is `Copy`, so the loop iterates a snapshot and does not
    // borrow `simplex` while `best`/`kept` are being built from it.
    let points = simplex.points;
    for mask in 1u32..(1u32 << n) {
        let mut pts = [Vec3::ZERO; 4];
        let mut len = 0usize;
        for (i, p) in points.iter().take(n).enumerate() {
            if mask & (1 << i) != 0 {
                pts[len] = p.vertex;
                len += 1;
            }
        }
        let q = match len {
            1 => pts[0],
            2 => closest_point_on_segment(Vec3::ZERO, pts[0], pts[1]),
            3 => closest_point_on_triangle(Vec3::ZERO, pts[0], pts[1], pts[2]),
            _ => closest_point_on_tetrahedron(Vec3::ZERO, pts),
        };
        let d = q.length_squared();
        let better = d < best_d - 1e-12 * (1.0 + best_d);
        let tie_and_smaller = (d - best_d).abs() <= 1e-12 * (1.0 + best_d)
            && mask.count_ones() < best_mask.count_ones();
        if better || tie_and_smaller {
            best_d = d;
            best = q;
            best_mask = mask;
        }
    }

    let mut kept = [points[0]; 4];
    let mut len = 0usize;
    for (i, p) in points.iter().take(n).enumerate() {
        if best_mask & (1 << i) != 0 {
            kept[len] = *p;
            len += 1;
        }
    }
    simplex.points[..len].copy_from_slice(&kept[..len]);
    simplex.count = len;
    best
}

/// Runs GJK, returning whether the shapes are separated, intersecting, or
/// inconclusive. The witness points of the final simplex are kept so callers
/// can derive a contact.
pub fn gjk<A: SupportGeometry, B: SupportGeometry>(a: &A, b: &B) -> (GjkResult, Simplex) {
    // Seed the direction along the line between the two shapes.
    let mut direction = interior_point(b) - interior_point(a);
    if direction.length_squared() < 1e-12 {
        direction = Vec3::RIGHT;
    }

    let mut simplex = Simplex::new();
    simplex.push_front(minkowski_support(a, b, direction));

    // Classic GJK distance loop: keep the closest point `v` of the simplex to
    // the origin, probe the support in `-v`, and stop once that support cannot
    // cross the plane through `v` normal to it. The search direction is not a
    // unit vector, so its length is not the separation distance.
    for _ in 0..GJK_MAX_ITERATIONS {
        let v = reduce_simplex(&mut simplex);
        let vv = v.length_squared();
        if !vv.is_finite() {
            return (GjkResult::Exhausted, simplex);
        }
        if vv < 1e-12 {
            // The origin lies on the simplex, which is part of the Minkowski
            // difference: the shapes touch or overlap. (Absolute threshold:
            // for shapes below ~1e-6 this is deliberately conservative and
            // classifies near-coincident tiny shapes as touching.)
            return (GjkResult::Intersecting, simplex);
        }

        let direction = -v;
        let p = minkowski_support(a, b, direction);
        // `v` is the closest point of the whole Minkowski difference when the
        // support in direction `-v` does not pass the plane through `v`
        // normal to it, i.e. p·(-v) <= -|v|^2 (with a small relative slack).
        if p.vertex.dot(&direction) <= -vv * (1.0 - 1e-3) {
            return (GjkResult::Separated { distance: v.length() }, simplex);
        }

        simplex.push_front(p);
    }

    (GjkResult::Exhausted, simplex)
}

/// Whether two convex shapes intersect.
pub fn gjk_intersects<A: SupportGeometry, B: SupportGeometry>(a: &A, b: &B) -> bool {
    matches!(gjk(a, b).0, GjkResult::Intersecting)
}

/// Separation distance between two convex shapes, or `None` when they
/// intersect or the query is inconclusive.
pub fn gjk_distance<A: SupportGeometry, B: SupportGeometry>(a: &A, b: &B) -> Option<f32> {
    match gjk(a, b).0 {
        GjkResult::Separated { distance } => Some(distance),
        _ => None,
    }
}

/// A triangle face of the EPA polytope.
#[derive(Debug, Clone, Copy, PartialEq)]
struct EpaFace {
    a: usize,
    b: usize,
    c: usize,
    normal: Vec3,
    distance: f32,
}

/// Face winding patterns of a tetrahedron given four vertex indices.
const TETRA_FACES: [(usize, usize, usize); 4] = [(0, 1, 2), (0, 2, 3), (0, 3, 1), (1, 3, 2)];

/// Support directions used to rebuild a degenerate seed. The first four are
/// the vertices of a regular tetrahedron, deliberately not axis-aligned so no
/// face plane can pass through the origin — the failure mode of an
/// axis-aligned seed on symmetric shapes.
const SEED_SPREAD: [Vec3; 14] = [
    Vec3::new(FRAC_1_SQRT_3, FRAC_1_SQRT_3, FRAC_1_SQRT_3),
    Vec3::new(FRAC_1_SQRT_3, -FRAC_1_SQRT_3, -FRAC_1_SQRT_3),
    Vec3::new(-FRAC_1_SQRT_3, FRAC_1_SQRT_3, -FRAC_1_SQRT_3),
    Vec3::new(-FRAC_1_SQRT_3, -FRAC_1_SQRT_3, FRAC_1_SQRT_3),
    Vec3::new(1.0, 0.0, 0.0),
    Vec3::new(0.0, 1.0, 0.0),
    Vec3::new(0.0, 0.0, 1.0),
    Vec3::new(-1.0, 0.0, 0.0),
    Vec3::new(0.0, -1.0, 0.0),
    Vec3::new(0.0, 0.0, -1.0),
    Vec3::new(std::f32::consts::FRAC_1_SQRT_2, std::f32::consts::FRAC_1_SQRT_2, 0.0),
    Vec3::new(-std::f32::consts::FRAC_1_SQRT_2, std::f32::consts::FRAC_1_SQRT_2, 0.0),
    Vec3::new(0.0, std::f32::consts::FRAC_1_SQRT_2, std::f32::consts::FRAC_1_SQRT_2),
    Vec3::new(FRAC_1_SQRT_3, FRAC_1_SQRT_3, -FRAC_1_SQRT_3),
];

/// A convex polytope: vertices plus a consistently-wound closed surface of
/// triangular faces. Winding and normal agree, so the boundary-edge stitching
/// in `expand` stays valid; once the polytope encloses the origin, the normals
/// point away from it.
struct Polytope {
    verts: Vec<SupportPoint>,
    faces: Vec<EpaFace>,
    // Expansion scratch, reused across `expand` calls so the steady-state EPA
    // loop does not allocate: the surviving faces, the removed-face indices,
    // the directed boundary edges (in traversal order and sorted for lookup)
    // and one accept mark per distinct edge.
    kept: Vec<EpaFace>,
    removed: Vec<usize>,
    edges: Vec<(usize, usize)>,
    sorted_edges: Vec<(usize, usize)>,
    accepted: Vec<bool>,
}

impl Polytope {
    /// Builds a tetrahedron from exactly four vertices. Returns `None` if the
    /// points are degenerate (fewer than four, coplanar, or a zero-area face).
    fn from_vertices(mut verts: Vec<SupportPoint>) -> Option<Self> {
        if verts.len() < 4 {
            return None;
        }

        // Normalise the tetrahedron's orientation so the fixed face table can
        // be wound outward consistently. Flipping each face's normal against
        // the origin instead (as this used to do) leaves the winding
        // inconsistent whenever the origin is outside the seed, which breaks
        // the boundary-edge stitching in `expand`.
        let volume = (verts[1].vertex - verts[0].vertex).dot(
            &(verts[2].vertex - verts[0].vertex).cross(verts[3].vertex - verts[0].vertex),
        );
        if !volume.is_finite() || volume == 0.0 {
            return None;
        }
        if volume < 0.0 {
            verts.swap(1, 2);
        }

        let mut faces: Vec<EpaFace> = Vec::with_capacity(4);
        for (a, b, c) in TETRA_FACES {
            // The table is inward-wound for a positively oriented tetrahedron.
            let (b, c) = (c, b);
            let normal = face_normal(&verts, a, b, c)?;
            let distance = normal.dot(&verts[a].vertex);
            faces.push(EpaFace {
                a,
                b,
                c,
                normal,
                distance,
            });
        }

        Some(Self {
            verts,
            faces,
            kept: Vec::new(),
            removed: Vec::new(),
            edges: Vec::new(),
            sorted_edges: Vec::new(),
            accepted: Vec::new(),
        })
    }

    /// Whether the polytope is geometrically usable: faces exist, none is
    /// zero-area, and every face is a real distance from the origin.
    fn is_valid(&self) -> bool {
        !self.faces.is_empty()
            && self
                .faces
                .iter()
                .all(|f| f.normal.length() > 1e-4 && f.distance.is_finite())
    }

    /// Whether the origin is strictly inside: every face a positive distance
    /// away. This is the property EPA's main loop needs, and it is repaired by
    /// the growth phase when the seed is degenerate.
    fn encloses_origin(&self) -> bool {
        !self.faces.is_empty() && self.faces.iter().all(|f| f.distance > 0.0)
    }

    /// Characteristic size of the polytope (largest distance from its
    /// centroid). Tolerances scale with it so micrometre-sized shapes are not
    /// swallowed by an absolute millimetre threshold.
    fn extent(&self) -> f32 {
        let mut centroid = Vec3::ZERO;
        for v in &self.verts {
            centroid += v.vertex;
        }
        centroid = centroid / self.verts.len() as f32;
        self.verts
            .iter()
            .map(|v| (v.vertex - centroid).length())
            .fold(0.0f32, f32::max)
    }

    /// Scale-relative version of [`EPA_TOLERANCE`] for a face at `distance`.
    fn tolerance(distance: f32) -> f32 {
        EPA_TOLERANCE * distance.abs().max(f32::MIN_POSITIVE)
    }

    /// Finds the face closest to the origin, returning its index and distance.
    fn closest_face(&self) -> (usize, f32) {
        let mut best = 0usize;
        let mut best_d = f32::INFINITY;
        for (i, f) in self.faces.iter().enumerate() {
            if f.distance < best_d {
                best_d = f.distance;
                best = i;
            }
        }
        (best, best_d)
    }

    /// Removes every face visible from the support point taken along face
    /// `i`'s normal, and stitches the resulting hole. Returns `false` when
    /// nothing could be expanded.
    fn expand<A: SupportGeometry, B: SupportGeometry>(
        &mut self,
        a: &A,
        b: &B,
        i: usize,
    ) -> bool {
        let normal = self.faces[i].normal;
        let new_point = minkowski_support(a, b, normal);

        let must_grow = new_point.vertex.dot(&normal) - self.faces[i].distance
            > Self::tolerance(self.faces[i].distance);
        if !must_grow {
            return false;
        }

        // Partition first; `self.faces` is left untouched until the new
        // surface is known to be valid, so no defensive clone is needed. The
        // scratch vectors are cleared (not freed) and refilled, so a repeated
        // expansion performs no heap work once they have grown.
        self.kept.clear();
        self.removed.clear();
        for (index, &f) in self.faces.iter().enumerate() {
            let to_point = new_point.vertex - self.verts[f.a].vertex;
            if to_point.dot(&f.normal) > 0.0 {
                self.removed.push(index);
            } else {
                self.kept.push(f);
            }
        }

        if self.removed.is_empty() {
            return false;
        }

        // Boundary edges are directed edges of removed faces whose reverse
        // direction does not also belong to a removed face. A consistently
        // wound closed surface has each shared interior edge once in each
        // direction, so boundary edges appear exactly once. Edges are kept in
        // traversal order (the stitched face order is part of the result) and
        // a sorted copy answers the reverse-edge and duplicate queries by
        // binary search instead of the former linear scans.
        self.edges.clear();
        for &index in &self.removed {
            let f = self.faces[index];
            self.edges
                .extend_from_slice(&[(f.a, f.b), (f.b, f.c), (f.c, f.a)]);
        }
        self.sorted_edges.clear();
        self.sorted_edges.extend_from_slice(&self.edges);
        self.sorted_edges.sort_unstable();
        self.sorted_edges.dedup();
        self.accepted.clear();
        self.accepted.resize(self.sorted_edges.len(), false);

        let new_index = self.verts.len();
        self.verts.push(new_point);

        // The new face must traverse the shared boundary edge in the opposite
        // direction to the surviving neighbour that already owns it. If the
        // removed face traversed it `from -> to`, the new face must traverse
        // it `to -> from`, so the new triangle is wound `(to, N, from)`.
        for &(from, to) in &self.edges {
            if self.sorted_edges.binary_search(&(to, from)).is_ok() {
                continue;
            }
            let Ok(slot) = self.sorted_edges.binary_search(&(from, to)) else {
                continue;
            };
            if self.accepted[slot] {
                continue;
            }
            self.accepted[slot] = true;
            if from == new_index || to == new_index {
                continue;
            }
            match face_normal(&self.verts, to, new_index, from) {
                Some(n) => self.kept.push(EpaFace {
                    a: to,
                    b: new_index,
                    c: from,
                    distance: n.dot(&self.verts[to].vertex),
                    normal: n,
                }),
                None => continue,
            }
        }

        // Safety net: a valid closed polytope always has at least four faces.
        // If stitching produced fewer, the configuration was degenerate —
        // restore the previous surface and report failure rather than risk a
        // bogus contact from a broken mesh.
        if self.kept.len() < 4 {
            return false;
        }

        // The stitched surface becomes the live one; the old faces become the
        // next call's scratch.
        std::mem::swap(&mut self.faces, &mut self.kept);
        true
    }
}

impl EpaFace {
    /// Average of the three witness points on shape A for this face.
    fn centroid_a(&self, verts: &[SupportPoint]) -> Vec3 {
        (verts[self.a].support_a + verts[self.b].support_a + verts[self.c].support_a) / 3.0
    }

    /// Average of the three witness points on shape B for this face.
    fn centroid_b(&self, verts: &[SupportPoint]) -> Vec3 {
        (verts[self.a].support_b + verts[self.b].support_b + verts[self.c].support_b) / 3.0
    }
}

/// Unit normal of the triangle `(a, b, c)` following its winding. Returns
/// `None` for a zero-area or non-finite triangle.
fn face_normal(verts: &[SupportPoint], a: usize, b: usize, c: usize) -> Option<Vec3> {
    let va = verts[a].vertex;
    let n = (verts[b].vertex - va).cross(verts[c].vertex - va);
    let len = n.length();
    if len == 0.0 || !len.is_finite() {
        return None;
    }
    Some(n / len)
}

/// Builds a valid seed polytope for EPA. Prefers the GJK simplex when it is
/// non-degenerate, otherwise rebuilds from spread support directions.
fn build_seed_polytope<A: SupportGeometry, B: SupportGeometry>(
    a: &A,
    b: &B,
    seed: &Simplex,
) -> Option<Polytope> {
    let from_simplex = Polytope::from_vertices(
        (0..seed.count())
            .map(|i| SupportPoint {
                vertex: seed.points[i].vertex,
                support_a: seed.points[i].support_a,
                support_b: seed.points[i].support_b,
            })
            .collect(),
    );
    if let Some(p) = from_simplex {
        if p.is_valid() {
            return Some(p);
        }
    }

    // Rebuild from spread directions, deduplicating as we go. The dedup
    // tolerance is relative to the sampled extent so a tiny (but non-point)
    // shape keeps four distinct support points instead of collapsing to one.
    let samples: Vec<SupportPoint> = SEED_SPREAD
        .iter()
        .take(SEED_SPREAD_LEN)
        .map(|d| minkowski_support(a, b, *d))
        .collect();
    let mut centroid = Vec3::ZERO;
    for p in &samples {
        centroid += p.vertex;
    }
    centroid = centroid / samples.len() as f32;
    let scale = samples
        .iter()
        .map(|p| (p.vertex - centroid).length())
        .fold(0.0f32, f32::max);
    let eps = (scale * 1e-5).max(f32::MIN_POSITIVE);

    let mut distinct: Vec<SupportPoint> = Vec::new();
    for p in samples {
        if distinct.len() >= 4 {
            break;
        }
        if distinct.iter().all(|q| (q.vertex - p.vertex).length() > eps) {
            distinct.push(p);
        }
    }

    let p = Polytope::from_vertices(distinct.clone());
    if p.is_some() && p.as_ref().unwrap().is_valid() {
        p
    } else {
        None
    }
}

/// Contact for a flat (zero-volume) Minkowski difference, which EPA cannot
/// seed with a tetrahedron.
///
/// A flat overlap separates with zero depth along the plane normal, so depth
/// is `0` and the normal is that plane normal. The witness pair is the closest
/// boundary point of the sampled Minkowski polygon to the origin, interpolated
/// back onto each shape: `point_a` lies on A, `point_b` on B, and
/// `point_a - point_b` is that closest point.
///
/// Returns `None` when the sampled supports are not flat, are not finite, or
/// the origin is outside the sampled polygon: separated shapes must never be
/// reported as a contact. The sampled polygon is a subset of the true
/// Minkowski difference, so a positive answer is always a real overlap.
fn flat_seed_contact<A: SupportGeometry, B: SupportGeometry>(
    a: &A,
    b: &B,
    seed: &Simplex,
) -> Option<Contact> {
    // Fold the GJK seed into the sample set: every simplex point is already a
    // point of the Minkowski difference, and when GJK reported `Intersecting`
    // the reduced simplex contains the origin, which keeps the containment
    // check below from rejecting a genuine overlap.
    let mut samples: Vec<SupportPoint> = Vec::with_capacity(SEED_SPREAD_LEN + seed.count());
    samples.extend((0..seed.count()).map(|i| seed.points[i]));
    samples.extend(
        SEED_SPREAD
            .iter()
            .take(SEED_SPREAD_LEN)
            .map(|d| minkowski_support(a, b, *d)),
    );
    let finite = |v: Vec3| v.x.is_finite() && v.y.is_finite() && v.z.is_finite();
    if samples
        .iter()
        .any(|p| !finite(p.vertex) || !finite(p.support_a) || !finite(p.support_b))
    {
        return None;
    }

    let mut centroid = Vec3::ZERO;
    for p in &samples {
        centroid += p.vertex;
    }
    centroid = centroid / samples.len() as f32;

    // Plane normal: the largest cross product of centroid-relative offsets.
    let mut normal = Vec3::ZERO;
    let mut best = 0.0f32;
    for i in 0..samples.len() {
        for j in (i + 1)..samples.len() {
            let n = (samples[i].vertex - centroid).cross(samples[j].vertex - centroid);
            let len = n.length();
            if len > best {
                best = len;
                normal = n / len;
            }
        }
    }
    let extent = samples
        .iter()
        .map(|p| (p.vertex - centroid).length())
        .fold(0.0f32, f32::max);

    if best == 0.0 {
        // Collinear or coincident supports: the Minkowski difference has no
        // area, so there is no reliable plane normal or depth here. Keep the
        // historical `None` rather than invent a contact.
        return None;
    }
    if samples
        .iter()
        .any(|p| (p.vertex - centroid).dot(&normal).abs() > 1.0e-6 * extent)
    {
        // Not flat: this helper has no answer, and the caller's `None` stands.
        return None;
    }
    // The fitted plane must also pass through the origin. A flat Minkowski
    // difference that misses it means the shapes are separated along the
    // plane normal (e.g. two parallel coplanar-in-projection squares with a
    // gap between their planes).
    let tolerance = 1.0e-6 * extent;
    if centroid.dot(&normal).abs() > tolerance {
        return None;
    }

    // Project to the plane and find the closest point of the sampled
    // polygon's convex hull boundary to the origin.
    let helper = if normal.x.abs() <= normal.y.abs() && normal.x.abs() <= normal.z.abs() {
        Vec3::RIGHT
    } else if normal.y.abs() <= normal.z.abs() {
        Vec3::UP
    } else {
        Vec3::FORWARD
    };
    let u = (helper - normal * helper.dot(&normal)).normalize();
    let w = normal.cross(u);
    let project = |v: Vec3| {
        let d = v - centroid;
        (d.dot(&u), d.dot(&w))
    };
    // The projection is centroid-relative, so the Minkowski origin is not
    // `(0, 0)` in these coordinates. Everything below (containment and the
    // closest boundary point) is measured from the origin, which is what the
    // contact witnesses must encode.
    let origin = project(Vec3::ZERO);
    let pts: Vec<(f32, f32)> = samples.iter().map(|p| project(p.vertex)).collect();

    // Monotone-chain convex hull over the projected points.
    let mut order: Vec<usize> = (0..pts.len()).collect();
    order.sort_by(|&i, &j| {
        pts[i]
            .0
            .total_cmp(&pts[j].0)
            .then(pts[i].1.total_cmp(&pts[j].1))
    });
    let cross = |o: usize, i: usize, j: usize| {
        (pts[i].0 - pts[o].0) * (pts[j].1 - pts[o].1)
            - (pts[i].1 - pts[o].1) * (pts[j].0 - pts[o].0)
    };
    let mut hull: Vec<usize> = Vec::new();
    for &i in &order {
        while hull.len() >= 2 && cross(hull[hull.len() - 2], hull[hull.len() - 1], i) <= 0.0 {
            hull.pop();
        }
        hull.push(i);
    }
    let lower = hull.len() + 1;
    for &i in order.iter().rev().skip(1) {
        while hull.len() >= lower && cross(hull[hull.len() - 2], hull[hull.len() - 1], i) <= 0.0 {
            hull.pop();
        }
        hull.push(i);
    }
    hull.pop();

    // Overlap check: the origin must lie inside (or on) the projected hull.
    // The hull is counter-clockwise, so every edge must see the origin on its
    // left. Touching shapes put the origin exactly on an edge, hence the
    // inclusive tolerance; separated shapes put it strictly outside. `side` is
    // a cross product, so its tolerance scales with extent squared.
    let side_tolerance = tolerance * extent;
    let (ox, oy) = origin;
    for k in 0..hull.len() {
        let i = hull[k];
        let j = hull[(k + 1) % hull.len()];
        let (ax, ay) = pts[i];
        let (bx, by) = pts[j];
        let side = (bx - ax) * (oy - ay) - (by - ay) * (ox - ax);
        if side < -side_tolerance {
            return None;
        }
    }

    let mut best_edge = (f32::INFINITY, 0usize, 0usize, 0.0f32);
    for k in 0..hull.len() {
        let i = hull[k];
        let j = hull[(k + 1) % hull.len()];
        let (ax, ay) = pts[i];
        let (bx, by) = pts[j];
        let (ex, ey) = (bx - ax, by - ay);
        let denom = ex * ex + ey * ey;
        let t = if denom > 0.0 {
            (((ox - ax) * ex + (oy - ay) * ey) / denom).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let (cx, cy) = (ax + ex * t, ay + ey * t);
        let d = ((cx - ox) * (cx - ox) + (cy - oy) * (cy - oy)).sqrt();
        if d < best_edge.0 {
            best_edge = (d, i, j, t);
        }
    }
    let (_, i, j, t) = best_edge;
    // Interpolate each witness on its own shape: the closest Minkowski point
    // is `point_a - point_b`, and averaging the two witnesses produced a
    // point that lies on neither shape.
    let point_a = samples[i].support_a.lerp(&samples[j].support_a, t);
    let point_b = samples[i].support_b.lerp(&samples[j].support_b, t);
    // The plane normal's sign is arbitrary; align it with the witness
    // separation so `normal` points from A toward B. An exactly flat contact
    // has its separation in the plane, where this is a no-op.
    if normal.dot(&(point_b - point_a)) < 0.0 {
        normal = -normal;
    }
    Some(Contact {
        point_a,
        point_b,
        normal,
        // Zero thickness along the plane normal: the witness separation is
        // in-plane, so `(point_a - point_b)·normal` is zero too.
        depth: 0.0,
    })
}

/// Expands the polytope seeded by an intersecting GJK simplex until the face
/// closest to the origin is found. That face yields the penetration depth and
/// contact normal.
///
/// Returns `None` if the seed is degenerate and the sampled supports do not
/// describe a flat overlap either. A flat (coplanar) Minkowski difference has
/// no tetrahedral seed, so it is handled by `flat_seed_contact`, which reports
/// a zero-depth contact at the plane normal -- but only when the origin is
/// actually inside the sampled Minkowski polygon.
pub fn epa_penetration<A: SupportGeometry, B: SupportGeometry>(
    a: &A,
    b: &B,
    seed: &Simplex,
) -> Option<Contact> {
    let Some(mut polytope) = build_seed_polytope(a, b, seed) else {
        return flat_seed_contact(a, b, seed);
    };

    // Growth phase: the origin must be strictly inside the polytope, otherwise
    // EPA has no well-defined closest face. Faces that are at or behind the
    // origin get pushed outward until the origin is enclosed.
    for _ in 0..EPA_MAX_ITERATIONS {
        if polytope.faces.is_empty() {
            return None;
        }
        if polytope.encloses_origin() {
            break;
        }
        let (i, _) = polytope.closest_face();
        if !polytope.expand(a, b, i) {
            break;
        }
    }

    // Main expansion phase. A face can be exact for its own direction while
    // another direction is still closer (a deeply overlapping box, for
    // example, can have an exact face on its long axis while the true minimum
    // lies on a shorter one). Such a face is marked done and the remaining
    // faces keep being refined instead of returning early.
    let mut done: Vec<(usize, usize, usize)> = Vec::new();
    for _ in 0..EPA_MAX_ITERATIONS {
        if polytope.faces.is_empty() {
            return None;
        }
        let mut best: Option<(usize, f32)> = None;
        for (i, f) in polytope.faces.iter().enumerate() {
            if done.contains(&(f.a, f.b, f.c)) {
                continue;
            }
            if best.is_none_or(|(_, d)| f.distance < d) {
                best = Some((i, f.distance));
            }
        }
        let Some((closest_i, closest_d)) = best else {
            break;
        };
        let normal = polytope.faces[closest_i].normal;

        let new_point = minkowski_support(a, b, normal);
        let projection = new_point.vertex.dot(&normal);

        // If the support function returns a vertex we already have, the
        // polytope cannot grow further in this direction: the face is exact
        // for its own normal, but not necessarily the global minimum.
        let duplicate_eps = 1e-6 * polytope.extent().max(f32::MIN_POSITIVE);
        let duplicate = polytope
            .verts
            .iter()
            .any(|v| (v.vertex - new_point.vertex).length() <= duplicate_eps);

        if duplicate || projection - closest_d < Polytope::tolerance(closest_d) {
            let f = polytope.faces[closest_i];
            done.push((f.a, f.b, f.c));
            continue;
        }

        if !polytope.expand(a, b, closest_i) {
            let f = polytope.faces[closest_i];
            done.push((f.a, f.b, f.c));
            continue;
        }
        done.clear();
    }

    let (closest_i, closest_d) = polytope.closest_face();
    let f = polytope.faces[closest_i];
    Some(Contact {
        point_a: f.centroid_a(&polytope.verts),
        point_b: f.centroid_b(&polytope.verts),
        normal: f.normal,
        depth: closest_d.max(0.0),
    })
}

/// A resolved contact between two convex shapes, in world space.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Contact {
    /// Witness point on shape A.
    pub point_a: Vec3,
    /// Witness point on shape B.
    pub point_b: Vec3,
    /// Contact normal, pointing from A toward B.
    pub normal: Vec3,
    /// Penetration depth along the normal (>= 0).
    ///
    /// For a flat (coplanar) contact this is zero, and the witnesses can still
    /// differ within the contact plane: they encode the in-plane minimum
    /// translation, not thickness along the normal.
    pub depth: f32,
}

impl Contact {
    /// The contact point in world space, midway between the two witnesses.
    pub fn point(&self) -> Vec3 {
        (self.point_a + self.point_b) * 0.5
    }

    /// Contact normal flipped so it points from B toward A.
    pub fn inverted_normal(&self) -> Vec3 {
        -self.normal
    }
}

/// Result of trying the exact primitive path.
enum AnalyticContact {
    /// This primitive pair has no analytic routine; fall back to GJK/EPA.
    Unsupported,
    Separated,
    Contact(Contact),
}

fn analytic_contact(a: Primitive, b: Primitive) -> AnalyticContact {
    match (a, b) {
        (
            Primitive::Sphere { center: ca, radius: ra },
            Primitive::Sphere { center: cb, radius: rb },
        ) => {
            let delta = cb - ca;
            let distance = delta.length();
            let sum = ra + rb;
            if distance > sum {
                return AnalyticContact::Separated;
            }
            let normal = if distance > 1.0e-6 {
                delta / distance
            } else {
                Vec3::RIGHT
            };
            AnalyticContact::Contact(Contact {
                point_a: ca + normal * ra,
                point_b: cb - normal * rb,
                normal,
                depth: (sum - distance).max(0.0),
            })
        }
        (
            Primitive::Sphere { center, radius },
            Primitive::Box {
                center: box_center,
                half_extents,
            },
        ) => sphere_box_contact(center, radius, box_center, half_extents),
        (
            Primitive::Box {
                center: box_center,
                half_extents,
            },
            Primitive::Sphere { center, radius },
        ) => match sphere_box_contact(center, radius, box_center, half_extents) {
            AnalyticContact::Contact(c) => AnalyticContact::Contact(flip_contact(c)),
            other => other,
        },
        (
            Primitive::Box { center: ca, half_extents: ha },
            Primitive::Box { center: cb, half_extents: hb },
        ) => box_box_contact(ca, ha, cb, hb),
        _ => AnalyticContact::Unsupported,
    }
}

fn flip_contact(c: Contact) -> Contact {
    Contact {
        point_a: c.point_b,
        point_b: c.point_a,
        normal: -c.normal,
        depth: c.depth,
    }
}

fn sphere_box_contact(sphere: Vec3, radius: f32, box_center: Vec3, half: Vec3) -> AnalyticContact {
    let min = box_center - half;
    let max = box_center + half;
    let closest = Vec3::new(
        sphere.x.clamp(min.x, max.x),
        sphere.y.clamp(min.y, max.y),
        sphere.z.clamp(min.z, max.z),
    );
    let delta = closest - sphere;
    let dist_sq = delta.length_squared();
    if dist_sq > radius * radius {
        return AnalyticContact::Separated;
    }
    if dist_sq > 1.0e-12 {
        let distance = dist_sq.sqrt();
        let normal = delta / distance;
        return AnalyticContact::Contact(Contact {
            point_a: sphere + normal * radius,
            point_b: closest,
            normal,
            depth: radius - distance,
        });
    }

    // Sphere centre is inside the box: leave through the nearest face. The
    // reported normal still points A -> B, so the solver pushes A along the
    // exit direction (-normal).
    let to_min = sphere - min;
    let to_max = max - sphere;
    let candidates = [
        (to_min.x, Vec3::new(-1.0, 0.0, 0.0)),
        (to_max.x, Vec3::new(1.0, 0.0, 0.0)),
        (to_min.y, Vec3::new(0.0, -1.0, 0.0)),
        (to_max.y, Vec3::new(0.0, 1.0, 0.0)),
        (to_min.z, Vec3::new(0.0, 0.0, -1.0)),
        (to_max.z, Vec3::new(0.0, 0.0, 1.0)),
    ];
    let (exit_distance, exit) = candidates
        .into_iter()
        .min_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal))
        .unwrap();
    AnalyticContact::Contact(Contact {
        point_a: sphere - exit * radius,
        point_b: sphere,
        normal: -exit,
        depth: radius + exit_distance,
    })
}

fn box_box_contact(ca: Vec3, ha: Vec3, cb: Vec3, hb: Vec3) -> AnalyticContact {
    let min_a = ca - ha;
    let max_a = ca + ha;
    let min_b = cb - hb;
    let max_b = cb + hb;
    // Minimum translation along each axis: move A until its interval clears
    // B's on either side and take the smaller. The plain interval overlap
    // under-reports when one interval contains the other (e.g. a small box
    // fully inside a large one), while this is exactly the distance from the
    // origin to the Minkowski difference's boundary on that axis.
    let push = Vec3::new(
        (max_a.x - min_b.x).min(max_b.x - min_a.x),
        (max_a.y - min_b.y).min(max_b.y - min_a.y),
        (max_a.z - min_b.z).min(max_b.z - min_a.z),
    );
    if push.x <= 0.0 || push.y <= 0.0 || push.z <= 0.0 {
        return AnalyticContact::Separated;
    }

    let (depth, axis) = if push.x <= push.y && push.x <= push.z {
        (push.x, 0)
    } else if push.y <= push.z {
        (push.y, 1)
    } else {
        (push.z, 2)
    };
    let sign = match axis {
        0 => if cb.x >= ca.x { 1.0 } else { -1.0 },
        1 => if cb.y >= ca.y { 1.0 } else { -1.0 },
        _ => if cb.z >= ca.z { 1.0 } else { -1.0 },
    };
    let normal = match axis {
        0 => Vec3::new(sign, 0.0, 0.0),
        1 => Vec3::new(0.0, sign, 0.0),
        _ => Vec3::new(0.0, 0.0, sign),
    };

    // Centre of the overlapping region, used as the contact plane position.
    let lo = Vec3::new(
        min_a.x.max(min_b.x),
        min_a.y.max(min_b.y),
        min_a.z.max(min_b.z),
    );
    let hi = Vec3::new(
        max_a.x.min(max_b.x),
        max_a.y.min(max_b.y),
        max_a.z.min(max_b.z),
    );
    let mid = (lo + hi) * 0.5;
    let (point_a, point_b) = match axis {
        0 => (
            Vec3::new(ca.x + sign * ha.x, mid.y, mid.z),
            Vec3::new(cb.x - sign * hb.x, mid.y, mid.z),
        ),
        1 => (
            Vec3::new(mid.x, ca.y + sign * ha.y, mid.z),
            Vec3::new(mid.x, cb.y - sign * hb.y, mid.z),
        ),
        _ => (
            Vec3::new(mid.x, mid.y, ca.z + sign * ha.z),
            Vec3::new(mid.x, mid.y, cb.z - sign * hb.z),
        ),
    };
    AnalyticContact::Contact(Contact {
        point_a,
        point_b,
        normal,
        depth,
    })
}

/// Whether every number in a primitive is finite.
fn primitive_is_finite(p: &Primitive) -> bool {
    let finite = |v: Vec3| v.x.is_finite() && v.y.is_finite() && v.z.is_finite();
    match *p {
        Primitive::Sphere { center, radius } => finite(center) && radius.is_finite(),
        Primitive::Box {
            center,
            half_extents,
        } => finite(center) && finite(half_extents),
        Primitive::Capsule {
            point_a,
            point_b,
            radius,
        } => finite(point_a) && finite(point_b) && radius.is_finite(),
    }
}

/// Full narrowphase query: returns `None` when separated, otherwise the
/// contact information from EPA.
pub fn collide<A: SupportGeometry, B: SupportGeometry>(a: &A, b: &B) -> Option<Contact> {
    if let (Some(pa), Some(pb)) = (a.primitive(), b.primitive()) {
        // Non-finite geometry has no meaningful contact; the analytic
        // formulas would otherwise return a NaN-filled `Contact`.
        if !primitive_is_finite(&pa) || !primitive_is_finite(&pb) {
            return None;
        }
        match analytic_contact(pa, pb) {
            AnalyticContact::Contact(c) => return Some(c),
            AnalyticContact::Separated => return None,
            AnalyticContact::Unsupported => {}
        }
    }
    let (result, simplex) = gjk(a, b);
    match result {
        GjkResult::Intersecting => epa_penetration(a, b, &simplex),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Deterministic LCG so the randomized oracles are reproducible.
    struct Lcg(u64);

    impl Lcg {
        fn next(&mut self) -> u32 {
            self.0 = self
                .0
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            (self.0 >> 33) as u32
        }

        fn range(&mut self, lo: f32, hi: f32) -> f32 {
            lo + (hi - lo) * (self.next() as f32 / u32::MAX as f32)
        }

        fn vec(&mut self, half_range: f32) -> Vec3 {
            Vec3::new(
                self.range(-half_range, half_range),
                self.range(-half_range, half_range),
                self.range(-half_range, half_range),
            )
        }
    }

    /// Independent f64 segment-segment distance (Ericson), used as the capsule
    /// oracle.
    fn segment_segment_distance(p1: Vec3, p2: Vec3, q1: Vec3, q2: Vec3) -> f64 {
        let d1 = [
            (p2.x - p1.x) as f64,
            (p2.y - p1.y) as f64,
            (p2.z - p1.z) as f64,
        ];
        let d2 = [
            (q2.x - q1.x) as f64,
            (q2.y - q1.y) as f64,
            (q2.z - q1.z) as f64,
        ];
        let r = [
            (p1.x - q1.x) as f64,
            (p1.y - q1.y) as f64,
            (p1.z - q1.z) as f64,
        ];
        let dot = |a: [f64; 3], b: [f64; 3]| a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
        let a = dot(d1, d1);
        let e = dot(d2, d2);
        let f = dot(d2, r);
        if a <= 1e-30 && e <= 1e-30 {
            return dot(r, r).sqrt();
        }
        let (s, t);
        if a <= 1e-30 {
            s = 0.0;
            t = (f / e).clamp(0.0, 1.0);
        } else {
            let c = dot(d1, r);
            if e <= 1e-30 {
                t = 0.0;
                s = (-c / a).clamp(0.0, 1.0);
            } else {
                let b = dot(d1, d2);
                let denom = a * e - b * b;
                let mut s0 = if denom > 1e-30 {
                    ((b * f - c * e) / denom).clamp(0.0, 1.0)
                } else {
                    0.0
                };
                let mut t0 = (b * s0 + f) / e;
                if t0 < 0.0 {
                    t0 = 0.0;
                    s0 = (-c / a).clamp(0.0, 1.0);
                } else if t0 > 1.0 {
                    t0 = 1.0;
                    s0 = ((b - c) / a).clamp(0.0, 1.0);
                }
                s = s0;
                t = t0;
            }
        }
        let c1 = [
            p1.x as f64 + d1[0] * s,
            p1.y as f64 + d1[1] * s,
            p1.z as f64 + d1[2] * s,
        ];
        let c2 = [
            q1.x as f64 + d2[0] * t,
            q1.y as f64 + d2[1] * t,
            q1.z as f64 + d2[2] * t,
        ];
        let dx = c1[0] - c2[0];
        let dy = c1[1] - c2[1];
        let dz = c1[2] - c2[2];
        (dx * dx + dy * dy + dz * dz).sqrt()
    }

    #[test]
    fn gjk_distance_matches_analytic_sphere_gap() {
        let mut rng = Lcg(2);
        for _ in 0..2000 {
            let c1 = rng.vec(3.0);
            let r1 = rng.range(0.0, 2.0);
            let c2 = rng.vec(3.0);
            let r2 = rng.range(0.0, 2.0);
            let expected = (c1 - c2).length() - r1 - r2;
            if expected <= 1e-3 {
                continue;
            }
            let d = gjk_distance(&SphereSupport::new(c1, r1), &SphereSupport::new(c2, r2))
                .unwrap_or_else(|| panic!("expected a distance near {expected}"));
            assert!(
                (d - expected).abs() <= 1e-2 * (1.0 + expected),
                "expected {expected}, got {d} (c1={c1:?} c2={c2:?})"
            );
        }
    }

    #[test]
    fn gjk_intersection_matches_analytic_sphere_overlap() {
        let mut rng = Lcg(1);
        for _ in 0..2000 {
            let c1 = rng.vec(3.0);
            let r1 = rng.range(0.0, 2.0);
            let c2 = rng.vec(3.0);
            let r2 = rng.range(0.0, 2.0);
            let gap = (c1 - c2).length() - r1 - r2;
            if gap.abs() < 1e-4 {
                continue;
            }
            assert_eq!(
                gjk_intersects(&SphereSupport::new(c1, r1), &SphereSupport::new(c2, r2)),
                gap < 0.0,
                "c1={c1:?} r1={r1} c2={c2:?} r2={r2}"
            );
        }
    }

    #[test]
    fn coincident_points_intersect() {
        // Regression: the first support point landing on the origin used to
        // be re-seeded away and then reported as Separated { distance: 1.0 }.
        let p = PointSupport {
            point: Vec3::new(1.0, 2.0, 3.0),
        };
        let q = PointSupport {
            point: Vec3::new(1.0, 2.0, 3.0),
        };
        assert_eq!(gjk(&p, &q).0, GjkResult::Intersecting);
        assert!(gjk_intersects(&p, &q));
    }

    #[test]
    fn zero_size_shapes_intersect() {
        let p = PointSupport {
            point: Vec3::new(2.0, -1.0, 0.5),
        };
        let box0 = BoxSupport::new(Vec3::new(2.0, -1.0, 0.5), Vec3::ZERO);
        let capsule0 =
            CapsuleSupport::new(Vec3::new(2.0, -1.0, 0.5), Vec3::new(2.0, -1.0, 0.5), 0.0);
        let hull0 = ConvexHull::new(vec![Vec3::new(2.0, -1.0, 0.5)]);
        assert!(gjk_intersects(&p, &box0), "point vs zero box");
        assert!(gjk_intersects(&p, &capsule0), "point vs zero capsule");
        assert!(gjk_intersects(&p, &hull0), "point vs one-point hull");
        assert!(gjk_intersects(&box0, &capsule0), "zero box vs zero capsule");

        let far = PointSupport {
            point: Vec3::new(10.0, 0.0, 0.0),
        };
        assert!(!gjk_intersects(&p, &far), "far points must stay separated");
    }

    #[test]
    fn capsule_intersection_matches_segment_distance() {
        let mut rng = Lcg(3);
        for _ in 0..500 {
            let a = CapsuleSupport::new(rng.vec(2.0), rng.vec(2.0), rng.range(0.0, 1.0));
            let b = CapsuleSupport::new(rng.vec(2.0), rng.vec(2.0), rng.range(0.0, 1.0));
            let d = segment_segment_distance(a.point_a, a.point_b, b.point_a, b.point_b) as f32;
            let sum = a.radius + b.radius;
            // Skip the ambiguous band where the oracle and f32 disagree.
            if (d - sum).abs() < 1e-2 {
                continue;
            }
            assert_eq!(
                gjk_intersects(&a, &b),
                d < sum,
                "capsules at segment distance {d} with radii sum {sum}"
            );
        }
    }

    #[test]
    fn epa_sphere_contact_matches_analytic() {
        let mut rng = Lcg(5);
        for _ in 0..500 {
            let c1 = rng.vec(3.0);
            let r1 = rng.range(0.2, 2.0);
            let c2 = rng.vec(3.0);
            let r2 = rng.range(0.2, 2.0);
            let expected = match analytic_contact(
                Primitive::Sphere {
                    center: c1,
                    radius: r1,
                },
                Primitive::Sphere {
                    center: c2,
                    radius: r2,
                },
            ) {
                AnalyticContact::Contact(c) => c,
                _ => continue,
            };
            let a = SphereSupport::new(c1, r1);
            let b = SphereSupport::new(c2, r2);
            let (result, simplex) = gjk(&a, &b);
            assert_eq!(result, GjkResult::Intersecting, "analytic overlap must be found");
            let c = epa_penetration(&a, &b, &simplex).expect("EPA contact");
            assert!(
                (c.depth - expected.depth).abs() <= 0.05 * (1.0 + expected.depth),
                "depth {} vs analytic {}",
                c.depth,
                expected.depth
            );
            assert!(
                c.normal.dot(&expected.normal) > 0.9,
                "normal {:?} vs analytic {:?}",
                c.normal,
                expected.normal
            );
        }
    }

    #[test]
    fn epa_capsule_contact_matches_analytic_depth() {
        let mut rng = Lcg(6);
        for _ in 0..300 {
            let a = CapsuleSupport::new(rng.vec(2.0), rng.vec(2.0), rng.range(0.1, 1.0));
            let b = CapsuleSupport::new(rng.vec(2.0), rng.vec(2.0), rng.range(0.1, 1.0));
            let d = segment_segment_distance(a.point_a, a.point_b, b.point_a, b.point_b) as f32;
            let sum = a.radius + b.radius;
            if d >= sum - 1e-2 {
                continue;
            }
            let (result, simplex) = gjk(&a, &b);
            if result != GjkResult::Intersecting {
                continue;
            }
            let Some(c) = epa_penetration(&a, &b, &simplex) else {
                panic!("EPA failed for an overlapping capsule pair");
            };
            let expected = sum - d;
            assert!(
                (c.depth - expected).abs() <= 0.05 * (1.0 + expected),
                "depth {} vs analytic {}",
                c.depth,
                expected
            );
            // Witness consistency: point_a - point_b = depth * normal.
            let witness = (c.point_a - c.point_b).dot(&c.normal);
            assert!(
                (witness - c.depth).abs() <= 0.05 * (1.0 + c.depth),
                "witness offset {witness} disagrees with depth {} and normal {:?}",
                c.depth,
                c.normal
            );
        }
    }

    #[test]
    fn epa_resolves_near_concentric_deep_overlap() {
        // Two nearly concentric spheres: the depth is almost isotropic, so EPA
        // needs many expansions. With the old 64-iteration cap it returned a
        // normal pointing nearly the wrong way.
        let c1 = Vec3::new(-2.577604, -0.06758475, -2.0121393);
        let r1 = 1.0478382;
        let c2 = Vec3::new(-2.588303, -0.1308558, -2.0640204);
        let r2 = 1.0625309;
        let a = SphereSupport::new(c1, r1);
        let b = SphereSupport::new(c2, r2);
        let expected = analytic_contact(
            Primitive::Sphere {
                center: c1,
                radius: r1,
            },
            Primitive::Sphere {
                center: c2,
                radius: r2,
            },
        );
        let AnalyticContact::Contact(expected) = expected else {
            panic!("expected an analytic overlap");
        };
        let (result, simplex) = gjk(&a, &b);
        assert_eq!(result, GjkResult::Intersecting);
        let c = epa_penetration(&a, &b, &simplex).expect("EPA contact");
        assert!(
            (c.depth - expected.depth).abs() <= 0.02 * (1.0 + expected.depth),
            "depth {} vs analytic {}",
            c.depth,
            expected.depth
        );
        assert!(
            c.normal.dot(&expected.normal) > 0.9,
            "normal {:?} vs analytic {:?}",
            c.normal,
            expected.normal
        );
    }

    #[test]
    fn box_box_containment_reports_true_exit_distance() {
        // A small box centred inside a large one must travel
        // small_half + large_half to leave, not the intersection length.
        let small = BoxSupport::new(Vec3::ZERO, Vec3::splat(0.5));
        let large = BoxSupport::new(Vec3::ZERO, Vec3::splat(2.0));
        let c = collide(&small, &large).expect("contained box overlaps");
        assert!(
            (c.depth - 2.5).abs() < 1e-3,
            "expected exit distance 2.5, got {}",
            c.depth
        );

        // Same defect through the asymmetric case that the old interval
        // overlap formula under-reported (0.5704 instead of 0.9150).
        let a = BoxSupport::new(
            Vec3::new(-0.74238396, -0.5986086, -0.6968794),
            Vec3::new(0.2851827, 0.9140577, 0.94652194),
        );
        let b = BoxSupport::new(
            Vec3::new(-0.3481229, -0.86397123, -0.18708146),
            Vec3::new(1.024067, 0.76869303, 0.87157893),
        );
        let c = collide(&a, &b).expect("boxes overlap");
        assert!(
            (c.depth - 0.914989).abs() < 1e-3,
            "expected x exit distance 0.914989, got {}",
            c.depth
        );
        assert!(c.normal.x > 0.9, "expected +X normal, got {:?}", c.normal);
    }

    #[test]
    fn non_finite_geometry_is_rejected() {
        let nan = f32::NAN;
        let bad = SphereSupport::new(Vec3::new(nan, 0.0, 0.0), 1.0);
        let good = SphereSupport::new(Vec3::ZERO, 1.0);
        assert!(!gjk_intersects(&bad, &good));
        assert_eq!(gjk(&bad, &good).0, GjkResult::Exhausted);
        assert!(collide(&bad, &good).is_none());
        assert!(collide(&good, &bad).is_none());

        let p = PointSupport {
            point: Vec3::new(nan, nan, nan),
        };
        let q = PointSupport { point: Vec3::ZERO };
        assert!(!gjk_intersects(&p, &q));
        assert!(collide(&p, &q).is_none());
    }

    #[test]
    fn epa_resolves_shallow_contacts() {
        let a = SphereSupport::new(Vec3::ZERO, 1.0);
        let b = SphereSupport::new(Vec3::new(1.9999, 0.0, 0.0), 1.0);
        let (result, simplex) = gjk(&a, &b);
        assert_eq!(result, GjkResult::Intersecting);
        let c = epa_penetration(&a, &b, &simplex).expect("EPA contact");
        assert!(
            (c.depth - 1e-4).abs() <= 2e-5,
            "expected depth 1e-4, got {}",
            c.depth
        );
        assert!(c.normal.x > 0.9, "normal {:?}", c.normal);
    }

    /// A negative sphere radius is a magnitude, matching `primitive()` and the
    /// capsule/box support types; it used to invert the support direction.
    #[test]
    fn negative_sphere_radius_is_a_magnitude() {
        let a = SphereSupport::new(Vec3::ZERO, -1.0);
        assert_eq!(a.support(Vec3::RIGHT), Vec3::RIGHT);

        let far = SphereSupport::new(Vec3::new(3.0, 0.0, 0.0), 1.0);
        assert!(!gjk_intersects(&a, &far));
        let near = SphereSupport::new(Vec3::new(1.5, 0.0, 0.0), 1.0);
        assert!(gjk_intersects(&a, &near));
    }

    /// F8 (`qa-wave15-merges`): `|ab|^2` overflows f32 for spans above ~1.8e19,
    /// which used to snap the closest point to the segment's first endpoint.
    #[test]
    fn segment_closest_point_keeps_interior_for_huge_spans() {
        let a = Vec3::new(-1.0e20, 0.0, 0.0);
        let b = Vec3::new(1.0e20, 0.0, 0.0);
        let q = closest_point_on_segment(Vec3::new(1.0e18, 1.0, 0.0), a, b);
        assert!(
            (q.x - 1.0e18).abs() <= 1.0e17,
            "expected the interior point x≈1e18, got {q:?}"
        );
        assert_eq!(q.y, 0.0, "closest point must stay on the segment");
    }

    /// F5 (`qa-wave15-merges`): two coplanar overlapping hulls have a flat
    /// Minkowski difference. EPA's tetrahedral seed cannot represent it, but
    /// the overlap still needs a zero-depth contact instead of `None`.
    #[test]
    fn coplanar_hull_overlap_reports_flat_contact() {
        let square = |offset: Vec3| {
            ConvexHull::new(vec![
                offset + Vec3::new(-1.0, -1.0, 0.0),
                offset + Vec3::new(1.0, -1.0, 0.0),
                offset + Vec3::new(1.0, 1.0, 0.0),
                offset + Vec3::new(-1.0, 1.0, 0.0),
            ])
        };
        let a = square(Vec3::ZERO);
        let b = square(Vec3::new(0.5, 0.0, 0.0));
        assert!(gjk_intersects(&a, &b), "GJK must detect the coplanar overlap");
        let c = collide(&a, &b).expect("coplanar overlap must report a contact");
        assert_eq!(c.depth, 0.0, "flat overlap separates with zero depth");
        assert!(
            c.normal.z.abs() > 0.9,
            "flat contact normal must be the plane normal, got {:?}",
            c.normal
        );
        let point = c.point();
        assert!(point.x.is_finite() && point.y.is_finite() && point.z.is_finite());
    }

    /// A unit square in the `z = 0` plane centred at `offset`.
    fn flat_square(offset: Vec3) -> ConvexHull {
        ConvexHull::new(vec![
            offset + Vec3::new(-1.0, -1.0, 0.0),
            offset + Vec3::new(1.0, -1.0, 0.0),
            offset + Vec3::new(1.0, 1.0, 0.0),
            offset + Vec3::new(-1.0, 1.0, 0.0),
        ])
    }

    /// Whether `p` lies within `g`, checked against its support function on
    /// the six axis directions. Exact for the axis-aligned flat squares used
    /// here: their support planes are the axes, and a point is inside a convex
    /// set only if no support plane separates it.
    fn within_supports(g: &impl SupportGeometry, p: Vec3) -> bool {
        let eps = 1e-4;
        [Vec3::RIGHT, Vec3::UP, Vec3::FORWARD].into_iter().all(|d| {
            p.dot(&d) <= g.support(d).dot(&d) + eps
                && p.dot(&(-d)) <= g.support(-d).dot(&(-d)) + eps
        })
    }

    /// The flat-seed fallback must not invent a contact: `epa_penetration` is
    /// public, so it can be called with an empty seed on separated shapes,
    /// bypassing GJK's intersection test.
    #[test]
    fn flat_seed_contact_rejects_separated_coplanar_squares() {
        let a = flat_square(Vec3::ZERO);
        let b = flat_square(Vec3::new(2.5, 0.0, 0.0));
        assert!(!gjk_intersects(&a, &b));
        assert!(epa_penetration(&a, &b, &Simplex::new()).is_none());

        // Projections overlap but the shapes are separated along the plane
        // normal: the sampled Minkowski plane does not pass through the origin.
        let above = flat_square(Vec3::new(0.0, 0.0, 0.5));
        assert!(!gjk_intersects(&a, &above));
        assert!(epa_penetration(&a, &above, &Simplex::new()).is_none());
    }

    /// Edge-touching coplanar squares are a zero-depth contact: the origin is
    /// on the boundary of the Minkowski polygon, and both witnesses meet on
    /// the shared edge.
    #[test]
    fn flat_seed_contact_touching_coplanar_squares() {
        let a = flat_square(Vec3::ZERO);
        let b = flat_square(Vec3::new(2.0, 0.0, 0.0));
        assert!(gjk_intersects(&a, &b));
        let c = epa_penetration(&a, &b, &Simplex::new()).expect("touching contact");
        assert_eq!(c.depth, 0.0);
        assert!(
            within_supports(&a, c.point_a),
            "point_a {:?} not on A",
            c.point_a
        );
        assert!(
            within_supports(&b, c.point_b),
            "point_b {:?} not on B",
            c.point_b
        );
        assert!(c.normal.dot(&(c.point_b - c.point_a)) >= 0.0);
        assert!(((c.point_a - c.point_b).dot(&c.normal) - c.depth).abs() <= 1e-5);
        assert!(
            (c.point_a - c.point_b).length() <= 1e-4,
            "touching witnesses must coincide"
        );
    }

    /// Overlapping coplanar squares: each witness is a real point of its own
    /// shape (they used to be the same averaged midpoint, on neither shape)
    /// and the pair encodes the closest Minkowski boundary point.
    #[test]
    fn flat_seed_contact_witnesses_stay_on_each_shape() {
        let a = flat_square(Vec3::ZERO);
        let b = flat_square(Vec3::new(0.5, 0.0, 0.0));
        let c = collide(&a, &b).expect("coplanar overlap contact");
        assert_eq!(c.depth, 0.0);
        assert!(
            within_supports(&a, c.point_a),
            "point_a {:?} not on A",
            c.point_a
        );
        assert!(
            within_supports(&b, c.point_b),
            "point_b {:?} not on B",
            c.point_b
        );
        assert!(c.normal.dot(&(c.point_b - c.point_a)) >= 0.0);
        assert!(((c.point_a - c.point_b).dot(&c.normal) - c.depth).abs() <= 1e-4);
        // A - B is the square [-2.5, 1.5] x [-2, 2]; the closest boundary
        // point to the origin is (1.5, 0, 0).
        let separation = c.point_a - c.point_b;
        assert!(
            (separation - Vec3::new(1.5, 0.0, 0.0)).length() <= 1e-4,
            "witness separation {separation:?} should be the closest Minkowski point"
        );
    }

    /// Hostile input: an empty/non-finite seed must fail closed, not panic.
    #[test]
    fn epa_rejects_non_finite_seed_and_shapes() {
        let good = SphereSupport::new(Vec3::ZERO, 1.0);
        let bad = SphereSupport::new(Vec3::new(f32::NAN, 0.0, 0.0), 1.0);
        assert!(epa_penetration(&bad, &good, &Simplex::new()).is_none());
        assert!(epa_penetration(&good, &bad, &Simplex::new()).is_none());

        let mut simplex = Simplex::new();
        simplex.push_front(SupportPoint::new(
            Vec3::new(f32::NAN, 0.0, 0.0),
            Vec3::ZERO,
            Vec3::ZERO,
        ));
        simplex.push_front(SupportPoint::new(
            Vec3::new(0.0, f32::INFINITY, 0.0),
            Vec3::ZERO,
            Vec3::ZERO,
        ));
        simplex.push_front(SupportPoint::new(
            Vec3::new(0.0, 0.0, f32::NAN),
            Vec3::ZERO,
            Vec3::ZERO,
        ));
        simplex.push_front(SupportPoint::new(
            Vec3::new(f32::INFINITY, 0.0, 0.0),
            Vec3::ZERO,
            Vec3::ZERO,
        ));
        // The spread-direction fallback can legitimately rebuild a valid seed
        // from finite shapes; what must never happen is a NaN-filled contact.
        if let Some(c) = epa_penetration(&good, &good, &simplex) {
            for v in [c.point_a, c.point_b, c.normal, Vec3::splat(c.depth)] {
                assert!(v.x.is_finite() && v.y.is_finite() && v.z.is_finite());
            }
        }
    }

    #[test]
    fn epa_keeps_precision_for_tiny_shapes() {
        // Micrometre-scale spheres: an absolute 1e-3 tolerance used to make
        // EPA return depth 0 with an arbitrary normal.
        let r = 1e-5;
        let a = SphereSupport::new(Vec3::ZERO, r);
        let b = SphereSupport::new(Vec3::new(1.5 * r, 0.0, 0.0), r);
        let (result, simplex) = gjk(&a, &b);
        assert_eq!(result, GjkResult::Intersecting);
        let c = epa_penetration(&a, &b, &simplex).expect("EPA contact");
        let expected = 0.5 * r;
        assert!(
            (c.depth - expected).abs() <= 0.1 * expected,
            "expected depth {expected}, got {}",
            c.depth
        );
        assert!(c.normal.x > 0.9, "normal {:?}", c.normal);
    }

    // ------------------------------------------------------------------
    // W27-08: scratch reuse must not change a single bit of the result.
    // ------------------------------------------------------------------

    fn vec3_bits(v: Vec3) -> [u32; 3] {
        [v.x.to_bits(), v.y.to_bits(), v.z.to_bits()]
    }

    fn face_bits(f: &EpaFace) -> (usize, usize, usize, [u32; 3], u32) {
        (f.a, f.b, f.c, vec3_bits(f.normal), f.distance.to_bits())
    }

    fn support_point_bits(p: &SupportPoint) -> ([u32; 3], [u32; 3], [u32; 3]) {
        (
            vec3_bits(p.vertex),
            vec3_bits(p.support_a),
            vec3_bits(p.support_b),
        )
    }

    fn closest_face_of(faces: &[EpaFace]) -> (usize, f32) {
        let mut best = 0usize;
        let mut best_d = f32::INFINITY;
        for (i, f) in faces.iter().enumerate() {
            if f.distance < best_d {
                best_d = f.distance;
                best = i;
            }
        }
        (best, best_d)
    }

    /// The pre-W27-08 `expand`, kept verbatim as the oracle: it partitions into
    /// fresh vectors and finds boundary edges with the linear scans. The pin
    /// below requires the scratch version to reproduce every vertex, face and
    /// contact bit after every expansion.
    fn expand_reference<A: SupportGeometry, B: SupportGeometry>(
        verts: &mut Vec<SupportPoint>,
        faces: &mut Vec<EpaFace>,
        a: &A,
        b: &B,
        i: usize,
    ) -> bool {
        let normal = faces[i].normal;
        let new_point = minkowski_support(a, b, normal);

        let must_grow = new_point.vertex.dot(&normal) - faces[i].distance
            > Polytope::tolerance(faces[i].distance);
        if !must_grow {
            return false;
        }

        let mut kept: Vec<EpaFace> = Vec::with_capacity(faces.len());
        let mut removed: Vec<EpaFace> = Vec::new();
        for &f in faces.iter() {
            let to_point = new_point.vertex - verts[f.a].vertex;
            if to_point.dot(&f.normal) > 0.0 {
                removed.push(f);
            } else {
                kept.push(f);
            }
        }

        if removed.is_empty() {
            return false;
        }

        let mut boundary: Vec<(usize, usize)> = Vec::new();
        for f in &removed {
            for (from, to) in [(f.a, f.b), (f.b, f.c), (f.c, f.a)] {
                let shared = removed.iter().any(|g| {
                    (g.a == to && g.b == from)
                        || (g.b == to && g.c == from)
                        || (g.c == to && g.a == from)
                });
                if !shared && !boundary.contains(&(from, to)) {
                    boundary.push((from, to));
                }
            }
        }

        let new_index = verts.len();
        verts.push(new_point);

        for (from, to) in boundary {
            if from == new_index || to == new_index {
                continue;
            }
            match face_normal(verts, to, new_index, from) {
                Some(n) => kept.push(EpaFace {
                    a: to,
                    b: new_index,
                    c: from,
                    distance: n.dot(&verts[to].vertex),
                    normal: n,
                }),
                None => continue,
            }
        }

        if kept.len() < 4 {
            return false;
        }

        *faces = kept;
        true
    }

    /// Any convex shape, so one corpus can mix spheres, boxes, capsules and
    /// hulls through the same support-mapping path.
    enum CorpusShape {
        Sphere(SphereSupport),
        Box(BoxSupport),
        Capsule(CapsuleSupport),
        Hull(ConvexHull),
    }

    impl SupportGeometry for CorpusShape {
        fn support(&self, direction: Vec3) -> Vec3 {
            match self {
                Self::Sphere(s) => s.support(direction),
                Self::Box(s) => s.support(direction),
                Self::Capsule(s) => s.support(direction),
                Self::Hull(s) => s.support(direction),
            }
        }
    }

    fn corpus_shape(rng: &mut Lcg, center: Vec3) -> CorpusShape {
        match rng.next() % 4 {
            0 => CorpusShape::Sphere(SphereSupport::new(center, rng.range(0.2, 1.6))),
            1 => CorpusShape::Box(BoxSupport::new(
                center,
                Vec3::new(
                    rng.range(0.2, 1.2),
                    rng.range(0.2, 1.2),
                    rng.range(0.2, 1.2),
                ),
            )),
            2 => CorpusShape::Capsule(CapsuleSupport::new(
                center + rng.vec(0.8),
                center + rng.vec(0.8),
                rng.range(0.2, 0.8),
            )),
            _ => {
                let mut points = Vec::with_capacity(8);
                for _ in 0..8 {
                    points.push(center + rng.vec(1.0));
                }
                CorpusShape::Hull(ConvexHull::new(points))
            }
        }
    }

    /// Drives the scratch `expand` and the reference in lock-step on the same
    /// seed and requires bitwise-identical polytopes after every step.
    fn assert_expand_matches_reference<A: SupportGeometry, B: SupportGeometry>(
        a: &A,
        b: &B,
        expansions: &mut usize,
    ) {
        let (result, simplex) = gjk(a, b);
        if result != GjkResult::Intersecting {
            return;
        }
        let Some(mut fast) = build_seed_polytope(a, b, &simplex) else {
            return;
        };
        let mut slow_verts = fast.verts.clone();
        let mut slow_faces = fast.faces.clone();

        for _ in 0..64 {
            let (fast_i, fast_d) = fast.closest_face();
            let (slow_i, slow_d) = closest_face_of(&slow_faces);
            assert_eq!(
                (fast_i, fast_d.to_bits()),
                (slow_i, slow_d.to_bits()),
                "closest face diverged"
            );

            let fast_ok = fast.expand(a, b, fast_i);
            let slow_ok = expand_reference(&mut slow_verts, &mut slow_faces, a, b, slow_i);
            assert_eq!(fast_ok, slow_ok, "expand return value diverged");

            assert_eq!(fast.verts.len(), slow_verts.len(), "vertex count diverged");
            for (fast_v, slow_v) in fast.verts.iter().zip(&slow_verts) {
                assert_eq!(
                    support_point_bits(fast_v),
                    support_point_bits(slow_v),
                    "vertex diverged"
                );
            }
            assert_eq!(fast.faces.len(), slow_faces.len(), "face count diverged");
            for (fast_f, slow_f) in fast.faces.iter().zip(&slow_faces) {
                assert_eq!(face_bits(fast_f), face_bits(slow_f), "face diverged");
            }
            if !fast_ok {
                break;
            }
            *expansions += 1;
        }

        // The witnesses EPA would report must be bit-identical too.
        let (fast_i, fast_d) = fast.closest_face();
        let (slow_i, slow_d) = closest_face_of(&slow_faces);
        assert_eq!((fast_i, fast_d.to_bits()), (slow_i, slow_d.to_bits()));
        let fast_face = fast.faces[fast_i];
        let slow_face = slow_faces[slow_i];
        assert_eq!(
            vec3_bits(fast_face.centroid_a(&fast.verts)),
            vec3_bits(slow_face.centroid_a(&slow_verts))
        );
        assert_eq!(
            vec3_bits(fast_face.centroid_b(&fast.verts)),
            vec3_bits(slow_face.centroid_b(&slow_verts))
        );
    }

    #[test]
    fn expand_matches_the_reference_stitching_on_a_corpus() {
        // A deterministic mixed corpus: random shapes and offsets, so faces
        // get removed in groups of several and the boundary stitching runs on
        // non-trivial holes rather than just the tetrahedral seed.
        let mut rng = Lcg(0x2708_5EED);
        let mut pairs = Vec::new();
        for _ in 0..40 {
            let center_a = rng.vec(1.5);
            let center_b = rng.vec(1.5);
            pairs.push((
                corpus_shape(&mut rng, center_a),
                corpus_shape(&mut rng, center_b),
            ));
        }
        // Deep, near-concentric spheres: the case that needs the most
        // expansions and widest boundary holes.
        pairs.push((
            CorpusShape::Sphere(SphereSupport::new(Vec3::new(-0.2, 0.05, -0.1), 1.0)),
            CorpusShape::Sphere(SphereSupport::new(Vec3::new(0.15, -0.04, 0.08), 1.1)),
        ));

        let mut expansions = 0usize;
        for (a, b) in &pairs {
            assert_expand_matches_reference(a, b, &mut expansions);
        }
        assert!(
            expansions >= 100,
            "corpus only exercised {expansions} expansions - the pin would be vacuous"
        );
    }

    impl Polytope {
        /// Heap-relevant capacities of the scratch `expand` reuses. `faces`
        /// and `kept` swap buffers on every successful expansion, so only
        /// their combined capacity is stable; every other vector just grows.
        /// Any increase between two snapshots is a heap allocation.
        fn expand_capacities(&self) -> [usize; 6] {
            [
                self.verts.capacity(),
                self.faces.capacity() + self.kept.capacity(),
                self.removed.capacity(),
                self.edges.capacity(),
                self.sorted_edges.capacity(),
                self.accepted.capacity(),
            ]
        }
    }

    /// Steady state: once the polytope's scratch has grown to the working set,
    /// a further expansion must not grow any vector - it performs no heap
    /// allocation. On the pre-fix code the scratch vectors stayed empty (the
    /// old `expand` allocated fresh face and boundary vectors per call), so
    /// the warm-scratch assertion below fails there.
    ///
    /// A counting allocator is not available in this test binary: `cloth`'s
    /// tests already define the crate's single `#[global_allocator]`
    /// (`cloth.rs:1450`) and Rust allows exactly one per binary. Capacities
    /// observe the same events for this code path - every allocation in
    /// `expand` is a capacity growth of one of these vectors - so the pin
    /// still fails if a per-expansion allocation comes back.
    #[test]
    fn steady_state_expand_reuses_scratch_without_allocating() {
        let a = SphereSupport::new(Vec3::new(-0.21, 0.13, -0.08), 1.0);
        let b = SphereSupport::new(Vec3::new(0.18, -0.11, 0.06), 1.05);
        let (result, simplex) = gjk(&a, &b);
        assert_eq!(result, GjkResult::Intersecting);
        let mut p = build_seed_polytope(&a, &b, &simplex).expect("seed polytope");

        // Warm up every scratch vector, then leave the growing vertex and
        // face storage enough headroom that the measured expansions cannot
        // need to grow it either.
        for step in 0..16 {
            let (i, _) = p.closest_face();
            assert!(p.expand(&a, &b, i), "warmup expansion {step} failed");
        }
        p.verts.reserve(128);
        p.faces.reserve(128);
        p.kept.reserve(128);

        let before = p.expand_capacities();
        assert!(
            before[2] > 0 && before[3] > 0 && before[4] > 0 && before[5] > 0,
            "scratch was not exercised during warmup: {before:?}"
        );

        for step in 0..16 {
            let (i, _) = p.closest_face();
            assert!(p.expand(&a, &b, i), "measured expansion {step} failed");
            assert_eq!(
                p.expand_capacities(),
                before,
                "expansion {step} grew a vector, i.e. allocated"
            );
        }
    }
}
