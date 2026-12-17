//! Modern GPU-resident mesh buffer using Vertex Array Objects (VAO),
//! Vertex Buffer Objects (VBO), and Element Buffer Objects (EBO).
//!
//! Replaces CPU client-memory pointer streaming (`glVertexAttribPointer` with raw heap pointers)
//! with high-throughput VRAM-resident geometry.
//!
//! # Hardening
//!
//! The upload paths defend against malformed mesh data and partial GL failures:
//!
//! - non-finite vertex components are replaced with neutral values before upload;
//! - indices are reduced to complete triangles that address an existing vertex;
//! - buffer sizes and draw counts that do not fit the GL integer types are rejected;
//! - a failed upload releases every object it created and leaves an inert mesh
//!   whose [`GpuMesh::draw`] is a no-op;
//! - the GL error queue is drained in bounded batches and the first error is
//!   kept on the mesh ([`GpuMesh::last_error`]) instead of being discarded;
//! - the VAO and array-buffer bindings that were current before a call are restored;
//! - releasing is idempotent, so a mesh can never be deleted twice.

use std::borrow::Cow;
use std::ffi::c_void;
use std::mem::{offset_of, size_of};

use ow_math::{Vec2, Vec3, Vec4};
use ow_platform::gl;

use crate::mesh::Vertex;

/// Currently bound array buffer (`GL_ARRAY_BUFFER_BINDING`).
const GL_ARRAY_BUFFER_BINDING: u32 = 0x8894;
/// Currently bound vertex array (`GL_VERTEX_ARRAY_BINDING`).
const GL_VERTEX_ARRAY_BINDING: u32 = 0x85B5;
/// `GL_NO_ERROR`.
const GL_NO_ERROR: u32 = 0;

/// Upper bound on the GL errors one drain reads.
///
/// A conforming driver queues at most one error per failed command and clears
/// it when read, so real workloads stop far below this; the cap only keeps a
/// broken driver that reports errors forever from spinning the thread.
const MAX_GL_ERRORS_PER_DRAIN: usize = 32;

/// Operation names reported in [`GlError::operation`].
const CREATE_OPERATION: &str = "GpuMesh::create";
const UPDATE_VERTICES_OPERATION: &str = "GpuMesh::update_vertices";
const UPDATE_INDICES_OPERATION: &str = "GpuMesh::update_indices";

/// Vertex attribute layout uploaded for every mesh.
///
/// `(location, components, byte offset)`. Offsets are derived from the
/// `Vertex` struct itself so the uploaded layout cannot drift from the CPU
/// representation.
const VERTEX_ATTRIBUTES: [(u32, i32, usize); 9] = [
    (0, 3, offset_of!(Vertex, position)),
    (1, 3, offset_of!(Vertex, normal)),
    (2, 3, offset_of!(Vertex, tangent)),
    (3, 3, offset_of!(Vertex, bitangent)),
    (4, 4, offset_of!(Vertex, color)),
    (5, 2, offset_of!(Vertex, uv0)),
    (6, 2, offset_of!(Vertex, uv1)),
    (7, 4, offset_of!(Vertex, bone_weights)),
    (8, 4, offset_of!(Vertex, bone_indices)),
];

/// Attribute layout the engine's shaders actually bind: position, normal,
/// colour, uv0, tangent, bitangent.
///
/// This mirrors the layout uploaded by the deferred G-buffer and by the
/// Prologue's forward PBR program. `GpuMesh`'s own default layout instead
/// follows the field order of [`Vertex`] (tangent before colour, uv0 after
/// colour), which no engine shader consumes; a batch that is really drawn must
/// use this one.
pub const ENGINE_VERTEX_ATTRIBUTES: [(u32, i32, usize); 6] = [
    (0, 3, offset_of!(Vertex, position)),
    (1, 3, offset_of!(Vertex, normal)),
    (2, 4, offset_of!(Vertex, color)),
    (3, 2, offset_of!(Vertex, uv0)),
    (4, 3, offset_of!(Vertex, tangent)),
    (5, 3, offset_of!(Vertex, bitangent)),
];

/// The OpenGL entry points [`GpuMesh`] needs.
///
/// Implemented by [`RealGl`] in production and by a recording fake in tests,
/// so upload/lifecycle behaviour is testable without a GL context.
trait MeshGl {
    fn gen_vertex_array(&self) -> u32;
    fn gen_buffer(&self) -> u32;
    fn bind_vertex_array(&self, vao: u32);
    fn bind_buffer(&self, target: u32, buffer: u32);
    fn buffer_data(&self, target: u32, size: isize, data: *const c_void, usage: u32);
    fn buffer_sub_data(&self, target: u32, offset: isize, size: isize, data: *const c_void);
    fn enable_vertex_attrib_array(&self, index: u32);
    fn vertex_attrib_pointer(
        &self,
        index: u32,
        size: i32,
        ty: u32,
        normalized: bool,
        stride: i32,
        pointer: *const c_void,
    );
    fn draw_elements(&self, mode: u32, count: i32, ty: u32, indices: *const c_void);
    fn delete_buffer(&self, buffer: u32);
    fn delete_vertex_array(&self, vao: u32);
    fn get_error(&self) -> u32;
    fn get_integer(&self, pname: u32) -> i32;
}

/// Production [`MeshGl`] backed by the platform OpenGL bindings.
struct RealGl;

impl MeshGl for RealGl {
    fn gen_vertex_array(&self) -> u32 {
        let mut vao = 0;
        unsafe { gl::glGenVertexArrays(1, &mut vao) };
        vao
    }

    fn gen_buffer(&self) -> u32 {
        let mut buffer = 0;
        unsafe { gl::glGenBuffers(1, &mut buffer) };
        buffer
    }

    fn bind_vertex_array(&self, vao: u32) {
        unsafe { gl::glBindVertexArray(vao) };
    }

    fn bind_buffer(&self, target: u32, buffer: u32) {
        unsafe { gl::glBindBuffer(target, buffer) };
    }

    fn buffer_data(&self, target: u32, size: isize, data: *const c_void, usage: u32) {
        unsafe { gl::glBufferData(target, size, data, usage) };
    }

    fn buffer_sub_data(&self, target: u32, offset: isize, size: isize, data: *const c_void) {
        unsafe { gl::glBufferSubData(target, offset, size, data) };
    }

    fn enable_vertex_attrib_array(&self, index: u32) {
        unsafe { gl::glEnableVertexAttribArray(index) };
    }

    fn vertex_attrib_pointer(
        &self,
        index: u32,
        size: i32,
        ty: u32,
        normalized: bool,
        stride: i32,
        pointer: *const c_void,
    ) {
        unsafe { gl::glVertexAttribPointer(index, size, ty, normalized, stride, pointer) };
    }

    fn draw_elements(&self, mode: u32, count: i32, ty: u32, indices: *const c_void) {
        unsafe { gl::glDrawElements(mode, count, ty, indices) };
    }

    fn delete_buffer(&self, buffer: u32) {
        unsafe { gl::glDeleteBuffers(1, &buffer) };
    }

    fn delete_vertex_array(&self, vao: u32) {
        unsafe { gl::glDeleteVertexArrays(1, &vao) };
    }

    fn get_error(&self) -> u32 {
        unsafe { gl::glGetError() }
    }

    fn get_integer(&self, pname: u32) -> i32 {
        let mut value = 0;
        unsafe { gl::glGetIntegerv(pname, &mut value) };
        value
    }
}

/// A GL error observed by a [`GpuMesh`] operation.
///
/// GL keeps errors in a queue and clears each one only when it is read, so the
/// upload paths drain the whole queue (bounded) and keep the first error here
/// instead of discarding it. Errors that were already queued before an
/// operation are attributed to it as well: GL cannot tell where they came
/// from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GlError {
    /// The operation that observed the error, e.g. `"GpuMesh::create"`.
    pub operation: &'static str,
    /// The first GL error code read from the queue.
    pub code: u32,
    /// How many further errors were drained after the first.
    pub additional: usize,
    /// Whether the drain hit its cap, leaving errors queued for the next check.
    pub truncated: bool,
}

