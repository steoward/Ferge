use ow_math::{Vec2, Vec3, Vec4};

#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Vertex {
    pub position: Vec3,
    pub normal: Vec3,
    pub tangent: Vec3,
    pub bitangent: Vec3,
    pub color: Vec4,
    pub uv0: Vec2,
    pub uv1: Vec2,
    pub bone_weights: Vec4,
    pub bone_indices: [u32; 4],
}

impl Vertex {
    /// A vertex at `position` with neutral attributes.
    ///
    /// The default normal/tangent/bitangent are placeholders (`+Y`/`+X`/`+Z`),
    /// not a handedness-correct TBN; author the frame or run
    /// [`compute_tangents`] before normal mapping.
    pub fn new(position: Vec3) -> Self {
        Self {
            position,
            normal: Vec3::UP,
            tangent: Vec3::RIGHT,
            bitangent: Vec3::FORWARD,
            color: Vec4::new(1.0, 1.0, 1.0, 1.0),
            uv0: Vec2::ZERO,
            uv1: Vec2::ZERO,
            bone_weights: Vec4::new(1.0, 0.0, 0.0, 0.0),
            bone_indices: [0, 0, 0, 0],
        }
    }

    pub fn with_normal(mut self, normal: Vec3) -> Self {
        self.normal = normal;
        self
    }

    pub fn with_uv(mut self, uv: Vec2) -> Self {
        self.uv0 = uv;
        self
    }

    pub fn with_color(mut self, color: Vec4) -> Self {
        self.color = color;
        self
    }
}

#[derive(Debug, Clone)]
pub struct VertexBuffer {
    pub vertices: Vec<Vertex>,
    pub vertex_count: usize,
    pub vertex_stride: usize,
}

impl VertexBuffer {
    pub fn new(vertices: Vec<Vertex>) -> Self {
        let vertex_count = vertices.len();
        let vertex_stride = std::mem::size_of::<Vertex>();
        Self {
            vertices,
            vertex_count,
            vertex_stride,
        }
    }

    pub fn empty() -> Self {
        Self {
            vertices: Vec::new(),
            vertex_count: 0,
            vertex_stride: std::mem::size_of::<Vertex>(),
        }
    }

    pub fn add_vertex(&mut self, vertex: Vertex) {
        self.vertices.push(vertex);
        self.vertex_count = self.vertices.len();
    }

    pub fn clear(&mut self) {
        self.vertices.clear();
        self.vertex_count = 0;
    }
}

#[derive(Debug, Clone)]
pub struct IndexBuffer {
    pub indices: Vec<u32>,
    pub index_count: usize,
}

impl IndexBuffer {
    pub fn new(indices: Vec<u32>) -> Self {
        let index_count = indices.len();
        Self {
            indices,
            index_count,
        }
    }

    pub fn empty() -> Self {
        Self {
            indices: Vec::new(),
            index_count: 0,
        }
    }

    pub fn add_index(&mut self, index: u32) {
        self.indices.push(index);
        self.index_count = self.indices.len();
    }

    pub fn clear(&mut self) {
        self.indices.clear();
        self.index_count = 0;
    }
}

#[derive(Debug, Clone)]
pub struct Mesh {
    pub name: String,
    pub vertex_buffer: VertexBuffer,
    pub index_buffer: IndexBuffer,
    pub bounding_box: (Vec3, Vec3),
    pub bounding_sphere: (Vec3, f32),
}

