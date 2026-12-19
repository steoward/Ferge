//! Low-level procedural geometry builders.
//!
//! Everything in the Prologue level is authored as tri-mesh data in the engine's
//! `ow_render::mesh::Vertex` layout, so the exact same code path serves the
//! procedural fallback and the Blender-authored level.

use ow_math::{Mat4, Quat, Vec2, Vec3, Vec4};
use ow_render::mesh::Vertex;

/// Accumulates vertices + 32-bit indices for one draw batch.
#[derive(Default, Clone)]
pub struct MeshBuf {
    pub verts: Vec<Vertex>,
    pub indices: Vec<u32>,
}

impl MeshBuf {
    pub fn new() -> Self {
        Self {
            verts: Vec::with_capacity(1024),
            indices: Vec::with_capacity(2048),
        }
    }

    pub fn with_capacity(v: usize, i: usize) -> Self {
        Self {
            verts: Vec::with_capacity(v),
            indices: Vec::with_capacity(i),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.indices.is_empty()
    }

    pub fn clear(&mut self) {
        self.verts.clear();
        self.indices.clear();
    }

    pub fn tri_count(&self) -> usize {
        self.indices.len() / 3
    }

    /// Appends one quad, given in counter-clockwise order as seen from `normal`.
    #[allow(clippy::too_many_arguments)]
    pub fn quad(&mut self, p0: Vec3, p1: Vec3, p2: Vec3, p3: Vec3, normal: Vec3, color: Vec4) {
        self.quad_uv(p0, p1, p2, p3, normal, Vec2::ZERO, Vec2::ONE, color);
    }

    #[allow(clippy::too_many_arguments)]
    pub fn quad_uv(
        &mut self,
        p0: Vec3,
        p1: Vec3,
        p2: Vec3,
        p3: Vec3,
        normal: Vec3,
        uv0: Vec2,
        uv1: Vec2,
        color: Vec4,
    ) {
        let base = self.verts.len() as u32;
        self.verts.push(Vertex::new(p0).with_normal(normal).with_uv(Vec2::new(uv0.x, uv0.y)).with_color(color));
        self.verts.push(Vertex::new(p1).with_normal(normal).with_uv(Vec2::new(uv1.x, uv0.y)).with_color(color));
        self.verts.push(Vertex::new(p2).with_normal(normal).with_uv(Vec2::new(uv1.x, uv1.y)).with_color(color));
        self.verts.push(Vertex::new(p3).with_normal(normal).with_uv(Vec2::new(uv0.x, uv1.y)).with_color(color));
        self.indices
            .extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
    }

    /// Appends a triangle.
    pub fn tri(&mut self, p0: Vec3, p1: Vec3, p2: Vec3, normal: Vec3, color: Vec4) {
        let base = self.verts.len() as u32;
        self.verts.push(Vertex::new(p0).with_normal(normal).with_color(color));
        self.verts.push(Vertex::new(p1).with_normal(normal).with_color(color));
        self.verts.push(Vertex::new(p2).with_normal(normal).with_color(color));
        self.indices.extend_from_slice(&[base, base + 1, base + 2]);
    }

    /// Axis-aligned box. `uv_scale` tiles textures per metre across each face.
    pub fn aabb(&mut self, center: Vec3, half: Vec3, color: Vec4, uv_scale: f32) {
        self.oriented_box(center, half, Quat::IDENTITY, color, uv_scale);
    }

    /// Box rotated by `rot` about its centre.
    pub fn oriented_box(
        &mut self,
        center: Vec3,
        half: Vec3,
        rot: Quat,
        color: Vec4,
        uv_scale: f32,
    ) {
        let (hx, hy, hz) = (half.x, half.y, half.z);
        // Local corners, counter-clockwise per face.
        let faces: [([Vec3; 4], Vec3); 6] = [
            // +Z
            (
                [
                    Vec3::new(-hx, -hy, hz),
                    Vec3::new(hx, -hy, hz),
                    Vec3::new(hx, hy, hz),
                    Vec3::new(-hx, hy, hz),
                ],
                Vec3::new(0.0, 0.0, 1.0),
            ),
            // -Z
            (
                [
                    Vec3::new(hx, -hy, -hz),
                    Vec3::new(-hx, -hy, -hz),
                    Vec3::new(-hx, hy, -hz),
                    Vec3::new(hx, hy, -hz),
                ],
                Vec3::new(0.0, 0.0, -1.0),
            ),
            // +X
            (
                [
                    Vec3::new(hx, -hy, hz),
                    Vec3::new(hx, -hy, -hz),
                    Vec3::new(hx, hy, -hz),
                    Vec3::new(hx, hy, hz),
                ],
                Vec3::new(1.0, 0.0, 0.0),
            ),
            // -X
            (
                [
                    Vec3::new(-hx, -hy, -hz),
                    Vec3::new(-hx, -hy, hz),
                    Vec3::new(-hx, hy, hz),
                    Vec3::new(-hx, hy, -hz),
                ],
                Vec3::new(-1.0, 0.0, 0.0),
            ),
            // +Y
            (
                [
                    Vec3::new(-hx, hy, hz),
                    Vec3::new(hx, hy, hz),
                    Vec3::new(hx, hy, -hz),
                    Vec3::new(-hx, hy, -hz),
                ],
                Vec3::new(0.0, 1.0, 0.0),
            ),
            // -Y
            (
                [
                    Vec3::new(-hx, -hy, -hz),
                    Vec3::new(hx, -hy, -hz),
                    Vec3::new(hx, -hy, hz),
                    Vec3::new(-hx, -hy, hz),
                ],
                Vec3::new(0.0, -1.0, 0.0),
            ),
        ];

        for (corners, n) in faces {
            let uvs = face_uvs(half, n, uv_scale);
            let mut world = [Vec3::ZERO; 4];
            for (i, c) in corners.iter().enumerate() {
                world[i] = center + rot.rotate_vector(*c);
            }
            let normal = rot.rotate_vector(n);
            self.quad_uv(world[0], world[1], world[2], world[3], normal, uvs.0, uvs.1, color);
        }
    }

    /// Vertical cylinder (or truncated cone) from `start` to `end`.
    #[allow(clippy::too_many_arguments)]
    pub fn cylinder(
        &mut self,
        start: Vec3,
        end: Vec3,
        r_start: f32,
        r_end: f32,
        segments: usize,
        color: Vec4,
    ) {
        // A zero-length axis would normalize a zero vector and emit NaN
        // vertices; zero segments emit nothing usable either.
        if segments == 0 || (end - start).length_squared() < 1e-12 {
            return;
        }
        let axis = (end - start).normalize();
        let up = if axis.y.abs() > 0.95 { Vec3::RIGHT } else { Vec3::UP };
        let t = axis.cross(up).normalize();
        let b = axis.cross(t).normalize();

        let base = self.verts.len() as u32;
        for i in 0..segments {
            let a = (i as f32 / segments as f32) * std::f32::consts::TAU;
            let (sa, ca) = (a.sin(), a.cos());
            let dir = t * ca + b * sa;
            let p0 = start + dir * r_start;
            let p1 = end + dir * r_end;
            self.verts.push(Vertex::new(p0).with_normal(dir).with_uv(Vec2::new(i as f32 / segments as f32, 1.0)).with_color(color));
            self.verts.push(Vertex::new(p1).with_normal(dir).with_uv(Vec2::new(i as f32 / segments as f32, 0.0)).with_color(color));
        }
        for i in 0..segments {
            let i0 = base + (i as u32) * 2;
            let i1 = base + (((i + 1) % segments) as u32) * 2;
            self.indices.extend_from_slice(&[i0, i1, i1 + 1, i0, i1 + 1, i0 + 1]);
        }
    }

    /// Flat disc facing `normal`.
    pub fn disc(&mut self, center: Vec3, normal: Vec3, radius: f32, segments: usize, color: Vec4) {
        // A zero normal would normalize to NaN, and zero segments leave only a
        // centre vertex with a NaN rim.
        if segments == 0 || normal.length_squared() < 1e-12 {
            return;
        }
        let up = if normal.y.abs() > 0.95 { Vec3::RIGHT } else { Vec3::UP };
        let t = normal.cross(up).normalize();
        let b = normal.cross(t).normalize();
        let base = self.verts.len() as u32;
        self.verts.push(Vertex::new(center).with_normal(normal).with_color(color));
        for i in 0..=segments {
            let a = (i as f32 / segments as f32) * std::f32::consts::TAU;
            let p = center + t * (a.cos() * radius) + b * (a.sin() * radius);
            self.verts.push(Vertex::new(p).with_normal(normal).with_color(color));
        }
        for i in 0..segments as u32 {
            self.indices.extend_from_slice(&[base, base + 1 + i, base + 2 + i]);
        }
    }

    /// Frustum-ish snow bank: a rounded ridge along `dir` with a soft crown.
    #[allow(clippy::too_many_arguments)]
    pub fn ridge(
        &mut self,
        center: Vec3,
        half_len: f32,
        half_width: f32,
        height: f32,
        dir: Vec3,
        segments: usize,
        color: Vec4,
    ) {
        // A zero direction would normalize to NaN and zero segments divide by
        // zero for the row parameter.
        if segments == 0 || Vec3::new(dir.x, 0.0, dir.z).length_squared() < 1e-12 {
            return;
        }
        let d = Vec3::new(dir.x, 0.0, dir.z).normalize();
        let side = Vec3::new(-d.z, 0.0, d.x);
        let base = self.verts.len() as u32;
        // cross-section profile: base-left -> crown-left -> crown-right -> base-right
        let profile = [
            (-half_width, 0.0f32),
            (-half_width * 0.55, height * 0.78),
            (0.0, height),
            (half_width * 0.55, height * 0.78),
            (half_width, 0.0),
        ];
        let rows = segments + 1;
        for r in 0..rows {
            let t = r as f32 / segments as f32;
            let along = -half_len + t * half_len * 2.0;
            // taper the ends
            let taper = (1.0 - (t * 2.0 - 1.0).powi(2)).sqrt().max(0.15);
            for (off, h) in profile {
                let p = center + d * along + side * (off * taper) + Vec3::new(0.0, h * taper, 0.0);
                self.verts.push(Vertex::new(p).with_normal(Vec3::UP).with_color(color));
            }
        }
        let n = profile.len() as u32;
        for r in 0..segments as u32 {
            for c in 0..n - 1 {
                let a = base + r * n + c;
                let b = base + (r + 1) * n + c;
                self.indices.extend_from_slice(&[a, b, b + 1, a, b + 1, a + 1]);
            }
        }
    }

    /// Appends another mesh transformed by `mat`, tinted with `tint`.
    pub fn append_transformed(&mut self, src: &MeshBuf, mat: &Mat4, tint: Vec4) {
        let base = self.verts.len() as u32;
        // The inverse-transpose normal matrix is constant for the whole mesh:
        // compute it once instead of per vertex.
        let normal_rows = normal_matrix_rows(mat);
        // Reserve once for the whole batch: growing through `push` copies every
        // vertex already appended on each reallocation.
        self.verts.reserve(src.verts.len());
        self.indices.reserve(src.indices.len());
        match normal_rows {
            Some(rows) => {
                // Vertices come in runs that share a normal (one run per box
                // face, per cylinder side, ...), so the inverse-transpose +
                // normalize is memoised on the previous input normal. The key
                // is the exact bit pattern, so this is bit-identical to
                // transforming each vertex independently.
                let mut last: Option<([u32; 3], Vec3)> = None;
                for v in &src.verts {
                    let key = [
                        v.normal.x.to_bits(),
                        v.normal.y.to_bits(),
                        v.normal.z.to_bits(),
                    ];
                    let normal = match last {
                        Some((cached_key, cached)) if cached_key == key => cached,
                        _ => {
                            let transformed = apply_normal_rows(rows, v.normal);
                            last = Some((key, transformed));
                            transformed
                        }
                    };
                    self.verts.push(Vertex {
                        position: mat.transform_point(v.position),
                        normal,
                        color: Vec4::new(
                            v.color.x * tint.x,
                            v.color.y * tint.y,
                            v.color.z * tint.z,
                            v.color.w * tint.w,
                        ),
                        ..*v
                    });
                }
            }
            None => {
                for v in &src.verts {
                    self.verts.push(Vertex {
                        position: mat.transform_point(v.position),
                        color: Vec4::new(
                            v.color.x * tint.x,
                            v.color.y * tint.y,
                            v.color.z * tint.z,
                            v.color.w * tint.w,
                        ),
                        ..*v
                    });
                }
            }
        }
        self.indices.extend(src.indices.iter().map(|i| i + base));
    }
}

fn face_uvs(half: Vec3, normal: Vec3, scale: f32) -> (Vec2, Vec2) {
    let s = if scale <= 0.0 { 1.0 } else { scale };
    let (u, v) = if normal.x.abs() > 0.5 {
        (half.z * 2.0, half.y * 2.0)
    } else if normal.y.abs() > 0.5 {
        (half.x * 2.0, half.z * 2.0)
    } else {
        (half.x * 2.0, half.y * 2.0)
    };
    (Vec2::new(0.0, 0.0), Vec2::new(u * s, v * s))
}

/// Transforms a normal by the inverse-transpose of `mat`'s upper-left 3x3.
///
/// `ow_math::Mat4` stores a row-major `[f32; 16]` with translation in `m[12..15]`,
/// matching how it is uploaded to GL (`transpose()` is applied only when needed).
pub fn transform_normal(mat: &Mat4, n: Vec3) -> Vec3 {
    match normal_matrix_rows(mat) {
        Some(rows) => apply_normal_rows(rows, n),
        None => n,
    }
}

/// Cofactor rows of the upper-left 3x3, i.e. the inverse-transpose without the
/// determinant scale (normals are normalized afterwards). `None` for singular
/// or non-finite matrices, where the input normal is kept unchanged.
fn normal_matrix_rows(mat: &Mat4) -> Option<[Vec3; 3]> {
    let m = &mat.m;
    if !m.iter().all(|value| value.is_finite()) {
        return None;
    }
    // Columns of the 3x3 are (a, b, c); the inverse-transpose maps n by the
    // cofactor matrix rows, which is exactly (b x c, c x a, a x b).
    let a = Vec3::new(m[0], m[4], m[8]);
    let b = Vec3::new(m[1], m[5], m[9]);
    let c = Vec3::new(m[2], m[6], m[10]);
    // b x c is both the determinant factor and the first cofactor row.
    let bc = b.cross(c);
    let det = a.dot(&bc);
    if det.abs() < 1e-8 {
        return None;
    }
    Some([bc, c.cross(a), a.cross(b)])
}

fn apply_normal_rows(rows: [Vec3; 3], n: Vec3) -> Vec3 {
    Vec3::new(rows[0].dot(&n), rows[1].dot(&n), rows[2].dot(&n)).normalize()
}

/// Recomputes smooth-ish face normals for a mesh (used after raw vertex edits).
pub fn recompute_normals(mesh: &mut MeshBuf) {
    for v in mesh.verts.iter_mut() {
        v.normal = Vec3::ZERO;
    }
    let (triangles, _trailing) = mesh.indices.as_chunks::<3>();
    for tri in triangles {
        let (i0, i1, i2) = (tri[0] as usize, tri[1] as usize, tri[2] as usize);
        if i0 >= mesh.verts.len() || i1 >= mesh.verts.len() || i2 >= mesh.verts.len() {
            continue;
        }
        let p0 = mesh.verts[i0].position;
        let p1 = mesh.verts[i1].position;
        let p2 = mesh.verts[i2].position;
        let n = (p1 - p0).cross(p2 - p0);
        mesh.verts[i0].normal += n;
        mesh.verts[i1].normal += n;
        mesh.verts[i2].normal += n;
    }
    for v in mesh.verts.iter_mut() {
        if v.normal.length_squared() > 1e-12 {
            v.normal = v.normal.normalize();
        } else {
            v.normal = Vec3::UP;
        }
    }
}

/// Convenience: build a transform from position + yaw (radians, +Z forward).
pub fn trs(pos: Vec3, yaw: f32, scale: Vec3) -> Mat4 {
    Mat4::IDENTITY
        .translate(pos)
        .rotate(Quat::from_axis_angle(Vec3::UP, yaw))
        .scale(scale)
}

/// Builds a low-poly humanoid silhouette used when no GTA model is available.
pub fn build_fallback_humanoid(palette: [Vec4; 4]) -> MeshBuf {
    // palette: [coat, trousers, skin, hair]
    let mut m = MeshBuf::new();
    let (coat, trousers, skin, hair) = (palette[0], palette[1], palette[2], palette[3]);

    // Torso (chest to hips)
    m.aabb(Vec3::new(0.0, 1.16, 0.0), Vec3::new(0.25, 0.32, 0.16), coat, 1.0);
    // Shoulders
    m.aabb(Vec3::new(0.0, 1.42, 0.0), Vec3::new(0.31, 0.09, 0.17), coat, 1.0);
    // Head + hair
    m.aabb(Vec3::new(0.0, 1.62, 0.0), Vec3::new(0.115, 0.13, 0.12), skin, 1.0);
    m.aabb(Vec3::new(0.0, 1.72, -0.01), Vec3::new(0.122, 0.05, 0.125), hair, 1.0);
    // Neck
    m.aabb(Vec3::new(0.0, 1.48, 0.0), Vec3::new(0.07, 0.05, 0.07), skin, 1.0);

    // Arms
    for s in [-1.0f32, 1.0] {
        m.aabb(Vec3::new(s * 0.34, 1.20, 0.0), Vec3::new(0.075, 0.24, 0.09), coat, 1.0);
        m.aabb(Vec3::new(s * 0.34, 0.90, 0.02), Vec3::new(0.065, 0.10, 0.07), skin, 1.0);
    }

    // Legs
    for s in [-1.0f32, 1.0] {
        m.aabb(Vec3::new(s * 0.12, 0.72, 0.0), Vec3::new(0.105, 0.20, 0.115), trousers, 1.0);
        m.aabb(Vec3::new(s * 0.12, 0.32, 0.0), Vec3::new(0.095, 0.22, 0.105), trousers, 1.0);
        // boot
        m.aabb(Vec3::new(s * 0.12, 0.07, 0.04), Vec3::new(0.10, 0.07, 0.16), Vec4::new(0.08, 0.07, 0.06, 1.0), 1.0);
    }
    m
}

/// Builds a boxy but readable SUV silhouette for the getaway vehicle fallback.
pub fn build_fallback_suv(body: Vec4) -> MeshBuf {
    let mut m = MeshBuf::new();
    let glass = Vec4::new(0.10, 0.13, 0.16, 1.0);
    let tyre = Vec4::new(0.045, 0.045, 0.05, 1.0);
    let trim = Vec4::new(0.12, 0.12, 0.13, 1.0);

    // Lower body
    m.aabb(Vec3::new(0.0, 0.62, 0.0), Vec3::new(0.98, 0.30, 2.25), body, 1.0);
    // Upper cabin
    m.aabb(Vec3::new(0.0, 1.10, 0.15), Vec3::new(0.90, 0.30, 1.55), body, 1.0);
    // Windscreen / side glass
    m.aabb(Vec3::new(0.0, 1.12, 1.62), Vec3::new(0.86, 0.22, 0.06), glass, 1.0);
    m.aabb(Vec3::new(0.0, 1.12, -1.34), Vec3::new(0.86, 0.20, 0.06), glass, 1.0);
    for s in [-1.0f32, 1.0] {
        m.aabb(Vec3::new(s * 0.91, 1.14, 0.2), Vec3::new(0.03, 0.18, 1.30), glass, 1.0);
    }
    // Bumpers + roof rack
    m.aabb(Vec3::new(0.0, 0.48, 2.28), Vec3::new(1.00, 0.13, 0.10), trim, 1.0);
    m.aabb(Vec3::new(0.0, 0.48, -2.28), Vec3::new(1.00, 0.13, 0.10), trim, 1.0);
    m.aabb(Vec3::new(0.0, 1.42, 0.10), Vec3::new(0.72, 0.05, 1.30), trim, 1.0);
    // Wheels. The tread is an open cylinder, so close both sidewalls with discs:
    // with backface culling on you would otherwise see through the tyre.
    for sx in [-1.0f32, 1.0] {
        for sz in [-1.45f32, 1.45] {
            let (inner_x, outer_x) = (sx * 0.90, sx * 1.10);
            let (outward, inward) = if sx > 0.0 {
                (Vec3::RIGHT, Vec3::LEFT)
            } else {
                (Vec3::LEFT, Vec3::RIGHT)
            };
            m.cylinder(
                Vec3::new(inner_x, 0.42, sz),
                Vec3::new(outer_x, 0.42, sz),
                0.42,
                0.42,
                12,
                tyre,
            );
            m.disc(Vec3::new(outer_x, 0.42, sz), outward, 0.42, 12, tyre);
            m.disc(Vec3::new(inner_x, 0.42, sz), inward, 0.42, 12, tyre);
        }
    }
    // No baked headlights: `Car::append_lights` draws lamps for every
    // procedural car, gated on `headlights_on`, and baked ones would stay lit
    // when the dynamic lamps are off (or wrecked).
    m
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Solves `M^T x = n` by Gaussian elimination: the definition of the
    /// inverse-transpose normal transform, computed without the cofactor
    /// shortcut used by the implementation.
    fn solve_inverse_transpose(mat: &Mat4, n: Vec3) -> Vec3 {
        let rows = [
            [mat.m[0], mat.m[4], mat.m[8]],
            [mat.m[1], mat.m[5], mat.m[9]],
            [mat.m[2], mat.m[6], mat.m[10]],
        ];
        let mut a = [[0.0f32; 4]; 3];
        for (row, target) in a.iter_mut().enumerate() {
            for (col, value) in target.iter_mut().take(3).enumerate() {
                *value = rows[col][row];
            }
        }
        a[0][3] = n.x;
        a[1][3] = n.y;
        a[2][3] = n.z;

        for col in 0..3 {
            let pivot = (col..3)
                .max_by(|&x, &y| {
                    a[x][col]
                        .abs()
                        .partial_cmp(&a[y][col].abs())
                        .unwrap_or(std::cmp::Ordering::Equal)
                })
                .unwrap();
            a.swap(col, pivot);
            let pivot_row = a[col];
            for row_values in a.iter_mut().skip(col + 1) {
                let factor = row_values[col] / pivot_row[col];
                for (value, pivot) in row_values[col..4].iter_mut().zip(&pivot_row[col..4]) {
                    *value -= factor * pivot;
                }
            }
        }

        let mut x = [0.0f32; 3];
        for row in (0..3).rev() {
            let mut sum = a[row][3];
            for (coefficient, value) in a[row][row + 1..3].iter().zip(&x[row + 1..3]) {
                sum -= coefficient * value;
            }
            x[row] = sum / a[row][row];
        }
        Vec3::new(x[0], x[1], x[2]).normalize()
    }

    #[test]
    fn append_transformed_normals_match_the_inverse_transpose() {
        // Rotation plus non-uniform scale and translation: the case where the
        // normal matrix differs from the model matrix.
        let mat = Mat4::IDENTITY
            .translate(Vec3::new(3.0, -2.0, 5.0))
            .rotate(Quat::from_axis_angle(Vec3::UP, 0.7))
            .scale(Vec3::new(0.5, 2.0, 1.5));

        let normals = [
            Vec3::UP,
            Vec3::RIGHT,
            Vec3::FORWARD,
            Vec3::new(0.3, -0.8, 0.5).normalize(),
        ];
        let mut source = MeshBuf::new();
        for normal in normals {
            source
                .verts
                .push(Vertex::new(Vec3::new(1.0, 2.0, 3.0)).with_normal(normal));
        }

        let mut out = MeshBuf::new();
        out.append_transformed(&source, &mat, Vec4::ONE);

        assert_eq!(out.verts.len(), normals.len());
        for (i, normal) in normals.iter().enumerate() {
            let expected = solve_inverse_transpose(&mat, *normal);
            let actual = out.verts[i].normal;
            assert!(
                (expected - actual).length() < 1e-4,
                "normal {i}: expected {expected:?}, got {actual:?}"
            );
            // The public helper keeps the same answer.
            let direct = transform_normal(&mat, *normal);
            assert!((direct - actual).length() < 1e-4);
        }
    }

    #[test]
    fn singular_transform_keeps_the_input_normal() {
        let singular = Mat4::IDENTITY.scale(Vec3::new(1.0, 1.0, 0.0));
        let normal = Vec3::new(0.2, 0.4, 0.9).normalize();
        assert_eq!(transform_normal(&singular, normal), normal);
    }

    #[test]
    fn fallback_suv_has_no_baked_headlights() {
        // `Car::append_lights` draws the front lamps for every procedural car,
        // gated on `headlights_on`. A baked pair here would stay lit when the
        // dynamic lamps are off and double up when they are on.
        let suv = build_fallback_suv(Vec4::ONE);
        // The bumper is the only front geometry past z = 2.3, and it tops out
        // at y = 0.61; headlights sat above it at y 0.62..0.82.
        let baked: Vec<Vec3> = suv
            .verts
            .iter()
            .filter(|v| v.position.z > 2.30 && v.position.y > 0.62)
            .map(|v| v.position)
            .collect();
        assert!(baked.is_empty(), "fallback SUV still bakes headlights: {baked:?}");
    }

    #[test]
    fn fallback_suv_wheels_are_closed_on_both_sidewalls() {
        let suv = build_fallback_suv(Vec4::ONE);
        for sx in [-1.0f32, 1.0] {
            for sz in [-1.45f32, 1.45] {
                for end_x in [sx * 0.90, sx * 1.10] {
                    let hub = Vec3::new(end_x, 0.42, sz);
                    let cap = suv
                        .verts
                        .iter()
                        .find(|v| (v.position - hub).length() < 1e-4)
                        .unwrap_or_else(|| panic!("wheel sidewall at {hub:?} is open"));
                    // The cap faces out of the wheel on the outer end and into
                    // it on the inner end.
                    let expected = (end_x - sx).signum();
                    assert!(
                        (cap.normal.x - expected).abs() < 1e-4,
                        "cap at {hub:?} has normal {:?}, expected x = {expected}",
                        cap.normal
                    );
                }
            }
        }
    }

    #[test]
    fn degenerate_builders_emit_nothing_instead_of_nan_vertices() {
        // Zero-length axes, zero segments and zero normals/directions all used
        // to normalize a zero vector and push NaN geometry.
        let mut m = MeshBuf::new();
        m.cylinder(Vec3::ZERO, Vec3::ZERO, 0.5, 0.5, 8, Vec4::ONE);
        m.cylinder(Vec3::ZERO, Vec3::UP, 0.5, 0.5, 0, Vec4::ONE);
        m.disc(Vec3::ZERO, Vec3::ZERO, 1.0, 12, Vec4::ONE);
        m.disc(Vec3::ZERO, Vec3::UP, 1.0, 0, Vec4::ONE);
        m.ridge(Vec3::ZERO, 5.0, 1.0, 0.5, Vec3::ZERO, 8, Vec4::ONE);
        m.ridge(Vec3::ZERO, 5.0, 1.0, 0.5, Vec3::FORWARD, 0, Vec4::ONE);
        assert!(m.verts.is_empty(), "degenerate builders emitted {:?}", m.verts);
        assert!(m.indices.is_empty());

        // The same builders with usable parameters still produce finite
        // geometry.
        let mut ok = MeshBuf::new();
        ok.cylinder(Vec3::ZERO, Vec3::UP, 0.5, 0.5, 8, Vec4::ONE);
        ok.disc(Vec3::ZERO, Vec3::UP, 1.0, 12, Vec4::ONE);
        ok.ridge(Vec3::ZERO, 5.0, 1.0, 0.5, Vec3::FORWARD, 8, Vec4::ONE);
        assert!(!ok.verts.is_empty());
        assert!(ok.verts.iter().all(|v| {
            v.position.x.is_finite()
                && v.position.y.is_finite()
                && v.position.z.is_finite()
                && v.normal.x.is_finite()
                && v.normal.y.is_finite()
                && v.normal.z.is_finite()
        }));
    }

    #[test]
    fn a_non_finite_transform_keeps_the_input_normal() {
        // NaN slips past the determinant test (`NaN < 1e-8` is false), so the
        // cofactor rows used to come out NaN and poison the normal.
        let mut mat = Mat4::IDENTITY;
        mat.m[0] = f32::NAN;
        let normal = Vec3::new(0.2, 0.4, 0.9).normalize();
        assert_eq!(transform_normal(&mat, normal), normal);
    }

    /// Every bit of one vertex, as `u32`s: all 24 float fields plus the four
    /// bone indices. `Vertex` has no padding (pinned in `ow-render`), so this
    /// covers the whole 112-byte payload.
    fn vertex_bits(v: &Vertex) -> [u32; 28] {
        [
            v.position.x.to_bits(),
            v.position.y.to_bits(),
            v.position.z.to_bits(),
            v.normal.x.to_bits(),
            v.normal.y.to_bits(),
            v.normal.z.to_bits(),
            v.tangent.x.to_bits(),
            v.tangent.y.to_bits(),
            v.tangent.z.to_bits(),
            v.bitangent.x.to_bits(),
            v.bitangent.y.to_bits(),
            v.bitangent.z.to_bits(),
            v.color.x.to_bits(),
            v.color.y.to_bits(),
            v.color.z.to_bits(),
            v.color.w.to_bits(),
            v.uv0.x.to_bits(),
            v.uv0.y.to_bits(),
            v.uv1.x.to_bits(),
            v.uv1.y.to_bits(),
            v.bone_weights.x.to_bits(),
            v.bone_weights.y.to_bits(),
            v.bone_weights.z.to_bits(),
            v.bone_weights.w.to_bits(),
            v.bone_indices[0],
            v.bone_indices[1],
            v.bone_indices[2],
            v.bone_indices[3],
        ]
    }

    /// FNV-1a over the whole buffer: both lengths, every vertex bit and every
    /// index. Any changed byte changes the digest.
    fn mesh_digest(mesh: &MeshBuf) -> u64 {
        fn feed(hash: &mut u64, value: u32) {
            for byte in value.to_le_bytes() {
                *hash ^= byte as u64;
                *hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
            }
        }
        let mut hash = 0xcbf2_9ce4_8422_2325u64;
        feed(&mut hash, mesh.verts.len() as u32);
        feed(&mut hash, mesh.indices.len() as u32);
        for v in &mesh.verts {
            for value in vertex_bits(v) {
                feed(&mut hash, value);
            }
        }
        for &index in &mesh.indices {
            feed(&mut hash, index);
        }
        hash
    }

    /// The pre-optimisation `append_transformed`, kept verbatim as the oracle.
    fn reference_append(dst: &mut MeshBuf, src: &MeshBuf, mat: &Mat4, tint: Vec4) {
        let base = dst.verts.len() as u32;
        let normal_rows = normal_matrix_rows(mat);
        for v in &src.verts {
            let mut nv = *v;
            nv.position = mat.transform_point(v.position);
            nv.normal = match normal_rows {
                Some(rows) => apply_normal_rows(rows, v.normal),
                None => v.normal,
            };
            nv.color = Vec4::new(
                v.color.x * tint.x,
                v.color.y * tint.y,
                v.color.z * tint.z,
                v.color.w * tint.w,
            );
            dst.verts.push(nv);
        }
        dst.indices.extend(src.indices.iter().map(|i| i + base));
    }

    /// Builder output (repeated normals: cache hits) followed by interleaved
    /// normals (cache misses), a zero normal and non-finite vertex fields.
    fn hostile_source() -> MeshBuf {
        let mut m = MeshBuf::new();
        m.aabb(
            Vec3::new(1.0, -2.0, 0.5),
            Vec3::new(0.3, 0.7, 1.1),
            Vec4::new(0.2, 0.9, 0.4, 0.6),
            0.75,
        );
        m.cylinder(
            Vec3::new(-1.0, 0.0, 2.0),
            Vec3::new(0.5, 3.0, -1.0),
            0.4,
            0.1,
            7,
            Vec4::new(1.0, 0.5, 0.25, 0.125),
        );
        m.disc(
            Vec3::new(2.0, 1.0, -3.0),
            Vec3::new(0.3, 0.9, 0.2),
            1.5,
            9,
            Vec4::new(0.1, 0.2, 0.3, 0.4),
        );
        for i in 0..12 {
            let sign = if i % 2 == 0 { 1.0 } else { -1.0 };
            m.verts.push(
                Vertex::new(Vec3::new(i as f32, sign * 0.5, -(i as f32)))
                    .with_normal(Vec3::new(sign, 0.0, 0.0))
                    .with_uv(Vec2::new(i as f32 * 0.25, sign))
                    .with_color(Vec4::new(i as f32 / 12.0, 1.0 - i as f32 / 12.0, sign, 1.0)),
            );
        }
        m.verts.push(
            Vertex::new(Vec3::new(f32::NAN, 1.0, f32::INFINITY))
                .with_normal(Vec3::new(f32::NAN, -0.0, f32::INFINITY))
                .with_uv(Vec2::new(f32::NAN, 0.5))
                .with_color(Vec4::new(0.1, f32::INFINITY, -0.0, f32::NAN)),
        );
        m.verts.push(Vertex::new(Vec3::ZERO).with_normal(Vec3::ZERO));
        m.indices.extend_from_slice(&[0, 1, 2, 2, 1, 0, 7, 8, 9]);
        m
    }

    #[test]
    fn append_transformed_is_bit_identical_to_the_reference() {
        let source = hostile_source();
        let empty = MeshBuf::new();
        let mut huge = Mat4::IDENTITY;
        huge.m[0] = f32::MAX;
        huge.m[5] = f32::MAX;
        huge.m[10] = f32::MAX;
        let mut nan = Mat4::IDENTITY;
        nan.m[0] = f32::NAN;
        let matrices = [
            Mat4::IDENTITY,
            Mat4::translation(Vec3::new(3.0, -2.0, 5.0))
                .rotate(Quat::from_axis_angle(Vec3::UP, 0.7))
                .scale(Vec3::new(0.5, 2.0, 1.5)),
            Mat4::IDENTITY.scale(Vec3::new(1.0, 1.0, 0.0)),
            Mat4::IDENTITY.scale(Vec3::new(1e-4, 1e-4, 1e-4)),
            huge,
            nan,
        ];
        let tints = [
            Vec4::ONE,
            Vec4::new(0.5, -1.0, 2.0, 0.25),
            Vec4::new(f32::NAN, f32::INFINITY, -0.0, 1.0),
        ];

        for mat in matrices {
            for tint in tints {
                // Zero capacity forces the growth path on every append.
                let mut expected = MeshBuf::with_capacity(0, 0);
                let mut actual = MeshBuf::with_capacity(0, 0);
                // Empty input first (must be a no-op), then two real appends so
                // the index base offset is exercised.
                for src in [&empty, &source, &source] {
                    reference_append(&mut expected, src, &mat, tint);
                    actual.append_transformed(src, &mat, tint);
                }
                assert_eq!(actual.indices, expected.indices);
                assert_eq!(actual.verts.len(), expected.verts.len());
                for (i, (a, e)) in actual.verts.iter().zip(&expected.verts).enumerate() {
                    assert_eq!(vertex_bits(a), vertex_bits(e), "vertex {i}, tint {tint:?}");
                }
                assert_eq!(
                    mesh_digest(&actual),
                    mesh_digest(&expected),
                    "buffer digest, tint {tint:?}"
                );
            }
        }
    }

    #[test]
    fn empty_append_does_not_grow_or_change_the_buffer() {
        let mut dst = MeshBuf::with_capacity(4, 6);
        dst.quad(
            Vec3::ZERO,
            Vec3::RIGHT,
            Vec3::new(1.0, 1.0, 0.0),
            Vec3::UP,
            Vec3::FORWARD,
            Vec4::ONE,
        );
        let before = mesh_digest(&dst);
        dst.append_transformed(&MeshBuf::new(), &Mat4::IDENTITY, Vec4::ONE);
        assert_eq!(mesh_digest(&dst), before);
        assert_eq!(dst.verts.capacity(), 4);
        assert_eq!(dst.indices.capacity(), 6);
    }

}