/// Errors read from the GL queue by one bounded drain.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
struct GlErrorDrain {
    /// First error code read, or `GL_NO_ERROR` when the queue was clean.
    first: u32,
    /// Further errors read after the first.
    additional: usize,
    /// Whether the cap was reached; the queue may still hold errors.
    truncated: bool,
}

impl GlErrorDrain {
    fn is_clean(self) -> bool {
        self.first == GL_NO_ERROR
    }

    /// Folds a later drain into this one, keeping the earlier first error.
    fn absorb(&mut self, later: Self) {
        if !later.is_clean() {
            if self.is_clean() {
                self.first = later.first;
            } else {
                self.additional += 1;
            }
            self.additional += later.additional;
        }
        self.truncated |= later.truncated;
    }

    /// The public report for `operation`, or `None` when nothing was read.
    fn report(self, operation: &'static str) -> Option<GlError> {
        if self.is_clean() {
            return None;
        }
        Some(GlError {
            operation,
            code: self.first,
            additional: self.additional,
            truncated: self.truncated,
        })
    }
}

/// Reads the GL error queue up to [`MAX_GL_ERRORS_PER_DRAIN`] entries.
///
/// The queue is drained so a later check cannot attribute an old failure to a
/// new operation, and the first error is kept for [`GlError`] instead of being
/// thrown away.
fn drain_gl_errors(api: &impl MeshGl) -> GlErrorDrain {
    let mut drain = GlErrorDrain::default();
    for _ in 0..MAX_GL_ERRORS_PER_DRAIN {
        let error = api.get_error();
        if error == GL_NO_ERROR {
            return drain;
        }
        if drain.is_clean() {
            drain.first = error;
        } else {
            drain.additional += 1;
        }
    }
    drain.truncated = true;
    drain
}

/// A GPU-resident geometry mesh with a Vertex Array Object and VRAM buffers.
#[derive(Debug)]
pub struct GpuMesh {
    pub vao: u32,
    pub vbo: u32,
    pub ebo: u32,
    pub index_count: usize,
    pub vertex_count: usize,
    pub is_dynamic: bool,
    /// Most recent GL error observed by this mesh, if any.
    last_error: Option<GlError>,
}

impl GpuMesh {
    /// Creates a static GPU mesh loaded directly into dedicated VRAM (`GL_STATIC_DRAW`).
    ///
    /// Non-finite vertex components are sanitised and indices that do not form a
    /// complete triangle inside the vertex range are dropped before upload.
    pub fn new_static(vertices: &[Vertex], indices: &[u32]) -> Self {
        Self::create(vertices, indices, false)
    }

    /// Creates a dynamic GPU mesh that can be updated per-frame (`GL_DYNAMIC_DRAW`).
    ///
    /// Non-finite vertex components are sanitised and indices that do not form a
    /// complete triangle inside the vertex range are dropped before upload.
    pub fn new_dynamic(vertices: &[Vertex], indices: &[u32]) -> Self {
        Self::create(vertices, indices, true)
    }

    /// The most recent GL error observed by an upload or update on this mesh.
    ///
    /// The upload paths drain the GL error queue in bounded batches and keep
    /// the first error instead of discarding it. The value is a diagnostic
    /// breadcrumb that is only replaced by a newer error: a later successful
    /// operation does not clear it, and an inert mesh keeps the error that
    /// made it inert. `None` means no error has been observed.
    pub fn last_error(&self) -> Option<GlError> {
        self.last_error
    }

    fn create(vertices: &[Vertex], indices: &[u32], dynamic: bool) -> Self {
        Self::create_with(&RealGl, vertices, indices, dynamic)
    }

    fn create_with(
        api: &impl MeshGl,
        vertices: &[Vertex],
        indices: &[u32],
        dynamic: bool,
    ) -> Self {
        Self::create_with_layout(api, vertices, indices, dynamic, &VERTEX_ATTRIBUTES)
    }

    fn create_with_layout(
        api: &impl MeshGl,
        vertices: &[Vertex],
        indices: &[u32],
        dynamic: bool,
        layout: &[(u32, i32, usize)],
    ) -> Self {
        let vertices = sanitized_vertices(vertices);
        let indices = sanitized_indices(indices, vertices.len());
        let (Some(vertex_bytes), Some(index_bytes)) = (
            buffer_size(vertices.len(), size_of::<Vertex>()),
            buffer_size(indices.len(), size_of::<u32>()),
        ) else {
            return Self::inert(dynamic);
        };

        // No usable context or VAO extension: stay inert instead of
        // configuring attribute state on the default vertex array.
        let vao = api.gen_vertex_array();
        // Errors left behind by earlier code are drained and reported rather
        // than discarded, so the upload's own failures stay attributable.
        let mut errors = drain_gl_errors(api);
        if vao == 0 {
            let mut mesh = Self::inert(dynamic);
            mesh.last_error = errors.report(CREATE_OPERATION);
            return mesh;
        }

        let previous_vao = api.get_integer(GL_VERTEX_ARRAY_BINDING) as u32;
        let previous_array_buffer = api.get_integer(GL_ARRAY_BUFFER_BINDING) as u32;
        let usage = usage_for(dynamic);

        api.bind_vertex_array(vao);

        let vbo = api.gen_buffer();
        api.bind_buffer(gl::GL_ARRAY_BUFFER, vbo);
        api.buffer_data(gl::GL_ARRAY_BUFFER, vertex_bytes, data_ptr(&vertices[..]), usage);

        let ebo = api.gen_buffer();
        api.bind_buffer(gl::GL_ELEMENT_ARRAY_BUFFER, ebo);
        api.buffer_data(gl::GL_ELEMENT_ARRAY_BUFFER, index_bytes, data_ptr(&indices[..]), usage);

        let stride = size_of::<Vertex>() as i32;
        for &(location, components, offset) in layout {
            api.enable_vertex_attrib_array(location);
            api.vertex_attrib_pointer(
                location,
                components,
                gl::GL_FLOAT,
                false,
                stride,
                offset as *const c_void,
            );
        }

        // The element-buffer binding belongs to the VAO, so restoring the
        // previous VAO restores it. The array-buffer binding is global.
        api.bind_buffer(gl::GL_ARRAY_BUFFER, previous_array_buffer);
        api.bind_vertex_array(previous_vao);

        let after = drain_gl_errors(api);
        errors.absorb(after);

        let mut mesh = Self {
            vao,
            vbo,
            ebo,
            index_count: indices.len(),
            vertex_count: vertices.len(),
            is_dynamic: dynamic,
            last_error: errors.report(CREATE_OPERATION),
        };
        if vbo == 0 || ebo == 0 || !after.is_clean() {
            mesh.release(api);
        }
        mesh
    }

    /// Updates existing vertex data in a dynamic mesh buffer.
    ///
    /// The buffer is re-specified when growing and updated in place otherwise;
    /// non-finite components are sanitised first. Does nothing for an inert
    /// (failed or released) mesh.
    pub fn update_vertices(&mut self, vertices: &[Vertex]) {
        self.update_vertices_with(&RealGl, vertices);
    }