impl Mesh {
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            vertex_buffer: VertexBuffer::empty(),
            index_buffer: IndexBuffer::empty(),
            bounding_box: (Vec3::ZERO, Vec3::ZERO),
            bounding_sphere: (Vec3::ZERO, 0.0),
        }
    }

    pub fn with_vertices(mut self, vertices: Vec<Vertex>) -> Self {
        self.vertex_buffer = VertexBuffer::new(vertices);
        self.calculate_bounds();
        self
    }

    pub fn with_indices(mut self, indices: Vec<u32>) -> Self {
        self.index_buffer = IndexBuffer::new(indices);
        self
    }

    /// Recomputes the bounding box and sphere from the vertex positions.
    ///
    /// Non-finite positions are skipped; an empty (or entirely non-finite)
    /// mesh resets the bounds to zero instead of keeping stale values from a
    /// previous call.
    ///
    /// The sphere radius is an `f32`, so it saturates to infinity when the
    /// true radius cannot be represented (vertices at opposite `f32` extremes:
    /// half the box diagonal is ~5.9e38 > `f32::MAX`). That is still a
    /// conservative bound; consumers that need a finite extent clamp it, as
    /// `shadow_map` does with its slice extent.
    pub fn calculate_bounds(&mut self) {
        let mut min = Vec3::new(f32::INFINITY, f32::INFINITY, f32::INFINITY);
        let mut max = Vec3::new(f32::NEG_INFINITY, f32::NEG_INFINITY, f32::NEG_INFINITY);
        let mut any = false;

        for vertex in &self.vertex_buffer.vertices {
            let p = vertex.position;
            if !finite_vec3(p) {
                continue;
            }
            any = true;
            min.x = min.x.min(p.x);
            min.y = min.y.min(p.y);
            min.z = min.z.min(p.z);
            max.x = max.x.max(p.x);
            max.y = max.y.max(p.y);
            max.z = max.z.max(p.z);
        }

        if !any {
            self.bounding_box = (Vec3::ZERO, Vec3::ZERO);
            self.bounding_sphere = (Vec3::ZERO, 0.0);
            return;
        }

        self.bounding_box = (min, max);
        // Half-and-half avoids overflowing on extreme same-sign coordinates.
        let center = min * 0.5 + max * 0.5;
        let mut max_dist: f32 = 0.0;
        for vertex in &self.vertex_buffer.vertices {
            let p = vertex.position;
            if !finite_vec3(p) {
                continue;
            }
            let dist = (p - center).length();
            max_dist = max_dist.max(dist);
        }
        self.bounding_sphere = (center, max_dist);
    }

    /// Whole triangles only: a trailing partial triangle in the index buffer
    /// is not counted (and is dropped by the draw paths).
    pub fn triangle_count(&self) -> usize {
        self.index_buffer.index_count / 3
    }

    pub fn vertex_count(&self) -> usize {
        self.vertex_buffer.vertex_count
    }
}

/// Computes and assigns orthonormal tangents and bitangents for a triangle mesh.
///
/// Allocating convenience wrapper around [`compute_tangents_into`]; callers that
/// process meshes every frame should keep scratch buffers and use the `_into`
/// variant instead.
pub fn compute_tangents(verts: &mut [Vertex], indices: &[u32]) {
    let mut tangents = Vec::new();
    let mut bitangents = Vec::new();
    compute_tangents_into(verts, indices, &mut tangents, &mut bitangents);
}

/// Unit axis perpendicular to `n`.
///
/// `n` is expected to be unit length and finite. Three orthogonal candidate
/// axes are tried so the result is never parallel to the normal, unlike a
/// fixed `Vec3::RIGHT` fallback (which is degenerate for `n = ±X`).
fn perpendicular_axis(n: Vec3) -> Vec3 {
    for axis in [Vec3::UP, Vec3::RIGHT, Vec3::FORWARD] {
        let candidate = n.cross(axis);
        if candidate.length_squared() > 1.0e-6 {
            return candidate.normalize();
        }
    }
    // Unreachable for a unit `n`; keep a finite answer for degenerate input.
    Vec3::RIGHT
}

fn finite_vec3(v: Vec3) -> bool {
    v.x.is_finite() && v.y.is_finite() && v.z.is_finite()
}