    fn update_vertices_with(&mut self, api: &impl MeshGl, vertices: &[Vertex]) {
        if self.vao == 0 || self.vbo == 0 {
            return;
        }
        let vertices = sanitized_vertices(vertices);
        let Some(bytes) = buffer_size(vertices.len(), size_of::<Vertex>()) else {
            return;
        };

        let mut errors = drain_gl_errors(api);

        let previous_array_buffer = api.get_integer(GL_ARRAY_BUFFER_BINDING) as u32;
        api.bind_buffer(gl::GL_ARRAY_BUFFER, self.vbo);
        if vertices.len() > self.vertex_count {
            api.buffer_data(gl::GL_ARRAY_BUFFER, bytes, data_ptr(&vertices[..]), self.usage());
        } else if !vertices.is_empty() {
            api.buffer_sub_data(gl::GL_ARRAY_BUFFER, 0, bytes, data_ptr(&vertices[..]));
        }
        api.bind_buffer(gl::GL_ARRAY_BUFFER, previous_array_buffer);

        let after = drain_gl_errors(api);
        errors.absorb(after);
        if let Some(error) = errors.report(UPDATE_VERTICES_OPERATION) {
            self.last_error = Some(error);
        }

        if after.is_clean() && vertices.len() > self.vertex_count {
            self.vertex_count = vertices.len();
        }
    }

    /// Updates index data in a dynamic mesh buffer.
    ///
    /// The element buffer is part of the VAO state, so the mesh VAO is bound
    /// for the update and the previous VAO is restored afterwards. Indices are
    /// validated against the vertex count; an empty slice clears the draw
    /// count. Does nothing for an inert mesh.
    pub fn update_indices(&mut self, indices: &[u32]) {
        self.update_indices_with(&RealGl, indices);
    }

    fn update_indices_with(&mut self, api: &impl MeshGl, indices: &[u32]) {
        if self.vao == 0 || self.ebo == 0 {
            return;
        }
        let indices = sanitized_indices(indices, self.vertex_count);
        if indices.is_empty() {
            // No GL call is needed: a zero draw count already disables drawing.
            self.index_count = 0;
            return;
        }
        let Some(bytes) = buffer_size(indices.len(), size_of::<u32>()) else {
            return;
        };

        let mut errors = drain_gl_errors(api);

        let previous_vao = api.get_integer(GL_VERTEX_ARRAY_BINDING) as u32;
        api.bind_vertex_array(self.vao);
        if indices.len() > self.index_count {
            api.buffer_data(
                gl::GL_ELEMENT_ARRAY_BUFFER,
                bytes,
                data_ptr(&indices[..]),
                self.usage(),
            );
        } else {
            api.buffer_sub_data(gl::GL_ELEMENT_ARRAY_BUFFER, 0, bytes, data_ptr(&indices[..]));
        }
        api.bind_vertex_array(previous_vao);

        let after = drain_gl_errors(api);
        errors.absorb(after);
        if let Some(error) = errors.report(UPDATE_INDICES_OPERATION) {
            self.last_error = Some(error);
        }

        if after.is_clean() {
            self.index_count = indices.len();
        }
    }

    /// Submits draw call to the GPU for this mesh.
    ///
    /// A no-op for an empty, inert, or oversized mesh; the previously bound
    /// vertex array is restored afterwards.
    pub fn draw(&self) {
        self.draw_with(&RealGl);
    }

    fn draw_with(&self, api: &impl MeshGl) {
        if self.index_count == 0 || self.vao == 0 {
            return;
        }
        let Some(count) = draw_count(self.index_count) else {
            return;
        };
        let previous_vao = api.get_integer(GL_VERTEX_ARRAY_BINDING) as u32;
        api.bind_vertex_array(self.vao);
        api.draw_elements(
            gl::GL_TRIANGLES,
            count,
            gl::GL_UNSIGNED_INT,
            std::ptr::null(),
        );
        api.bind_vertex_array(previous_vao);
    }

    fn usage(&self) -> u32 {
        usage_for(self.is_dynamic)
    }

    fn inert(dynamic: bool) -> Self {
        Self {
            vao: 0,
            vbo: 0,
            ebo: 0,
            index_count: 0,
            vertex_count: 0,
            is_dynamic: dynamic,
            last_error: None,
        }
    }

    /// Deletes every owned GL object exactly once.
    fn release(&mut self, api: &impl MeshGl) {
        if self.vbo != 0 {
            api.delete_buffer(self.vbo);
            self.vbo = 0;
        }
        if self.ebo != 0 {
            api.delete_buffer(self.ebo);
            self.ebo = 0;
        }
        if self.vao != 0 {
            api.delete_vertex_array(self.vao);
            self.vao = 0;
        }
        self.index_count = 0;
        self.vertex_count = 0;
    }
}

impl Drop for GpuMesh {
    fn drop(&mut self) {
        self.release(&RealGl);
    }
}

/// An owned, reusable submission batch for one dynamic mesh.
///
/// The caller owns the batch for as long as its pass lives and refills it
/// every frame. The first submission creates the GPU mesh with
/// [`ENGINE_VERTEX_ATTRIBUTES`]; every later one updates those same vertex and
/// element buffers in place, so the steady state creates no GL objects and
/// performs no heap allocation.
///
/// A batch whose first creation failed stays inert (its `draw` is a no-op)
/// rather than retrying every frame: the failure is reported once through
/// [`MeshBatch::is_ready`], so the caller can fall back to a legacy path.
#[derive(Debug, Default)]
pub struct MeshBatch {
    mesh: Option<GpuMesh>,
}

impl MeshBatch {
    /// Creates an empty batch; the GPU mesh appears on first submission.
    pub fn new() -> Self {
        Self::default()
    }

    /// Uploads `vertices`/`indices`, reusing the GPU buffers after the first
    /// successful upload. Returns whether the batch can draw afterwards.
    pub fn submit(&mut self, vertices: &[Vertex], indices: &[u32]) -> bool {
        self.submit_with(&RealGl, vertices, indices)
    }

    fn submit_with(&mut self, api: &impl MeshGl, vertices: &[Vertex], indices: &[u32]) -> bool {
        if let Some(mut mesh) = self.mesh.take() {
            // Same buffers: re-specify only when growing, otherwise overwrite
            // in place.
            mesh.update_vertices_with(api, vertices);
            mesh.update_indices_with(api, indices);
            self.mesh = Some(mesh);
        } else if !vertices.is_empty() || !indices.is_empty() {
            self.mesh = Some(GpuMesh::create_with_layout(
                api,
                vertices,
                indices,
                true,
                &ENGINE_VERTEX_ATTRIBUTES,
            ));
        }
        self.is_ready()
    }

    /// Whether the batch owns a GPU mesh with something to draw.
    pub fn is_ready(&self) -> bool {
        self.mesh
            .as_ref()
            .is_some_and(|mesh| mesh.vao != 0 && mesh.index_count > 0)
    }

    /// Draws the batch; a no-op before the first submission or after a
    /// failed one.
    pub fn draw(&self) {
        self.draw_with(&RealGl);
    }

    fn draw_with(&self, api: &impl MeshGl) {
        if let Some(mesh) = &self.mesh {
            mesh.draw_with(api);
        }
    }

    /// The GPU mesh, once created.
    pub fn mesh(&self) -> Option<&GpuMesh> {
        self.mesh.as_ref()
    }

    /// The most recent GL error observed by the batch's mesh, if any.
    ///
    /// See [`GpuMesh::last_error`] for the semantics.
    pub fn last_error(&self) -> Option<GlError> {
        self.mesh.as_ref().and_then(GpuMesh::last_error)
    }
}

fn usage_for(dynamic: bool) -> u32 {
    if dynamic {
        gl::GL_DYNAMIC_DRAW
    } else {
        gl::GL_STATIC_DRAW
    }
}

/// Byte size of `len` elements, or `None` when it does not fit in `isize`.
fn buffer_size(len: usize, element_size: usize) -> Option<isize> {
    len.checked_mul(element_size)
        .and_then(|bytes| isize::try_from(bytes).ok())
}

/// Draw count for an index list, or `None` when it does not fit in `i32`.
fn draw_count(index_count: usize) -> Option<i32> {
    i32::try_from(index_count).ok()
}