/// Computes tangents/bitangents into caller-provided scratch buffers.
///
/// `tangents` and `bitangents` are resized to `verts.len()` and fully
/// overwritten, so stale entries from an earlier (possibly larger) call never
/// leak into the result; their capacity is reused across calls.
///
/// Triangles that reference a missing vertex are ignored. Every vertex gets a
/// finite, unit-length, mutually orthogonal tangent and bitangent even when its
/// normal is zero/non-finite or the accumulated tangent is parallel to it; the
/// bitangent keeps the UV chart's handedness (it is flipped on mirrored charts).
pub fn compute_tangents_into(
    verts: &mut [Vertex],
    indices: &[u32],
    tangents: &mut Vec<Vec3>,
    bitangents: &mut Vec<Vec3>,
) {
    tangents.clear();
    tangents.resize(verts.len(), Vec3::ZERO);
    bitangents.clear();
    bitangents.resize(verts.len(), Vec3::ZERO);

    for chunk in indices.as_chunks::<3>().0 {
        let i0 = chunk[0] as usize;
        let i1 = chunk[1] as usize;
        let i2 = chunk[2] as usize;

        if i0 >= verts.len() || i1 >= verts.len() || i2 >= verts.len() {
            continue;
        }

        let p0 = verts[i0].position;
        let p1 = verts[i1].position;
        let p2 = verts[i2].position;

        let uv0 = verts[i0].uv0;
        let uv1 = verts[i1].uv0;
        let uv2 = verts[i2].uv0;

        let edge1 = p1 - p0;
        let edge2 = p2 - p0;
        let delta_uv1 = uv1 - uv0;
        let delta_uv2 = uv2 - uv0;

        let det = delta_uv1.x * delta_uv2.y - delta_uv2.x * delta_uv1.y;
        if det.abs() > 1e-6 {
            let f = 1.0 / det;
            let tangent = Vec3::new(
                f * (delta_uv2.y * edge1.x - delta_uv1.y * edge2.x),
                f * (delta_uv2.y * edge1.y - delta_uv1.y * edge2.y),
                f * (delta_uv2.y * edge1.z - delta_uv1.y * edge2.z),
            );
            let bitangent = Vec3::new(
                f * (-delta_uv2.x * edge1.x + delta_uv1.x * edge2.x),
                f * (-delta_uv2.x * edge1.y + delta_uv1.x * edge2.y),
                f * (-delta_uv2.x * edge1.z + delta_uv1.x * edge2.z),
            );

            tangents[i0] += tangent;
            tangents[i1] += tangent;
            tangents[i2] += tangent;

            bitangents[i0] += bitangent;
            bitangents[i1] += bitangent;
            bitangents[i2] += bitangent;
        }
    }

    for (i, v) in verts.iter_mut().enumerate() {
        // Sanitize the authored normal: `normalize` returns zero/non-finite
        // input unchanged, which would propagate NaN into the whole basis.
        let normal = if finite_vec3(v.normal) {
            v.normal.normalize()
        } else {
            Vec3::ZERO
        };
        let n = if normal.length_squared() > 1.0e-12 {
            normal
        } else {
            Vec3::UP
        };

        // Normalize scale-safely first: a tiny UV determinant can make the
        // accumulated tangent overflow, and projecting an infinite vector
        // would produce NaN.
        let accumulated = if finite_vec3(tangents[i]) {
            tangents[i].normalize()
        } else {
            Vec3::ZERO
        };
        // Gram-Schmidt orthogonalize against the normal.
        let ortho = accumulated - n * n.dot(&accumulated);
        let t = if ortho.length_squared() > 1.0e-6 {
            ortho.normalize()
        } else {
            // Missing or parallel accumulated tangent: derive a direction from
            // the normal instead of a fixed RIGHT that may be parallel to it.
            perpendicular_axis(n)
        };

        let mut b = {
            let cross = n.cross(t);
            if cross.length_squared() > 1.0e-6 {
                cross.normalize()
            } else {
                perpendicular_axis(n)
            }
        };
        // Preserve the UV chart's handedness. On a mirrored chart the UV
        // determinant is negative, so the accumulated bitangent points the
        // opposite way from `n x t`; without this flip normal mapping runs
        // backwards on mirrored panels. A zero/degenerate accumulation does
        // not vote, and the basis stays orthonormal either way.
        let accumulated_bitangent = bitangents[i];
        if finite_vec3(accumulated_bitangent) && accumulated_bitangent.dot(&b) < 0.0 {
            b *= -1.0;
        }
        v.tangent = t;
        v.bitangent = b;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::mem::{align_of, offset_of, size_of, size_of_val};

    #[test]
    fn test_vertex_c_abi_layout() {
        assert_eq!(std::mem::size_of::<Vertex>(), 112);
        let v = Vertex::new(Vec3::new(1.0, 2.0, 3.0));
        let base = &v as *const _ as usize;
        let pos_offset = &v.position as *const _ as usize - base;
        let norm_offset = &v.normal as *const _ as usize - base;
        let col_offset = &v.color as *const _ as usize - base;
        let uv0_offset = &v.uv0 as *const _ as usize - base;

        assert_eq!(pos_offset, 0);
        assert_eq!(norm_offset, 12);
        assert_eq!(col_offset, 48);
        assert_eq!(uv0_offset, 64);
    }

    /// Pins every [`Vertex`] field to the offsets the GPU pipeline hands to
    /// `glVertexAttribPointer`, and pins the stride to the size the draw calls
    /// assume.
    ///
    /// The reference table below mirrors `bind_vertex_layout` in
    /// `gpu_deferred.rs` (read-only: that function is private and needs a live
    /// GL context, so it cannot be called from here). `gpu_mesh.rs` binds uv1
    /// at attribute 6 on top of that. Keep the three files in lockstep: if
    /// either side moves, this test fails.
    #[test]
    fn test_vertex_abi_matches_gpu_attribute_layout() {
        // (attribute index, components, byte offset) exactly as bound by
        // `gpu_deferred::bind_vertex_layout`.
        const GPU_ATTRIBUTES: [(u32, i32, usize); 8] = [
            (0, 3, 0),  // position
            (1, 3, 12), // normal
            (2, 4, 48), // color
            (3, 2, 64), // uv0
            (4, 3, 24), // tangent
            (5, 3, 36), // bitangent
            (7, 4, 80), // bone_weights
            (8, 4, 96), // bone_indices
        ];
        // Stride passed to every `glVertexAttribPointer` call.
        const GPU_STRIDE: usize = 112;
        // uv1 is bound separately by `gpu_mesh.rs`.
        const GPU_UV1: (u32, i32, usize) = (6, 2, 72);

        // (attribute index, components, field offset) as laid out by `Vertex`.
        let bound: [(u32, i32, usize); 8] = [
            (0, 3, offset_of!(Vertex, position)),
            (1, 3, offset_of!(Vertex, normal)),
            (2, 4, offset_of!(Vertex, color)),
            (3, 2, offset_of!(Vertex, uv0)),
            (4, 3, offset_of!(Vertex, tangent)),
            (5, 3, offset_of!(Vertex, bitangent)),
            (7, 4, offset_of!(Vertex, bone_weights)),
            (8, 4, offset_of!(Vertex, bone_indices)),
        ];

        for (gpu, cpu) in GPU_ATTRIBUTES.iter().zip(bound) {
            assert_eq!(gpu.0, cpu.0, "attribute index");
            assert_eq!(gpu.1, cpu.1, "attribute {} components", gpu.0);
            assert_eq!(gpu.2, cpu.2, "attribute {} byte offset", gpu.0);
        }

        let v = Vertex::new(Vec3::ZERO);
        assert_eq!(offset_of!(Vertex, uv1), GPU_UV1.2, "uv1 byte offset");
        assert_eq!(
            size_of_val(&v.uv1),
            size_of::<f32>() * GPU_UV1.1 as usize,
            "uv1 size"
        );

        assert_eq!(size_of::<Vertex>(), GPU_STRIDE, "vertex stride");
        assert_eq!(align_of::<Vertex>(), 4);

        // The fields must tile the struct exactly: no hidden padding and no
        // overlap, which is what makes the offsets above a complete ABI.
        let fields: [(usize, usize); 9] = [
            (offset_of!(Vertex, position), size_of_val(&v.position)),
            (offset_of!(Vertex, normal), size_of_val(&v.normal)),
            (offset_of!(Vertex, tangent), size_of_val(&v.tangent)),
            (offset_of!(Vertex, bitangent), size_of_val(&v.bitangent)),
            (offset_of!(Vertex, color), size_of_val(&v.color)),
            (offset_of!(Vertex, uv0), size_of_val(&v.uv0)),
            (offset_of!(Vertex, uv1), size_of_val(&v.uv1)),
            (offset_of!(Vertex, bone_weights), size_of_val(&v.bone_weights)),
            (offset_of!(Vertex, bone_indices), size_of_val(&v.bone_indices)),
        ];
        let mut expected = 0;
        for (offset, size) in fields {
            assert_eq!(offset, expected, "fields must be contiguous");
            expected += size;
        }
        assert_eq!(expected, size_of::<Vertex>());
        assert_eq!(size_of::<Vec2>(), 8);
    }

    /// Deterministic pseudo-random vertex soup with mixed normals and UVs,
    /// including degenerate UVs and unreferenced vertices.
    fn tangent_fixture() -> (Vec<Vertex>, Vec<u32>) {
        let mut state = 0x1234_5678u32;
        let mut next = || {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (state >> 8) as f32 / (u32::MAX >> 8) as f32
        };
        let mut verts = Vec::new();
        for i in 0..16 {
            let normal = Vec3::new(next() - 0.5, next() - 0.5, next() - 0.5).normalize();
            let uv = if i % 5 == 0 {
                // Degenerate UV triangle: forces the det fallback path.
                Vec2::ZERO
            } else {
                Vec2::new(next(), next())
            };
            verts.push(Vertex {
                position: Vec3::new(next() * 10.0, next() * 10.0, next() * 10.0),
                normal,
                uv0: uv,
                ..Vertex::new(Vec3::ZERO)
            });
        }
        // Mixed valid/degenerate triangles and an out-of-range index.
        let indices = vec![
            0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 5, 6, 15, 99, 1, 2,
        ];
        (verts, indices)
    }

    #[test]
    fn test_compute_tangents_into_matches_allocating_variant() {
        let (verts, indices) = tangent_fixture();
        let mut expected = verts.clone();
        compute_tangents(&mut expected, &indices);

        let mut actual = verts;
        let mut tangents = Vec::new();
        let mut bitangents = Vec::new();
        compute_tangents_into(&mut actual, &indices, &mut tangents, &mut bitangents);

        for (a, b) in actual.iter().zip(&expected) {
            assert_eq!(a.tangent, b.tangent);
            assert_eq!(a.bitangent, b.bitangent);
        }
        assert_eq!(tangents.len(), actual.len());
        assert_eq!(bitangents.len(), actual.len());
    }

    #[test]
    fn test_compute_tangents_into_reuses_scratch_across_calls() {
        let (verts, indices) = tangent_fixture();
        let mut scratch_a = Vec::new();
        let mut scratch_b = Vec::new();
        let mut first = verts.clone();
        compute_tangents_into(&mut first, &indices, &mut scratch_a, &mut scratch_b);
        let capacity_a = scratch_a.capacity();
        let capacity_b = scratch_b.capacity();
        assert!(capacity_a >= first.len());

        // Second call with fewer vertices: stale tail entries must be dropped
        // and the existing capacity reused.
        let mut second = verts[..4].to_vec();
        let indices = vec![0, 1, 2];
        compute_tangents_into(&mut second, &indices, &mut scratch_a, &mut scratch_b);
        assert_eq!(scratch_a.len(), 4);
        assert_eq!(scratch_b.len(), 4);
        assert!(scratch_a.capacity() >= capacity_a);
        assert!(scratch_b.capacity() >= capacity_b);

        let mut reference = verts[..4].to_vec();
        compute_tangents(&mut reference, &indices);
        for (a, b) in second.iter().zip(&reference) {
            assert_eq!(a.tangent, b.tangent);
            assert_eq!(a.bitangent, b.bitangent);
        }
    }

    /// A triangle in the XY plane whose UVs produce `tangent = +X`.
    fn single_triangle() -> Vec<Vertex> {
        vec![
            Vertex {
                position: Vec3::new(0.0, 0.0, 0.0),
                normal: Vec3::UP,
                uv0: Vec2::new(0.0, 0.0),
                ..Vertex::new(Vec3::ZERO)
            },
            Vertex {
                position: Vec3::new(1.0, 0.0, 0.0),
                normal: Vec3::UP,
                uv0: Vec2::new(1.0, 0.0),
                ..Vertex::new(Vec3::ZERO)
            },
            Vertex {
                position: Vec3::new(0.0, 1.0, 0.0),
                normal: Vec3::UP,
                uv0: Vec2::new(0.0, 1.0),
                ..Vertex::new(Vec3::ZERO)
            },
        ]
    }

    #[test]
    fn test_tangent_basis_is_orthonormal_for_degenerate_normals() {
        // The accumulated tangent is +X, so a +X normal is parallel to it and
        // the old fixed-RIGHT fallback produced a zero bitangent.
        for normal in [
            Vec3::RIGHT,
            Vec3::ZERO,
            Vec3::new(f32::NAN, 0.0, 0.0),
            Vec3::new(f32::INFINITY, 0.0, 0.0),
        ] {
            let mut verts = single_triangle();
            for v in &mut verts {
                v.normal = normal;
            }
            compute_tangents(&mut verts, &[0, 1, 2]);

            for v in &verts {
                for (label, axis) in [("tangent", v.tangent), ("bitangent", v.bitangent)] {
                    assert!(
                        axis.x.is_finite() && axis.y.is_finite() && axis.z.is_finite(),
                        "{label} must be finite for normal {normal:?}, got {axis:?}"
                    );
                    assert!(
                        (axis.length() - 1.0).abs() < 1.0e-5,
                        "{label} must be unit length for normal {normal:?}, got {axis:?}"
                    );
                }
                assert!(
                    v.tangent.dot(&v.bitangent).abs() < 1.0e-5,
                    "TBN must be orthogonal for normal {normal:?}"
                );
            }
        }
    }

    #[test]
    fn test_compute_tangents_ignores_out_of_range_indices() {
        let mut with_bad = single_triangle();
        compute_tangents(&mut with_bad, &[0, 1, 9, 0, 1, 2, 2, 4, 5]);
        let mut only_valid = single_triangle();
        compute_tangents(&mut only_valid, &[0, 1, 2]);
        for (a, b) in with_bad.iter().zip(&only_valid) {
            assert_eq!(a.tangent, b.tangent, "partial out-of-range triangles contribute nothing");
            assert_eq!(a.bitangent, b.bitangent);
        }

        // A list that references no vertex still yields a usable fallback.
        let mut all_bad = single_triangle();
        compute_tangents(&mut all_bad, &[7, 8, 9]);
        for v in &all_bad {
            assert!(v.tangent.length() > 0.5);
            assert!(v.bitangent.length() > 0.5);
        }
    }

    #[test]
    fn test_mirrored_uvs_preserve_bitangent_handedness() {
        // Same triangle and normal, only the V coordinate of the last vertex is
        // mirrored: det(UV) flips sign, so the accumulated bitangent flips too.
        let triangle = |v: f32| {
            vec![
                Vertex {
                    position: Vec3::new(0.0, 0.0, 0.0),
                    normal: Vec3::FORWARD,
                    uv0: Vec2::new(0.0, 0.0),
                    ..Vertex::new(Vec3::ZERO)
                },
                Vertex {
                    position: Vec3::new(1.0, 0.0, 0.0),
                    normal: Vec3::FORWARD,
                    uv0: Vec2::new(1.0, 0.0),
                    ..Vertex::new(Vec3::ZERO)
                },
                Vertex {
                    position: Vec3::new(0.0, 1.0, 0.0),
                    normal: Vec3::FORWARD,
                    uv0: Vec2::new(0.0, v),
                    ..Vertex::new(Vec3::ZERO)
                },
            ]
        };

        for (v, expected_handedness) in [(1.0, 1.0), (-1.0, -1.0)] {
            let mut verts = triangle(v);
            let mut tangents = Vec::new();
            let mut bitangents = Vec::new();
            compute_tangents_into(&mut verts, &[0, 1, 2], &mut tangents, &mut bitangents);

            for (i, vertex) in verts.iter().enumerate() {
                assert!((vertex.tangent.length() - 1.0).abs() < 1.0e-5);
                assert!((vertex.bitangent.length() - 1.0).abs() < 1.0e-5);
                assert!(vertex.tangent.dot(&vertex.bitangent).abs() < 1.0e-5);
                assert!(
                    vertex.bitangent.dot(&bitangents[i]) > 0.0,
                    "stored bitangent must agree in sign with the accumulated one (v = {v})"
                );
                // `n x t` is the non-mirrored handedness; a mirrored chart flips it.
                let geometric = vertex.normal.cross(vertex.tangent);
                assert!(
                    (vertex.bitangent.dot(&geometric) - expected_handedness).abs() < 1.0e-5,
                    "wrong handedness for v = {v}: {}",
                    vertex.bitangent.dot(&geometric)
                );
            }
        }
    }

    #[test]
    fn test_bounds_reset_and_skip_non_finite_positions() {
        let mut mesh = Mesh::new("bounds").with_vertices(vec![
            Vertex::new(Vec3::new(1.0, 2.0, 3.0)),
            Vertex::new(Vec3::new(-1.0, 0.0, 1.0)),
        ]);
        assert_eq!(
            mesh.bounding_box,
            (Vec3::new(-1.0, 0.0, 1.0), Vec3::new(1.0, 2.0, 3.0))
        );
        let (center, radius) = mesh.bounding_sphere;
        assert!(center.x.is_finite() && center.y.is_finite() && center.z.is_finite());
        assert!(radius.is_finite() && radius > 0.0);

        // A non-finite position must not poison the bounds.
        mesh.vertex_buffer
            .add_vertex(Vertex::new(Vec3::new(f32::NAN, 0.0, 0.0)));
        mesh.calculate_bounds();
        assert_eq!(
            mesh.bounding_box,
            (Vec3::new(-1.0, 0.0, 1.0), Vec3::new(1.0, 2.0, 3.0))
        );

        // An empty mesh resets instead of keeping stale bounds.
        mesh.vertex_buffer.clear();
        mesh.calculate_bounds();
        assert_eq!(mesh.bounding_box, (Vec3::ZERO, Vec3::ZERO));
        assert_eq!(mesh.bounding_sphere, (Vec3::ZERO, 0.0));

        // So does a mesh whose positions are all non-finite.
        mesh.vertex_buffer
            .add_vertex(Vertex::new(Vec3::new(f32::INFINITY, 0.0, 0.0)));
        mesh.calculate_bounds();
        assert_eq!(mesh.bounding_box, (Vec3::ZERO, Vec3::ZERO));
        assert_eq!(mesh.bounding_sphere, (Vec3::ZERO, 0.0));
    }

    /// Adversarial synthetic geometry (no asset files) stays finite and
    /// in-bounds: huge-but-finite coordinates, a triangle whose three indices
    /// are identical, an overlapping/duplicated index list, and a zero-vertex
    /// mesh with a non-empty index buffer.
    #[test]
    fn hostile_geometry_stays_finite_and_in_bounds() {
        // (1) 1e30 is finite, but squaring it overflows f32: the bounds must be
        // computed without that overflow (`Vec3::length` is a f64 hypot chain).
        let mut mesh = Mesh::new("huge").with_vertices(vec![
            Vertex::new(Vec3::new(1.0e30, 0.0, 0.0)),
            Vertex::new(Vec3::new(-1.0e30, 0.0, 0.0)),
            Vertex::new(Vec3::new(0.0, 1.0e30, 0.0)),
        ]);
        mesh.index_buffer = IndexBuffer::new(vec![0, 1, 2]);
        mesh.calculate_bounds();
        let (min, max) = mesh.bounding_box;
        let (center, radius) = mesh.bounding_sphere;
        for value in [min, max, center] {
            assert!(
                value.x.is_finite() && value.y.is_finite() && value.z.is_finite(),
                "bounds {value:?} from finite coordinates"
            );
        }
        assert!(radius.is_finite() && radius >= 1.0e30, "radius {radius}");
        assert_eq!(mesh.triangle_count(), 1);

        // (2) A degenerate triangle (three identical indices) and (3) an
        // overlapping list that repeats the same triangle: both must produce a
        // finite, unit-length tangent basis instead of a NaN from a zero-area
        // uv determinant.
        let quad = tangent_fixture();
        let mut vertices = quad.0.clone();
        let degenerate = [0u32, 0, 0, 0, 1, 2, 0, 1, 2, 2, 2, 2];
        super::compute_tangents(&mut vertices, &degenerate);
        for vertex in &vertices {
            assert!(
                vertex.tangent.x.is_finite()
                    && vertex.tangent.y.is_finite()
                    && vertex.tangent.z.is_finite(),
                "tangent {:?} from a degenerate index list",
                vertex.tangent
            );
            assert!(
                (vertex.tangent.length() - 1.0).abs() < 1.0e-3,
                "tangent {:?} must stay unit length",
                vertex.tangent
            );
            assert!(
                vertex.bitangent.x.is_finite()
                    && vertex.bitangent.y.is_finite()
                    && vertex.bitangent.z.is_finite(),
                "bitangent {:?} from a degenerate index list",
                vertex.bitangent
            );
        }

        // (4) A zero-vertex mesh with a non-empty index buffer: drawing range is
        // reported as-is, but nothing may panic and the bounds reset to zero.
        let empty = Mesh::new("empty").with_indices(vec![0, 1, 2]);
        let mut empty = empty;
        empty.calculate_bounds();
        assert_eq!(empty.vertex_count(), 0);
        assert_eq!(empty.triangle_count(), 1, "the index count is reported verbatim");
        assert_eq!(empty.bounding_box, (Vec3::ZERO, Vec3::ZERO));
        assert_eq!(empty.bounding_sphere, (Vec3::ZERO, 0.0));
        let mut no_vertices: Vec<Vertex> = Vec::new();
        super::compute_tangents(&mut no_vertices, &[0, 1, 2]);
        assert!(no_vertices.is_empty(), "no vertex may be invented");
    }

    /// Adversarial vertex soup: normals and UVs are drawn from a pool of NaN,
    /// infinities, the `f32` extremes, subnormals and zero; positions mix the
    /// same values with moderate coordinates; and the index list mixes valid,
    /// repeated and out-of-range triangles.
    ///
    /// Contracts pinned on every round:
    /// - the bounding box stays ordered (`min <= max` per axis) and its centre
    ///   stays finite;
    /// - every finite position lies inside the box and within the sphere
    ///   radius;
    /// - `compute_tangents` leaves every vertex with a finite, unit-length,
    ///   mutually orthogonal tangent/bitangent pair, whatever the normal or UV.
    ///
    /// The `f32` corners at the top are the largest representable positions:
    /// the box must still stay ordered and its centre finite. The sphere
    /// radius saturates to infinity there because no `f32` radius can enclose
    /// those corners (half the box diagonal is ~5.9e38 > `f32::MAX`), which is
    /// the one non-finite result `calculate_bounds` documents.
    #[test]
    fn hostile_vertex_soup_keeps_bounds_and_tangent_basis_valid() {
        let mesh = Mesh::new("extreme").with_vertices(vec![
            Vertex::new(Vec3::new(f32::MAX, f32::MAX, f32::MAX)),
            Vertex::new(Vec3::new(-f32::MAX, -f32::MAX, -f32::MAX)),
            Vertex::new(Vec3::new(f32::MAX, -f32::MAX, 0.0)),
        ]);
        let (min, max) = mesh.bounding_box;
        assert!(min.x <= max.x && min.y <= max.y && min.z <= max.z);
        let (center, radius) = mesh.bounding_sphere;
        assert!(center.x.is_finite() && center.y.is_finite() && center.z.is_finite());
        assert!(radius >= 0.0);

        let mut state = 0x9e37_79b9u32;
        let mut next = || {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            state
        };
        // Normals and UVs get the full hostile pool; positions are mostly
        // moderate so that finite-radius spheres are actually exercised
        // (the extreme positions are the block above).
        let pick = |bits: u32| -> f32 {
            match bits % 8 {
                0 => f32::NAN,
                1 => f32::INFINITY,
                2 => f32::NEG_INFINITY,
                3 => f32::MAX,
                4 => -f32::MAX,
                5 => f32::MIN_POSITIVE,
                6 => 0.0,
                _ => (bits as f32) / 1.0e9,
            }
        };
        let coord = |bits: u32| -> f32 {
            match bits % 16 {
                0 => f32::NAN,
                1 => f32::INFINITY,
                2 => f32::NEG_INFINITY,
                3 => f32::MAX,
                4 => -f32::MAX,
                _ => (bits as f32 / u32::MAX as f32) * 20.0 - 10.0,
            }
        };
        let finite = |v: Vec3| v.x.is_finite() && v.y.is_finite() && v.z.is_finite();
        let mut saw_positive_radius = false;
        for round in 0..512 {
            let n = (next() % 16) as usize;
            let mut verts: Vec<Vertex> = (0..n)
                .map(|_| {
                    // One extra draw per vertex: a vertex consumes eight values
                    // and the generator's low bits cycle with period eight, so
                    // without it every vertex in a round would be identical.
                    let _phase = next();
                    Vertex {
                        position: Vec3::new(coord(next()), coord(next()), coord(next())),
                        normal: Vec3::new(pick(next()), pick(next()), pick(next())),
                        uv0: Vec2::new(pick(next()), pick(next())),
                        ..Vertex::new(Vec3::ZERO)
                    }
                })
                .collect();
            let indices: Vec<u32> = (0..(next() % 30)).map(|_| next() % (n as u32 + 3)).collect();
            let mut mesh = Mesh::new("soup").with_vertices(verts.clone());
            mesh.index_buffer = IndexBuffer::new(indices.clone());
            mesh.calculate_bounds();
            let (min, max) = mesh.bounding_box;
            assert!(
                min.x <= max.x && min.y <= max.y && min.z <= max.z,
                "round {round}: inverted box {min:?} {max:?}"
            );
            let (center, radius) = mesh.bounding_sphere;
            assert!(
                center.x.is_finite() && center.y.is_finite() && center.z.is_finite(),
                "round {round}: non-finite centre {center:?}"
            );
            if radius.is_finite() && radius > 0.0 {
                saw_positive_radius = true;
            }
            for vertex in &verts {
                let p = vertex.position;
                if !finite(p) {
                    continue;
                }
                assert!(
                    min.x <= p.x && p.x <= max.x
                        && min.y <= p.y && p.y <= max.y
                        && min.z <= p.z && p.z <= max.z,
                    "round {round}: {p:?} outside {min:?}..{max:?}"
                );
                assert!(
                    (p - center).length() <= radius,
                    "round {round}: {p:?} outside sphere {center:?} r={radius}"
                );
            }
            compute_tangents(&mut verts, &indices);
            for v in &verts {
                assert!(
                    finite(v.tangent) && finite(v.bitangent),
                    "round {round}: non-finite basis {v:?}"
                );
                assert!(
                    (v.tangent.length() - 1.0).abs() < 1.0e-3
                        && (v.bitangent.length() - 1.0).abs() < 1.0e-3,
                    "round {round}: non-unit basis {v:?}"
                );
                assert!(
                    v.tangent.dot(&v.bitangent).abs() < 1.0e-3,
                    "round {round}: non-orthogonal basis {v:?}"
                );
            }
        }
        assert!(
            saw_positive_radius,
            "the soup must exercise a non-trivial bounding sphere"
        );
    }
}