/// Upload source pointer: null for empty slices instead of a dangling pointer.
fn data_ptr<T>(data: &[T]) -> *const c_void {
    if data.is_empty() {
        std::ptr::null()
    } else {
        data.as_ptr().cast()
    }
}

fn sanitize_vec3(value: Vec3, fallback: Vec3) -> Vec3 {
    if value.x.is_finite() && value.y.is_finite() && value.z.is_finite() {
        value
    } else {
        fallback
    }
}

fn sanitize_vec2(value: Vec2, fallback: Vec2) -> Vec2 {
    if value.x.is_finite() && value.y.is_finite() {
        value
    } else {
        fallback
    }
}

fn sanitize_vec4(value: Vec4, fallback: Vec4) -> Vec4 {
    if value.x.is_finite() && value.y.is_finite() && value.z.is_finite() && value.w.is_finite()
    {
        value
    } else {
        fallback
    }
}

fn is_finite_vertex(vertex: &Vertex) -> bool {
    let finite3 = |v: Vec3| v.x.is_finite() && v.y.is_finite() && v.z.is_finite();
    let finite2 = |v: Vec2| v.x.is_finite() && v.y.is_finite();
    let finite4 = |v: Vec4| {
        v.x.is_finite() && v.y.is_finite() && v.z.is_finite() && v.w.is_finite()
    };
    finite3(vertex.position)
        && finite3(vertex.normal)
        && finite3(vertex.tangent)
        && finite3(vertex.bitangent)
        && finite4(vertex.color)
        && finite2(vertex.uv0)
        && finite2(vertex.uv1)
        && finite4(vertex.bone_weights)
}

fn sanitize_vertex(vertex: &Vertex) -> Vertex {
    Vertex {
        position: sanitize_vec3(vertex.position, Vec3::new(0.0, 0.0, 0.0)),
        normal: sanitize_vec3(vertex.normal, Vec3::UP),
        tangent: sanitize_vec3(vertex.tangent, Vec3::RIGHT),
        bitangent: sanitize_vec3(vertex.bitangent, Vec3::FORWARD),
        color: sanitize_vec4(vertex.color, Vec4::new(0.0, 0.0, 0.0, 1.0)),
        uv0: sanitize_vec2(vertex.uv0, Vec2::ZERO),
        uv1: sanitize_vec2(vertex.uv1, Vec2::ZERO),
        bone_weights: sanitize_vec4(
            vertex.bone_weights,
            Vec4::new(1.0, 0.0, 0.0, 0.0),
        ),
        bone_indices: vertex.bone_indices,
    }
}

/// Borrows the vertices when they are already finite, otherwise returns a
/// sanitised copy (no allocation on the common path).
fn sanitized_vertices(vertices: &[Vertex]) -> Cow<'_, [Vertex]> {
    if vertices.iter().all(is_finite_vertex) {
        Cow::Borrowed(vertices)
    } else {
        Cow::Owned(vertices.iter().map(sanitize_vertex).collect())
    }
}

/// Keeps only complete triangles whose three indices address a vertex.
fn sanitized_indices(indices: &[u32], vertex_count: usize) -> Cow<'_, [u32]> {
    let valid = |index: &u32| (*index as usize) < vertex_count;
    let complete = indices.len() - indices.len() % 3;
    let clean = complete == indices.len()
        && indices
            .as_chunks::<3>()
            .0
            .iter()
            .all(|triangle| triangle.iter().all(valid));
    if clean {
        Cow::Borrowed(indices)
    } else {
        Cow::Owned(
            indices[..complete]
                .as_chunks::<3>()
                .0
                .iter()
                .filter(|triangle| triangle.iter().all(valid))
                .flatten()
                .copied()
                .collect(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::cell::{Cell, RefCell};
    use std::collections::{HashMap, VecDeque};

    const GL_ELEMENT_ARRAY_BUFFER_BINDING: u32 = 0x8895;
    const GL_INVALID_ENUM: u32 = 0x0500;
    const GL_INVALID_VALUE: u32 = 0x0501;
    const GL_OUT_OF_MEMORY: u32 = 0x0505;

    #[derive(Debug, PartialEq, Clone)]
    enum Call {
        GenVertexArray,
        GenBuffer,
        BindVertexArray(u32),
        BindBuffer(u32, u32),
        BufferData {
            target: u32,
            size: isize,
            usage: u32,
            null: bool,
        },
        BufferSubData {
            target: u32,
            offset: isize,
            size: isize,
        },
        EnableAttrib(u32),
        AttribPointer {
            index: u32,
            size: i32,
            kind: u32,
            normalized: bool,
            stride: i32,
            offset: usize,
        },
        DrawElements {
            mode: u32,
            count: i32,
            kind: u32,
        },
        DeleteBuffer(u32),
        DeleteVertexArray(u32),
    }

    /// Records GL calls and tracks the binding state a real context keeps.
    #[derive(Default)]
    struct FakeGl {
        next_vao: Cell<u32>,
        next_buffer: Cell<u32>,
        vao_binding: Cell<u32>,
        array_binding: Cell<u32>,
        element_binding: RefCell<HashMap<u32, u32>>,
        calls: RefCell<Vec<Call>>,
        /// How many upcoming buffer uploads fail with `GL_OUT_OF_MEMORY`.
        fail_next_buffer_data: Cell<u32>,
        /// GL's error queue, oldest error first.
        pending_errors: RefCell<VecDeque<u32>>,
        uploaded_vertices: RefCell<Vec<Vertex>>,
        uploaded_indices: RefCell<Vec<u32>>,
    }

    impl FakeGl {
        fn new() -> Self {
            Self {
                next_vao: Cell::new(1),
                next_buffer: Cell::new(1),
                ..Self::default()
            }
        }

        fn record_upload(&self, target: u32, size: isize, data: *const c_void) {
            if data.is_null() || size <= 0 {
                return;
            }
            let bytes = size as usize;
            if target == gl::GL_ARRAY_BUFFER {
                let count = bytes / size_of::<Vertex>();
                let uploaded =
                    unsafe { std::slice::from_raw_parts(data.cast::<Vertex>(), count) };
                self.uploaded_vertices
                    .borrow_mut()
                    .extend_from_slice(uploaded);
            } else if target == gl::GL_ELEMENT_ARRAY_BUFFER {
                let count = bytes / size_of::<u32>();
                let uploaded = unsafe { std::slice::from_raw_parts(data.cast::<u32>(), count) };
                self.uploaded_indices
                    .borrow_mut()
                    .extend_from_slice(uploaded);
            }
        }

        fn inject_failure(&self) {
            self.fail_next_buffer_data
                .set(self.fail_next_buffer_data.get() + 1);
        }

        /// Queues a GL error as if an earlier GL call had failed.
        fn inject_error(&self, code: u32) {
            self.pending_errors.borrow_mut().push_back(code);
        }

        fn pending_error_count(&self) -> usize {
            self.pending_errors.borrow().len()
        }

        fn buffer_data_calls(&self) -> Vec<(u32, isize, u32, bool)> {
            self.calls
                .borrow()
                .iter()
                .filter_map(|call| match call {
                    Call::BufferData {
                        target,
                        size,
                        usage,
                        null,
                    } => Some((*target, *size, *usage, *null)),
                    _ => None,
                })
                .collect()
        }

        fn attribute_calls(&self) -> Vec<(u32, i32, i32, usize)> {
            self.calls
                .borrow()
                .iter()
                .filter_map(|call| match call {
                    Call::AttribPointer {
                        index,
                        size,
                        stride,
                        offset,
                        ..
                    } => Some((*index, *size, *stride, *offset)),
                    _ => None,
                })
                .collect()
        }

        fn deletes(&self) -> Vec<Call> {
            self.calls
                .borrow()
                .iter()
                .filter(|call| {
                    matches!(call, Call::DeleteBuffer(_) | Call::DeleteVertexArray(_))
                })
                .cloned()
                .collect()
        }
    }

    impl MeshGl for FakeGl {
        fn gen_vertex_array(&self) -> u32 {
            self.calls.borrow_mut().push(Call::GenVertexArray);
            let vao = self.next_vao.get();
            self.next_vao.set(vao + 1);
            vao
        }

        fn gen_buffer(&self) -> u32 {
            self.calls.borrow_mut().push(Call::GenBuffer);
            let buffer = self.next_buffer.get();
            self.next_buffer.set(buffer + 1);
            buffer
        }

        fn bind_vertex_array(&self, vao: u32) {
            self.calls.borrow_mut().push(Call::BindVertexArray(vao));
            self.vao_binding.set(vao);
        }

        fn bind_buffer(&self, target: u32, buffer: u32) {
            self.calls
                .borrow_mut()
                .push(Call::BindBuffer(target, buffer));
            if target == gl::GL_ARRAY_BUFFER {
                self.array_binding.set(buffer);
            } else if target == gl::GL_ELEMENT_ARRAY_BUFFER {
                self.element_binding
                    .borrow_mut()
                    .insert(self.vao_binding.get(), buffer);
            }
        }

        fn buffer_data(&self, target: u32, size: isize, data: *const c_void, usage: u32) {
            self.calls.borrow_mut().push(Call::BufferData {
                target,
                size,
                usage,
                null: data.is_null(),
            });
            self.record_upload(target, size, data);
            if self.fail_next_buffer_data.get() > 0 {
                self.fail_next_buffer_data
                    .set(self.fail_next_buffer_data.get() - 1);
                self.pending_errors
                    .borrow_mut()
                    .push_back(GL_OUT_OF_MEMORY);
            }
        }

        fn buffer_sub_data(&self, target: u32, offset: isize, size: isize, data: *const c_void) {
            self.calls.borrow_mut().push(Call::BufferSubData {
                target,
                offset,
                size,
            });
            self.record_upload(target, size, data);
            if self.fail_next_buffer_data.get() > 0 {
                self.fail_next_buffer_data
                    .set(self.fail_next_buffer_data.get() - 1);
                self.pending_errors
                    .borrow_mut()
                    .push_back(GL_OUT_OF_MEMORY);
            }
        }

        fn enable_vertex_attrib_array(&self, index: u32) {
            self.calls.borrow_mut().push(Call::EnableAttrib(index));
        }

        fn vertex_attrib_pointer(
            &self,
            index: u32,
            size: i32,
            kind: u32,
            normalized: bool,
            stride: i32,
            pointer: *const c_void,
        ) {
            self.calls.borrow_mut().push(Call::AttribPointer {
                index,
                size,
                kind,
                normalized,
                stride,
                offset: pointer as usize,
            });
        }

        fn draw_elements(&self, mode: u32, count: i32, kind: u32, _indices: *const c_void) {
            self.calls.borrow_mut().push(Call::DrawElements {
                mode,
                count,
                kind,
            });
        }

        fn delete_buffer(&self, buffer: u32) {
            self.calls.borrow_mut().push(Call::DeleteBuffer(buffer));
        }

        fn delete_vertex_array(&self, vao: u32) {
            self.calls
                .borrow_mut()
                .push(Call::DeleteVertexArray(vao));
        }

        fn get_error(&self) -> u32 {
            self.pending_errors
                .borrow_mut()
                .pop_front()
                .unwrap_or(GL_NO_ERROR)
        }

        fn get_integer(&self, pname: u32) -> i32 {
            match pname {
                GL_VERTEX_ARRAY_BINDING => self.vao_binding.get() as i32,
                GL_ARRAY_BUFFER_BINDING => self.array_binding.get() as i32,
                GL_ELEMENT_ARRAY_BUFFER_BINDING => self
                    .element_binding
                    .borrow()
                    .get(&self.vao_binding.get())
                    .copied()
                    .unwrap_or(0) as i32,
                _ => 0,
            }
        }
    }

    fn triangle_vertices() -> Vec<Vertex> {
        vec![
            Vertex::new(Vec3::new(0.0, 0.0, 0.0)),
            Vertex::new(Vec3::new(1.0, 0.0, 0.0)),
            Vertex::new(Vec3::new(0.0, 1.0, 0.0)),
        ]
    }

    #[test]
    fn create_uploads_layout_and_restores_previous_bindings() {
        let fake = FakeGl::new();
        fake.vao_binding.set(7);
        fake.array_binding.set(9);
        fake.element_binding.borrow_mut().insert(7, 11);

        let vertices = triangle_vertices();
        let indices = [0u32, 1, 2];
        let mut mesh = GpuMesh::create_with(&fake, &vertices, &indices, false);

        assert_ne!(mesh.vao, 0);
        assert_ne!(mesh.vbo, 0);
        assert_ne!(mesh.ebo, 0);
        assert_eq!(mesh.vertex_count, 3);
        assert_eq!(mesh.index_count, 3);
        assert!(!mesh.is_dynamic);

        assert_eq!(fake.vao_binding.get(), 7, "previous VAO must be restored");
        assert_eq!(
            fake.array_binding.get(),
            9,
            "previous array buffer must be restored"
        );
        assert_eq!(
            fake.element_binding.borrow().get(&7),
            Some(&11),
            "the previous VAO's element binding must be untouched"
        );
        assert_eq!(
            fake.element_binding.borrow().get(&mesh.vao),
            Some(&mesh.ebo),
            "the mesh's element buffer must belong to its VAO"
        );

        let vertex_bytes = (vertices.len() * size_of::<Vertex>()) as isize;
        assert_eq!(
            fake.buffer_data_calls(),
            vec![
                (gl::GL_ARRAY_BUFFER, vertex_bytes, gl::GL_STATIC_DRAW, false),
                (
                    gl::GL_ELEMENT_ARRAY_BUFFER,
                    (indices.len() * size_of::<u32>()) as isize,
                    gl::GL_STATIC_DRAW,
                    false
                ),
            ]
        );

        let stride = size_of::<Vertex>() as i32;
        assert_eq!(
            fake.attribute_calls(),
            vec![
                (0, 3, stride, offset_of!(Vertex, position)),
                (1, 3, stride, offset_of!(Vertex, normal)),
                (2, 3, stride, offset_of!(Vertex, tangent)),
                (3, 3, stride, offset_of!(Vertex, bitangent)),
                (4, 4, stride, offset_of!(Vertex, color)),
                (5, 2, stride, offset_of!(Vertex, uv0)),
                (6, 2, stride, offset_of!(Vertex, uv1)),
                (7, 4, stride, offset_of!(Vertex, bone_weights)),
                (8, 4, stride, offset_of!(Vertex, bone_indices)),
            ]
        );

        let (vao, vbo, ebo) = (mesh.vao, mesh.vbo, mesh.ebo);
        mesh.release(&fake);
        assert_eq!(
            fake.deletes(),
            vec![
                Call::DeleteBuffer(vbo),
                Call::DeleteBuffer(ebo),
                Call::DeleteVertexArray(vao),
            ]
        );

        // Releasing again must not record any further deletes.
        let before = fake.deletes().len();
        mesh.release(&fake);
        assert_eq!(fake.deletes().len(), before);
    }

    #[test]
    fn dynamic_mesh_uses_dynamic_draw_usage() {
        let fake = FakeGl::new();
        let mut mesh = GpuMesh::create_with(&fake, &triangle_vertices(), &[0, 1, 2], true);

        assert!(mesh.is_dynamic);
        assert!(fake
            .buffer_data_calls()
            .iter()
            .all(|(_, _, usage, _)| *usage == gl::GL_DYNAMIC_DRAW));

        mesh.release(&fake);
    }

    #[test]
    fn empty_mesh_allocates_usable_buffers_but_draws_nothing() {
        let fake = FakeGl::new();
        let mut mesh = GpuMesh::create_with(&fake, &[], &[], true);

        assert_ne!(mesh.vao, 0, "a dynamic mesh keeps buffers for later uploads");
        assert_eq!(mesh.vertex_count, 0);
        assert_eq!(mesh.index_count, 0);
        assert!(fake
            .buffer_data_calls()
            .iter()
            .all(|(_, size, _, null)| *size == 0 && *null));

        mesh.draw_with(&fake);
        assert!(!fake
            .calls
            .borrow()
            .iter()
            .any(|call| matches!(call, Call::DrawElements { .. })));

        mesh.release(&fake);
    }

    #[test]
    fn non_finite_vertex_components_are_sanitized_before_upload() {
        let mut vertex = Vertex::new(Vec3::new(f32::NAN, 1.0, f32::INFINITY));
        vertex.normal = Vec3::new(f32::NAN, 0.0, 0.0);
        vertex.color = Vec4::new(f32::NAN, 0.5, 0.5, f32::NAN);
        vertex.uv0 = Vec2::new(f32::NAN, 0.25);
        vertex.bone_weights = Vec4::new(f32::NAN, 0.0, 0.0, 0.0);

        let fake = FakeGl::new();
        let mut mesh = GpuMesh::create_with(&fake, &[vertex], &[], false);

        {
            let uploaded = fake.uploaded_vertices.borrow();
            assert_eq!(uploaded.len(), 1);
            let uploaded = uploaded[0];
            assert_eq!(uploaded.position, Vec3::new(0.0, 0.0, 0.0));
            assert_eq!(uploaded.normal, Vec3::UP);
            assert_eq!(uploaded.color, Vec4::new(0.0, 0.0, 0.0, 1.0));
            assert_eq!(uploaded.uv0, Vec2::new(0.0, 0.0));
            assert_eq!(uploaded.bone_weights, Vec4::new(1.0, 0.0, 0.0, 0.0));
        }

        // The common finite path must not copy.
        assert!(matches!(
            sanitized_vertices(&triangle_vertices()),
            Cow::Borrowed(_)
        ));

        mesh.release(&fake);
    }

    #[test]
    fn indices_outside_the_vertex_range_are_dropped_per_triangle() {
        let vertices = triangle_vertices();
        let indices = [0u32, 1, 2, 0, 1, 9, 2, 0];
        let fake = FakeGl::new();
        let mut mesh = GpuMesh::create_with(&fake, &vertices, &indices, false);

        assert_eq!(mesh.index_count, 3);
        assert_eq!(fake.uploaded_indices.borrow().as_slice(), &[0, 1, 2]);

        // A mesh without vertices cannot reference any index.
        assert!(sanitized_indices(&[0, 1, 2], 0).is_empty());
        // A clean list is borrowed without copying.
        assert!(matches!(sanitized_indices(&[0, 1, 2], 3), Cow::Borrowed(_)));

        mesh.release(&fake);
    }

    /// Adversarial synthetic index data (no asset files): a list where *every*
    /// index is out of range, `u32::MAX` indices against a huge vertex count,
    /// and a trailing incomplete triangle. The uploaded element buffer must
    /// contain only complete, addressable triangles.
    #[test]
    fn hostile_index_lists_upload_only_addressable_triangles() {
        let vertices = triangle_vertices();

        // (1) Every index out of range: nothing is uploaded and the draw count
        // collapses to zero, so `draw` becomes a no-op instead of asking GL to
        // fetch vertices that do not exist.
        let fake = FakeGl::new();
        let mut mesh = GpuMesh::create_with(&fake, &vertices, &[3, 4, 5, 9, 9, 9], false);
        assert_eq!(mesh.index_count, 0);
        assert!(fake.uploaded_indices.borrow().is_empty());
        mesh.draw_with(&fake);
        assert!(!fake
            .calls
            .borrow()
            .iter()
            .any(|call| matches!(call, Call::DrawElements { .. })));
        mesh.release(&fake);

        // (2) `u32::MAX` is out of range for any allocatable vertex buffer, so it
        // is dropped even though it is a perfectly valid `u32`.
        assert!(sanitized_indices(&[u32::MAX, 0, 1], vertices.len()).is_empty());
        assert!(sanitized_indices(&[0, u32::MAX, 1], vertices.len()).is_empty());
        assert!(sanitized_indices(&[0, 1, u32::MAX], vertices.len()).is_empty());
        // The count itself is out of range: the last legal index is
        // `vertex_count - 1`, so `vertex_count` must be dropped too.
        let count = vertices.len() as u32;
        assert!(sanitized_indices(&[0, 1, count], vertices.len()).is_empty());
        // ... while the last legal index keeps the triangle.
        assert!(!sanitized_indices(&[0, 1, count - 1], vertices.len()).is_empty());

        // (3) A trailing incomplete triangle is dropped whole; the complete
        // triangles before it survive in order.
        let fake = FakeGl::new();
        let mut mesh = GpuMesh::create_with(&fake, &vertices, &[0, 1, 2, 0, 1], false);
        assert_eq!(mesh.index_count, 3);
        assert_eq!(fake.uploaded_indices.borrow().as_slice(), &[0, 1, 2]);
        mesh.release(&fake);

        // (4) Duplicated/overlapping triangles are legitimate data: all of them
        // survive, because the guard drops invalid triangles rather than
        // de-duplicating.
        let fake = FakeGl::new();
        let mut mesh = GpuMesh::create_with(&fake, &vertices, &[0, 1, 2, 0, 1, 2, 2, 2, 2], false);
        assert_eq!(mesh.index_count, 9);
        assert_eq!(
            fake.uploaded_indices.borrow().as_slice(),
            &[0, 1, 2, 0, 1, 2, 2, 2, 2]
        );
        mesh.release(&fake);
    }

    #[test]
    fn oversized_index_count_is_not_submitted_to_gl() {        let fake = FakeGl::new();
        let mut mesh = GpuMesh::create_with(&fake, &triangle_vertices(), &[0, 1, 2], false);
        mesh.index_count = i32::MAX as usize + 1;

        mesh.draw_with(&fake);
        assert!(!fake
            .calls
            .borrow()
            .iter()
            .any(|call| matches!(call, Call::DrawElements { .. })));

        mesh.index_count = 0;
        mesh.release(&fake);
    }

    #[test]
    fn draw_restores_the_previous_vertex_array() {
        let fake = FakeGl::new();
        let mut mesh = GpuMesh::create_with(&fake, &triangle_vertices(), &[0, 1, 2], false);
        fake.calls.borrow_mut().clear();
        fake.vao_binding.set(5);

        mesh.draw_with(&fake);

        assert_eq!(fake.vao_binding.get(), 5);
        let calls = fake.calls.borrow();
        let draw = calls
            .iter()
            .position(|call| matches!(call, Call::DrawElements { count: 3, .. }))
            .expect("triangle must be drawn");
        assert!(matches!(&calls[0], Call::BindVertexArray(vao) if *vao == mesh.vao));
        assert!(matches!(&calls[draw + 1], Call::BindVertexArray(5)));
        drop(calls);

        mesh.release(&fake);
    }

    #[test]
    fn draw_is_a_noop_for_empty_or_inert_meshes() {
        let fake = FakeGl::new();
        let empty = GpuMesh::inert(false);
        empty.draw_with(&fake);
        assert!(fake.calls.borrow().is_empty());

        let mut released = GpuMesh::create_with(&fake, &triangle_vertices(), &[0, 1, 2], false);
        released.release(&fake);
        fake.calls.borrow_mut().clear();
        released.draw_with(&fake);
        assert!(fake.calls.borrow().is_empty());
    }

    #[test]
    fn failed_upload_releases_every_created_object() {
        let fake = FakeGl::new();
        fake.inject_failure();

        let mesh = GpuMesh::create_with(&fake, &triangle_vertices(), &[0, 1, 2], false);

        assert_eq!(mesh.vao, 0);
        assert_eq!(mesh.vbo, 0);
        assert_eq!(mesh.ebo, 0);
        assert_eq!(mesh.index_count, 0);
        assert_eq!(mesh.vertex_count, 0);
        assert_eq!(
            fake.deletes(),
            vec![
                Call::DeleteBuffer(1),
                Call::DeleteBuffer(2),
                Call::DeleteVertexArray(1),
            ]
        );

        // The failed mesh is inert: drawing after the failure does nothing.
        fake.calls.borrow_mut().clear();
        mesh.draw_with(&fake);
        assert!(fake.calls.borrow().is_empty());
    }

    #[test]
    fn clean_upload_reports_no_gl_error() {
        let fake = FakeGl::new();
        let mesh = GpuMesh::create_with(&fake, &triangle_vertices(), &[0, 1, 2], false);

        assert!(mesh.last_error().is_none());
        assert_eq!(fake.pending_error_count(), 0);
    }

    #[test]
    fn queued_gl_errors_are_reported_by_create_and_the_queue_is_emptied() {
        let fake = FakeGl::new();
        fake.inject_error(GL_INVALID_ENUM);
        fake.inject_error(GL_OUT_OF_MEMORY);

        let mesh = GpuMesh::create_with(&fake, &triangle_vertices(), &[0, 1, 2], false);

        // The upload itself succeeded ...
        assert_ne!(mesh.vao, 0);
        // ... but the errors queued before it are surfaced, not discarded.
        let error = mesh.last_error().expect("queued GL errors must be reported");
        assert_eq!(error.operation, "GpuMesh::create");
        assert_eq!(error.code, GL_INVALID_ENUM);
        assert_eq!(error.additional, 1);
        assert!(!error.truncated);
        assert_eq!(fake.pending_error_count(), 0, "the queue is clean afterwards");
    }

    #[test]
    fn create_failure_reports_the_gl_error_with_the_operation_name() {
        let fake = FakeGl::new();
        fake.inject_failure();

        let mesh = GpuMesh::create_with(&fake, &triangle_vertices(), &[0, 1, 2], false);

        assert_eq!(mesh.vao, 0);
        let error = mesh.last_error().expect("a failed upload must not be silent");
        assert_eq!(error.operation, "GpuMesh::create");
        assert_eq!(error.code, GL_OUT_OF_MEMORY);
        assert_eq!(fake.pending_error_count(), 0);
    }

    #[test]
    fn multiple_upload_errors_are_all_drained_and_only_the_first_is_kept() {
        let fake = FakeGl::new();
        fake.inject_failure();
        fake.inject_failure();

        let mesh = GpuMesh::create_with(&fake, &triangle_vertices(), &[0, 1, 2], false);

        assert_eq!(mesh.vao, 0);
        let error = mesh.last_error().expect("upload errors must be reported");
        assert_eq!(error.code, GL_OUT_OF_MEMORY);
        assert_eq!(error.additional, 1, "both failures were drained");
        assert_eq!(fake.pending_error_count(), 0, "no residue for the next caller");
    }

    #[test]
    fn update_vertices_reports_queued_errors_with_the_operation_name() {
        let fake = FakeGl::new();
        let mut mesh = GpuMesh::create_with(&fake, &triangle_vertices(), &[0, 1, 2], true);
        fake.inject_error(GL_INVALID_VALUE);

        let larger = vec![Vertex::new(Vec3::new(2.0, 0.0, 0.0)); 5];
        mesh.update_vertices_with(&fake, &larger);

        let error = mesh.last_error().expect("queued error must be reported");
        assert_eq!(error.operation, "GpuMesh::update_vertices");
        assert_eq!(error.code, GL_INVALID_VALUE);
        assert_eq!(fake.pending_error_count(), 0);

        mesh.release(&fake);
    }

    #[test]
    fn update_indices_reports_queued_errors_with_the_operation_name() {
        let fake = FakeGl::new();
        let mut mesh = GpuMesh::create_with(&fake, &triangle_vertices(), &[0, 1, 2], true);
        fake.inject_error(GL_INVALID_ENUM);

        mesh.update_indices_with(&fake, &[0, 1, 2, 2, 1, 0]);

        let error = mesh.last_error().expect("queued error must be reported");
        assert_eq!(error.operation, "GpuMesh::update_indices");
        assert_eq!(error.code, GL_INVALID_ENUM);
        assert_eq!(fake.pending_error_count(), 0);

        mesh.release(&fake);
    }

    #[test]
    fn update_failure_is_reported_and_does_not_grow_the_counts() {
        let fake = FakeGl::new();
        let mut mesh = GpuMesh::create_with(&fake, &triangle_vertices(), &[0, 1, 2], true);
        fake.inject_failure();

        let larger = vec![Vertex::new(Vec3::new(1.0, 0.0, 0.0)); 5];
        mesh.update_vertices_with(&fake, &larger);

        assert_eq!(mesh.vertex_count, 3, "a failed reallocation keeps the old count");
        let error = mesh.last_error().expect("the update failure must be reported");
        assert_eq!(error.operation, "GpuMesh::update_vertices");
        assert_eq!(error.code, GL_OUT_OF_MEMORY);
        assert_eq!(fake.pending_error_count(), 0);

        mesh.release(&fake);
    }

    #[test]
    fn error_drain_is_bounded_so_a_stuck_driver_cannot_loop_forever() {
        let fake = FakeGl::new();
        for _ in 0..(MAX_GL_ERRORS_PER_DRAIN + 5) {
            fake.inject_error(GL_OUT_OF_MEMORY);
        }

        let drain = drain_gl_errors(&fake);

        assert_eq!(drain.first, GL_OUT_OF_MEMORY);
        assert_eq!(drain.additional, MAX_GL_ERRORS_PER_DRAIN - 1);
        assert!(drain.truncated, "the cap must be reported");
        assert_eq!(
            fake.pending_error_count(),
            5,
            "one drain reads at most the cap"
        );

        // A second check finishes the queue once the driver behaves again.
        let drain = drain_gl_errors(&fake);
        assert!(!drain.truncated);
        assert_eq!(fake.pending_error_count(), 0);
    }

    #[test]
    fn mesh_batch_exposes_the_gl_error_of_a_failed_update() {
        let fake = FakeGl::new();
        let mut batch = MeshBatch::new();
        assert!(batch.submit_with(&fake, &triangle_vertices(), &[0, 1, 2]));
        assert!(batch.last_error().is_none());

        fake.inject_failure();
        let larger = vec![Vertex::new(Vec3::new(1.0, 0.0, 0.0)); 5];
        batch.submit_with(&fake, &larger, &[0, 1, 2]);

        // The index update that follows is clean, but it must not hide the
        // vertex-buffer failure.
        let error = batch.last_error().expect("the batch keeps the mesh error");
        assert_eq!(error.operation, "GpuMesh::update_vertices");
        assert_eq!(error.code, GL_OUT_OF_MEMORY);
        assert_eq!(fake.pending_error_count(), 0);
    }

    #[test]
    fn update_vertices_reallocates_when_growing_and_reuses_storage_when_shrinking() {
        let fake = FakeGl::new();
        let mut mesh = GpuMesh::create_with(&fake, &triangle_vertices(), &[0, 1, 2], true);
        fake.calls.borrow_mut().clear();
        fake.array_binding.set(9);

        let larger = vec![Vertex::new(Vec3::new(2.0, 0.0, 0.0)); 5];
        mesh.update_vertices_with(&fake, &larger);
        assert_eq!(mesh.vertex_count, 5);
        assert_eq!(fake.array_binding.get(), 9);
        assert!(fake.buffer_data_calls().iter().any(|(target, size, usage, _)| {
            *target == gl::GL_ARRAY_BUFFER
                && *size == (larger.len() * size_of::<Vertex>()) as isize
                && *usage == gl::GL_DYNAMIC_DRAW
        }));

        fake.calls.borrow_mut().clear();
        mesh.update_vertices_with(&fake, &larger[..2]);
        assert_eq!(
            mesh.vertex_count, 5,
            "shrinking keeps the allocated capacity"
        );
        assert!(fake.calls.borrow().iter().any(|call| matches!(
            call,
            Call::BufferSubData { target: gl::GL_ARRAY_BUFFER, offset: 0, size }
                if *size == (2 * size_of::<Vertex>()) as isize
        )));
        assert!(fake.buffer_data_calls().is_empty());

        mesh.release(&fake);
    }

    #[test]
    fn update_vertices_of_a_static_mesh_keeps_static_usage() {
        let fake = FakeGl::new();
        let mut mesh = GpuMesh::create_with(&fake, &triangle_vertices(), &[0, 1, 2], false);
        fake.calls.borrow_mut().clear();

        let larger = vec![Vertex::new(Vec3::new(1.0, 0.0, 0.0)); 4];
        mesh.update_vertices_with(&fake, &larger);

        assert!(fake.buffer_data_calls().iter().all(|(_, _, usage, _)| {
            *usage == gl::GL_STATIC_DRAW
        }));
        mesh.release(&fake);
    }

    #[test]
    fn update_indices_binds_the_mesh_vao_and_restores_it() {
        let fake = FakeGl::new();
        let mut mesh = GpuMesh::create_with(&fake, &triangle_vertices(), &[0, 1, 2], true);
        fake.vao_binding.set(5);
        fake.element_binding.borrow_mut().insert(5, 9);
        fake.calls.borrow_mut().clear();

        mesh.update_indices_with(&fake, &[0, 1, 2, 2, 1, 0]);

        assert_eq!(mesh.index_count, 6);
        assert_eq!(fake.vao_binding.get(), 5, "previous VAO restored");
        assert_eq!(
            fake.element_binding.borrow().get(&5),
            Some(&9),
            "the previous VAO's element binding is untouched"
        );
        assert_eq!(
            fake.element_binding.borrow().get(&mesh.vao),
            Some(&mesh.ebo),
            "the mesh VAO keeps owning its element buffer"
        );

        let calls = fake.calls.borrow();
        let bind_mesh = calls
            .iter()
            .position(|call| matches!(call, Call::BindVertexArray(vao) if *vao == mesh.vao))
            .expect("mesh VAO bound for the update");
        let upload = calls
            .iter()
            .position(|call| matches!(call, Call::BufferData { target: gl::GL_ELEMENT_ARRAY_BUFFER, .. }))
            .expect("element buffer re-specified");
        let restore = calls
            .iter()
            .position(|call| matches!(call, Call::BindVertexArray(5)))
            .expect("previous VAO restored");
        assert!(bind_mesh < upload && upload < restore);
        drop(calls);

        mesh.release(&fake);
    }

    #[test]
    fn empty_index_update_clears_the_draw_count() {
        let fake = FakeGl::new();
        let mut mesh = GpuMesh::create_with(&fake, &triangle_vertices(), &[0, 1, 2], true);

        mesh.update_indices_with(&fake, &[]);
        assert_eq!(mesh.index_count, 0);

        fake.calls.borrow_mut().clear();
        mesh.draw_with(&fake);
        assert!(!fake
            .calls
            .borrow()
            .iter()
            .any(|call| matches!(call, Call::DrawElements { .. })));

        mesh.release(&fake);
    }

    #[test]
    fn updates_on_an_inert_mesh_are_noops() {
        let fake = FakeGl::new();
        let mut mesh = GpuMesh::inert(true);

        mesh.update_vertices_with(&fake, &triangle_vertices());
        mesh.update_indices_with(&fake, &[0, 1, 2]);
        mesh.draw_with(&fake);

        assert!(fake.calls.borrow().is_empty());
        assert_eq!(mesh.vertex_count, 0);
        assert_eq!(mesh.index_count, 0);
    }

    #[test]
    fn buffer_size_and_draw_count_reject_overflow() {
        assert_eq!(buffer_size(0, size_of::<Vertex>()), Some(0));
        assert_eq!(buffer_size(3, 4), Some(12));
        assert_eq!(buffer_size(usize::MAX, 2), None);
        assert_eq!(draw_count(0), Some(0));
        assert_eq!(draw_count(i32::MAX as usize), Some(i32::MAX));
        assert_eq!(draw_count(i32::MAX as usize + 1), None);
    }

    #[test]
    fn mesh_batch_reuses_the_same_gpu_buffers_across_frames() {
        let fake = FakeGl::new();
        let vertices = triangle_vertices();
        let indices = [0u32, 1, 2];
        let mut batch = MeshBatch::new();

        // Before any data there is nothing to draw and no GL object exists.
        assert!(!batch.is_ready());
        batch.draw_with(&fake);
        assert!(fake.calls.borrow().is_empty(), "an empty batch must not touch GL");

        assert!(batch.submit_with(&fake, &vertices, &indices));
        let ids = {
            let mesh = batch.mesh().expect("first submission creates the mesh");
            (mesh.vao, mesh.vbo, mesh.ebo)
        };
        assert_eq!(
            fake.buffer_data_calls().len(),
            2,
            "the first frame creates both buffers"
        );

        // The engine's shader layout reaches the VAO, not `GpuMesh`'s
        // field-order one.
        assert_eq!(
            fake.attribute_calls(),
            ENGINE_VERTEX_ATTRIBUTES
                .iter()
                .map(|&(index, size, offset)| (index, size, size_of::<Vertex>() as i32, offset))
                .collect::<Vec<_>>()
        );

        fake.calls.borrow_mut().clear();
        for _ in 0..64 {
            assert!(batch.submit_with(&fake, &vertices, &indices));
        }

        // Steady state: no new GL objects, only in-place buffer updates.
        assert!(!fake
            .calls
            .borrow()
            .iter()
            .any(|call| matches!(call, Call::GenVertexArray | Call::GenBuffer)));
        assert!(fake.buffer_data_calls().is_empty());
        let updates = fake
            .calls
            .borrow()
            .iter()
            .filter(|call| matches!(call, Call::BufferSubData { .. }))
            .count();
        assert_eq!(updates, 64 * 2, "one vertex and one index update per frame");

        let mesh = batch.mesh().unwrap();
        assert_eq!(
            (mesh.vao, mesh.vbo, mesh.ebo),
            ids,
            "the GL object ids are stable"
        );
        assert_eq!(mesh.vertex_count, vertices.len());
        assert_eq!(mesh.index_count, indices.len());

        batch.draw_with(&fake);
        assert!(fake.calls.borrow().iter().any(|call| matches!(
            call,
            Call::DrawElements { count: 3, .. }
        )));
    }

    #[test]
    fn mesh_batch_stays_inert_when_the_first_creation_fails() {
        let fake = FakeGl::new();
        fake.inject_failure();
        let mut batch = MeshBatch::new();

        assert!(!batch.submit_with(&fake, &triangle_vertices(), &[0, 1, 2]));
        assert!(!batch.is_ready());
        // The failed creation released everything it made ...
        assert_eq!(fake.deletes().len(), 3);

        // ... and the batch does not retry, so a broken context cannot make
        // it generate and release objects on every frame.
        fake.calls.borrow_mut().clear();
        assert!(!batch.submit_with(&fake, &triangle_vertices(), &[0, 1, 2]));
        assert!(fake.calls.borrow().is_empty());
        batch.draw_with(&fake);
        assert!(fake.calls.borrow().is_empty());
    }

    #[test]
    fn mesh_batch_with_empty_data_generates_nothing() {
        let fake = FakeGl::new();
        let mut batch = MeshBatch::new();
        assert!(!batch.submit_with(&fake, &[], &[]));
        assert!(fake.calls.borrow().is_empty());
        assert!(batch.mesh().is_none());
    }
}
