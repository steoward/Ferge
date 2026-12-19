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
//!
//! # Vertex layout
//!
//! The default layout is [`ENGINE_VERTEX_ATTRIBUTES`], the attributes the
//! engine shaders bind (position, normal, colour, uv0, tangent, bitangent at
//! locations 0..=5). [`VERTEX_FIELD_ATTRIBUTES`] is the complete
//! `Vertex`-field-order alternative, kept for tooling that consumes the raw
//! struct; it is not what engine draws use.

use std::borrow::Cow;
use std::cell::Cell;
use std::ffi::c_void;
use std::mem::{offset_of, size_of};
use std::sync::OnceLock;

use ow_math::{Mat4, Vec2, Vec3, Vec4};
use ow_platform::gl;

use crate::mesh::Vertex;

/// Currently bound array buffer (`GL_ARRAY_BUFFER_BINDING`).
const GL_ARRAY_BUFFER_BINDING: u32 = 0x8894;
/// Currently bound vertex array (`GL_VERTEX_ARRAY_BINDING`).
const GL_VERTEX_ARRAY_BINDING: u32 = 0x85B5;
/// `GL_NO_ERROR`.
const GL_NO_ERROR: u32 = 0;

/// Upper bound on the GL errors one drain reports.
///
/// A conforming driver queues at most one error per failed command and clears
/// it when read, so real workloads stop far below this; the cap only keeps a
/// broken driver that reports errors forever from spinning the thread. When
/// the cap is reached the drain reads one more error to tell a queue of
/// exactly the cap from a longer one, and counts it too, so it reads at most
/// `MAX_GL_ERRORS_PER_DRAIN + 1` errors.
const MAX_GL_ERRORS_PER_DRAIN: usize = 32;

/// Operation names reported in [`GlError::operation`].
const CREATE_OPERATION: &str = "GpuMesh::create";
const UPDATE_VERTICES_OPERATION: &str = "GpuMesh::update_vertices";
const UPDATE_INDICES_OPERATION: &str = "GpuMesh::update_indices";
const CONFIGURE_INSTANCES_OPERATION: &str = "InstancedMeshBatch::configure_instances";
const UPLOAD_INSTANCES_OPERATION: &str = "InstancedMeshBatch::upload_instances";
const UPLOAD_PREVIOUS_INSTANCES_OPERATION: &str = "InstancedMeshBatch::upload_previous_instances";

/// Complete `Vertex`-field-order attribute layout: every field at its struct
/// offset, in declaration order.
///
/// `(location, components, byte offset)`. Offsets are derived from the
/// `Vertex` struct itself so the layout cannot drift from the CPU
/// representation.
///
/// This is **not** the layout engine shaders bind - [`ENGINE_VERTEX_ATTRIBUTES`]
/// is the default for that reason. It exists for tooling that consumes the raw
/// [`Vertex`] struct (a debug/editor viewer, a generic vertex-inspection pass)
/// with a shader that declares exactly these attributes in this order. Note
/// that [`GpuMesh`] binds every attribute as `GL_FLOAT`, so the `[u32; 4]`
/// `bone_indices` field is only meaningful to a shader that reinterprets it;
/// skinned engine draws go through the deferred path's integer binding.
pub const VERTEX_FIELD_ATTRIBUTES: [(u32, i32, usize); 9] = [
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

/// Attribute layout the engine's shaders bind, and the default of
/// [`GpuMesh::new_static`], [`GpuMesh::new_dynamic`], [`MeshBatch`] and
/// [`InstancedMeshBatch`]: position, normal, colour, uv0, tangent, bitangent
/// at locations 0..=5.
///
/// This is the float-typed prefix of the layout the deferred G-buffer binds in
/// `gpu_deferred::bind_vertex_layout` (which additionally binds bone weights
/// at 7 and bone indices at 8 as an integer attribute) and matches the
/// Prologue's forward PBR program. `uv1` at location 6 is bound by neither.
pub const ENGINE_VERTEX_ATTRIBUTES: [(u32, i32, usize); 6] = [
    (0, 3, offset_of!(Vertex, position)),
    (1, 3, offset_of!(Vertex, normal)),
    (2, 4, offset_of!(Vertex, color)),
    (3, 2, offset_of!(Vertex, uv0)),
    (4, 3, offset_of!(Vertex, tangent)),
    (5, 3, offset_of!(Vertex, bitangent)),
];

/// First attribute location of the per-instance matrix columns.
///
/// [`VERTEX_FIELD_ATTRIBUTES`] ends at location 8 and
/// [`ENGINE_VERTEX_ATTRIBUTES`] at 5, so 9..=12 never collide with the
/// per-vertex layout. Each instance matrix is uploaded as four `vec4` columns
/// with a divisor of one, so a shader consuming them declares four
/// `mat4`-style attribute columns at these locations.
pub const INSTANCE_ATTRIBUTE_BASE: u32 = 9;

/// Attribute locations of the previous-instance matrix columns.
///
/// The current-instance columns occupy
/// [`INSTANCE_ATTRIBUTE_BASE`]..`+3` (9..=12); this layout takes the slots left
/// inside the 16 attributes OpenGL 3.0 guarantees: 6 (unbound by the deferred
/// per-vertex layout, which uses 0-5, 7 and 8) and 13..=15. Columns are listed
/// in attribute order, so column 0 sits at 6 and the rest follow at 13, 14, 15.
/// [`InstancedMeshBatch`] binds them on its VAO once, with divisor one, so a
/// history draw only has to overwrite the buffer contents.
pub const PREVIOUS_INSTANCE_ATTRIBUTE_COLUMNS: [(u32, i32, usize); 4] = [
    (6, 4, 0),
    (13, 4, 16),
    (14, 4, 32),
    (15, 4, 48),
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
    /// Uploads per-instance data to the currently bound array buffer.
    ///
    /// Separate from [`MeshGl::buffer_data`] only so the recording fake can
    /// tell instance bytes from vertex bytes; the real implementation is the
    /// same `glBufferData(GL_ARRAY_BUFFER, ..)`.
    fn buffer_data_instances(&self, size: isize, data: *const c_void, usage: u32);
    /// Updates per-instance data in the currently bound array buffer.
    fn buffer_sub_data_instances(&self, offset: isize, size: isize, data: *const c_void);
    /// Uploads per-instance previous-frame data to the currently bound array
    /// buffer.
    ///
    /// Separate from [`MeshGl::buffer_data_instances`] only so the recording
    /// fake can tell the two instance streams apart; the real implementation
    /// is the same `glBufferData(GL_ARRAY_BUFFER, ..)`.
    fn buffer_data_previous_instances(&self, size: isize, data: *const c_void, usage: u32);
    /// Updates per-instance previous-frame data in the currently bound array
    /// buffer.
    fn buffer_sub_data_previous_instances(&self, offset: isize, size: isize, data: *const c_void);
    /// Sets how many instances advance an attribute (`glVertexAttribDivisor`).
    fn vertex_attrib_divisor(&self, index: u32, divisor: u32);
    /// Draws `instance_count` copies of an indexed draw
    /// (`glDrawElementsInstanced`).
    fn draw_elements_instanced(
        &self,
        mode: u32,
        count: i32,
        ty: u32,
        indices: *const c_void,
        instance_count: u32,
    );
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

    fn buffer_data_instances(&self, size: isize, data: *const c_void, usage: u32) {
        unsafe { gl::glBufferData(gl::GL_ARRAY_BUFFER, size, data, usage) };
    }

    fn buffer_sub_data_instances(&self, offset: isize, size: isize, data: *const c_void) {
        unsafe { gl::glBufferSubData(gl::GL_ARRAY_BUFFER, offset, size, data) };
    }

    fn buffer_data_previous_instances(&self, size: isize, data: *const c_void, usage: u32) {
        unsafe { gl::glBufferData(gl::GL_ARRAY_BUFFER, size, data, usage) };
    }

    fn buffer_sub_data_previous_instances(&self, offset: isize, size: isize, data: *const c_void) {
        unsafe { gl::glBufferSubData(gl::GL_ARRAY_BUFFER, offset, size, data) };
    }

    fn vertex_attrib_divisor(&self, index: u32, divisor: u32) {
        if let Some(divisor_fn) = vertex_attrib_divisor_fn() {
            unsafe { divisor_fn(index, divisor) };
        }
    }

    fn draw_elements_instanced(
        &self,
        mode: u32,
        count: i32,
        ty: u32,
        indices: *const c_void,
        instance_count: u32,
    ) {
        if let Some(draw_fn) = draw_elements_instanced_fn() {
            unsafe { draw_fn(mode, count, ty, indices, instance_count) };
        }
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

/// `glDrawElementsInstanced` entry point.
type DrawElementsInstancedFn =
    unsafe extern "system" fn(mode: u32, count: i32, ty: u32, indices: *const c_void, instance_count: u32);

/// `glVertexAttribDivisor` entry point.
type VertexAttribDivisorFn = unsafe extern "system" fn(index: u32, divisor: u32);

/// Loads a GL entry point by name, caching the result for the process.
///
/// The platform bindings do not export the instancing entry points, so they
/// are resolved through the same `get_proc_address` the rest of the GL loader
/// uses. A missing entry point yields `None` and every instanced operation
/// degrades to a no-op instead of a crash: the mesh still uploads, it just
/// cannot draw instanced.
fn draw_elements_instanced_fn() -> Option<DrawElementsInstancedFn> {
    static FUNCTION: OnceLock<Option<DrawElementsInstancedFn>> = OnceLock::new();
    *FUNCTION.get_or_init(|| {
        let address = gl::get_proc_address("glDrawElementsInstanced");
        if address.is_null() {
            None
        } else {
            // SAFETY: a non-null address returned by the GL loader is the
            // driver's entry point for the queried name; the signature is the
            // one the OpenGL specification defines for it.
            Some(unsafe {
                std::mem::transmute::<*const c_void, DrawElementsInstancedFn>(address)
            })
        }
    })
}

fn vertex_attrib_divisor_fn() -> Option<VertexAttribDivisorFn> {
    static FUNCTION: OnceLock<Option<VertexAttribDivisorFn>> = OnceLock::new();
    *FUNCTION.get_or_init(|| {
        let address = gl::get_proc_address("glVertexAttribDivisor");
        if address.is_null() {
            None
        } else {
            // SAFETY: as for `draw_elements_instanced_fn`.
            Some(unsafe {
                std::mem::transmute::<*const c_void, VertexAttribDivisorFn>(address)
            })
        }
    })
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
    /// Whether the drain hit its cap and found another error past it: more
    /// errors may still be queued for the next check.
    pub truncated: bool,
}

/// Errors read from the GL queue by one bounded drain.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
struct GlErrorDrain {
    /// First error code read, or `GL_NO_ERROR` when the queue was clean.
    first: u32,
    /// Further errors read after the first.
    additional: usize,
    /// Whether the cap was exceeded; the queue may still hold errors.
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
    // The cap was reached. Read one more error to tell a queue that held
    // exactly the cap (now empty) from a longer one; it is counted too, so
    // the probe is reported rather than discarded.
    let probe = api.get_error();
    if probe != GL_NO_ERROR {
        drain.additional += 1;
        drain.truncated = true;
    }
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
    ///
    /// A `Cell` keeps the error readable through a shared reference: the
    /// previous-instance upload borrows the batch immutably but must still
    /// report what GL told it.
    last_error: Cell<Option<GlError>>,
}

impl GpuMesh {
    /// Creates a static GPU mesh loaded directly into dedicated VRAM (`GL_STATIC_DRAW`).
    ///
    /// Attributes are bound with the engine layout
    /// ([`ENGINE_VERTEX_ATTRIBUTES`]), the one the engine shaders consume.
    /// Non-finite vertex components are sanitised and indices that do not form a
    /// complete triangle inside the vertex range are dropped before upload.
    pub fn new_static(vertices: &[Vertex], indices: &[u32]) -> Self {
        Self::create(vertices, indices, false)
    }

    /// Creates a dynamic GPU mesh that can be updated per-frame (`GL_DYNAMIC_DRAW`).
    ///
    /// Attributes are bound with the engine layout
    /// ([`ENGINE_VERTEX_ATTRIBUTES`]), the one the engine shaders consume.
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
        self.last_error.get()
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
        Self::create_with_layout(api, vertices, indices, dynamic, &ENGINE_VERTEX_ATTRIBUTES)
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
            let mesh = Self::inert(dynamic);
            mesh.last_error.set(errors.report(CREATE_OPERATION));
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
            last_error: Cell::new(errors.report(CREATE_OPERATION)),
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
            self.last_error.set(Some(error));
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
            self.last_error.set(Some(error));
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
            last_error: Cell::new(None),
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

/// An owned, reusable instanced submission batch for one mesh.
///
/// One draw call renders every instance: the base mesh is uploaded like
/// [`MeshBatch`] (same VAO/VBO/EBO and [`ENGINE_VERTEX_ATTRIBUTES`]), and a
/// second buffer holds one [`Mat4`] per instance at attribute locations
/// [`INSTANCE_ATTRIBUTE_BASE`]..`+3` (one `vec4` column each, divisor one).
/// A third buffer holds each instance's previous-frame transform at
/// [`PREVIOUS_INSTANCE_ATTRIBUTE_COLUMNS`] (also divisor one), so a motion
/// history draw only overwrites its contents
/// ([`InstancedMeshBatch::upload_previous_instances`]) and never touches the
/// VAO around the draw.
/// The caller owns the batch and refills it every frame; after the first
/// full-size submission the steady state creates no GL objects and performs
/// no heap allocation.
///
/// Hostile input follows one policy:
///
/// - non-finite instance matrices are dropped before upload, keeping the
///   order of the rest (a transform with a NaN could never be drawn);
/// - an empty instance list clears the draw count and touches no GL: the
///   batch draws nothing until a non-empty submission;
/// - duplicate matrices are distinct instances, not deduplicated;
/// - a count that does not fit the GL `u32` instance count or an `isize` byte
///   size is rejected (nothing is uploaded, the previous state is kept).
///
/// Like [`MeshBatch`], a batch whose first creation failed stays inert and is
/// never retried; [`InstancedMeshBatch::is_ready`] reports it.
#[derive(Debug, Default)]
pub struct InstancedMeshBatch {
    mesh: Option<GpuMesh>,
    instance_buffer: u32,
    instance_capacity: usize,
    instance_count: u32,
    /// CPU copy of the instance buffer's contents, exactly the
    /// `instance_count` matrices the next draw fetches. Kept in sync with the
    /// last successful submission so a previous-frame slice can be compared
    /// against what is actually drawn
    /// ([`InstancedMeshBatch::instance_transforms`]).
    instances: Vec<Mat4>,
    /// Previous-frame transforms, one per instance, bound at
    /// [`PREVIOUS_INSTANCE_ATTRIBUTE_COLUMNS`]. Sized with the instance buffer
    /// so an enabled column can never be fetched out of bounds.
    previous_buffer: u32,
    failed: bool,
}

impl InstancedMeshBatch {
    /// Creates an empty batch; the GPU objects appear on first submission.
    pub fn new() -> Self {
        Self::default()
    }

    /// Uploads `vertices`/`indices` and `instances`, reusing the GPU buffers
    /// after the first successful upload. Returns whether the batch can draw
    /// afterwards.
    pub fn submit(&mut self, vertices: &[Vertex], indices: &[u32], instances: &[Mat4]) -> bool {
        self.submit_with(&RealGl, vertices, indices, instances)
    }

    fn submit_with(
        &mut self,
        api: &impl MeshGl,
        vertices: &[Vertex],
        indices: &[u32],
        instances: &[Mat4],
    ) -> bool {
        if self.failed {
            return false;
        }
        let instances = sanitized_instances(instances);
        if instances.is_empty() {
            self.instance_count = 0;
            self.instances.clear();
            return false;
        }
        let Some(instance_count) = instance_draw_count(instances.len()) else {
            return false;
        };
        let Some(instance_bytes) = instance_byte_size(instances.len()) else {
            return false;
        };

        if self.mesh.is_none() {
            let mesh = GpuMesh::create_with_layout(
                api,
                vertices,
                indices,
                true,
                &ENGINE_VERTEX_ATTRIBUTES,
            );
            if mesh.vao == 0 {
                // Keep the inert mesh (and its error): a broken context must
                // not be retried every frame.
                self.mesh = Some(mesh);
                self.failed = true;
                return false;
            }
            self.mesh = Some(mesh);
            self.instance_buffer = api.gen_buffer();
            self.previous_buffer = api.gen_buffer();
            if self.instance_buffer == 0 || self.previous_buffer == 0 {
                self.release_with(api);
                self.failed = true;
                return false;
            }
            if !self.configure_instances(api, instance_bytes, &instances) {
                // Same contract as a failed mesh creation: release the
                // objects, keep the inert mesh (and its error), never retry.
                self.release_with(api);
                self.failed = true;
                return false;
            }
            self.instance_capacity = instances.len();
            self.instance_count = instance_count;
            self.instances.clear();
            self.instances.extend_from_slice(&instances);
        } else {
            if let Some(mut mesh) = self.mesh.take() {
                mesh.update_vertices_with(api, vertices);
                mesh.update_indices_with(api, indices);
                self.mesh = Some(mesh);
            }
            // Only adopt the new count when the upload's error check was
            // clean: a failed upload keeps the previous, still-backed state.
            if self.upload_instances(api, &instances, instance_bytes) {
                self.instance_count = instance_count;
                self.instances.clear();
                self.instances.extend_from_slice(&instances);
            }
        }
        self.is_ready()
    }

    /// Records both instance streams' layouts in the mesh VAO.
    ///
    /// Runs once, when the batch's GPU objects are created: the
    /// current-instance columns at [`INSTANCE_ATTRIBUTE_BASE`]..`+3` and the
    /// previous-instance columns at [`PREVIOUS_INSTANCE_ATTRIBUTE_COLUMNS`],
    /// each `vec4` column with divisor one. Every later frame only overwrites
    /// buffer contents, so the VAO is never mutated around a draw.
    ///
    /// Returns whether the GL error check after the uploads was clean; the
    /// first error observed is kept on the mesh ([`GpuMesh::last_error`]).
    fn configure_instances(&self, api: &impl MeshGl, bytes: isize, instances: &[Mat4]) -> bool {
        let Some(mesh) = &self.mesh else {
            return false;
        };
        let previous_vao = api.get_integer(GL_VERTEX_ARRAY_BINDING) as u32;
        let previous_array_buffer = api.get_integer(GL_ARRAY_BUFFER_BINDING) as u32;
        let stride = size_of::<Mat4>() as i32;

        // Errors left behind by earlier code are drained and reported rather
        // than discarded, so the upload's own failures stay attributable.
        let mut errors = drain_gl_errors(api);

        api.bind_vertex_array(mesh.vao);
        api.bind_buffer(gl::GL_ARRAY_BUFFER, self.instance_buffer);
        api.buffer_data_instances(bytes, data_ptr(instances), gl::GL_DYNAMIC_DRAW);
        for column in 0..4u32 {
            let location = INSTANCE_ATTRIBUTE_BASE + column;
            api.enable_vertex_attrib_array(location);
            api.vertex_attrib_pointer(
                location,
                4,
                gl::GL_FLOAT,
                false,
                stride,
                (column as usize * size_of::<Vec4>()) as *const c_void,
            );
            api.vertex_attrib_divisor(location, 1);
        }
        // The previous-transform buffer starts at the instance buffer's size
        // and grows with it, so an enabled column always has storage for
        // every instance the draw fetches - even a plain draw that never
        // writes it.
        api.bind_buffer(gl::GL_ARRAY_BUFFER, self.previous_buffer);
        api.buffer_data_previous_instances(bytes, std::ptr::null(), gl::GL_DYNAMIC_DRAW);
        for (location, components, offset) in PREVIOUS_INSTANCE_ATTRIBUTE_COLUMNS {
            api.enable_vertex_attrib_array(location);
            api.vertex_attrib_pointer(
                location,
                components,
                gl::GL_FLOAT,
                false,
                stride,
                offset as *const c_void,
            );
            api.vertex_attrib_divisor(location, 1);
        }
        api.bind_buffer(gl::GL_ARRAY_BUFFER, previous_array_buffer);
        api.bind_vertex_array(previous_vao);

        let after = drain_gl_errors(api);
        errors.absorb(after);
        if let Some(error) = errors.report(CONFIGURE_INSTANCES_OPERATION) {
            mesh.last_error.set(Some(error));
        }
        after.is_clean()
    }

    /// Uploads a new instance list into the existing buffer.
    ///
    /// Growing re-specifies both streams (the previous buffer gets the same
    /// storage size with no data), shrinking overwrites in place. Returns
    /// whether the GL error check after the uploads was clean; the first
    /// error observed is kept on the mesh ([`GpuMesh::last_error`]) and the
    /// old capacity is kept.
    fn upload_instances(&mut self, api: &impl MeshGl, instances: &[Mat4], bytes: isize) -> bool {
        if self.instance_buffer == 0 {
            return false;
        }
        let previous_array_buffer = api.get_integer(GL_ARRAY_BUFFER_BINDING) as u32;

        // Errors left behind by earlier code are drained and reported rather
        // than discarded, so the upload's own failures stay attributable.
        let mut errors = drain_gl_errors(api);

        api.bind_buffer(gl::GL_ARRAY_BUFFER, self.instance_buffer);
        let grew = instances.len() > self.instance_capacity;
        if grew {
            api.buffer_data_instances(bytes, data_ptr(instances), gl::GL_DYNAMIC_DRAW);
            if self.previous_buffer != 0 {
                api.bind_buffer(gl::GL_ARRAY_BUFFER, self.previous_buffer);
                api.buffer_data_previous_instances(bytes, std::ptr::null(), gl::GL_DYNAMIC_DRAW);
            }
        } else {
            api.buffer_sub_data_instances(0, bytes, data_ptr(instances));
        }
        api.bind_buffer(gl::GL_ARRAY_BUFFER, previous_array_buffer);

        let after = drain_gl_errors(api);
        errors.absorb(after);
        if let Some(error) = errors.report(UPLOAD_INSTANCES_OPERATION) {
            if let Some(mesh) = &self.mesh {
                mesh.last_error.set(Some(error));
            }
        }
        if after.is_clean() && grew {
            self.instance_capacity = instances.len();
        }
        after.is_clean()
    }

    /// Uploads the previous-frame transform of every instance.
    ///
    /// The batch owns the previous-instance buffer (created with it and bound
    /// at [`PREVIOUS_INSTANCE_ATTRIBUTE_COLUMNS`] with divisor one), so this
    /// only overwrites its contents in place: no GL object is created and no
    /// VAO state changes. Returns whether `previous` reached the buffer and
    /// the GL error check after the upload was clean; an empty slice, a batch
    /// without a previous buffer, or a slice that is not exactly one matrix
    /// per drawn instance ([`InstancedMeshBatch::instance_count`]) is
    /// rejected as a whole, so a short slice can never leave stale
    /// transforms for the remaining instances.
    pub fn upload_previous_instances(&self, previous: &[Mat4]) -> bool {
        self.upload_previous_instances_with(&RealGl, previous)
    }

    fn upload_previous_instances_with(&self, api: &impl MeshGl, previous: &[Mat4]) -> bool {
        if self.previous_buffer == 0 || previous.is_empty() {
            return false;
        }
        let Some(bytes) = instance_byte_size(previous.len()) else {
            return false;
        };
        // Capacity is not the contract: the draw fetches `instance_count`
        // matrices, so a shorter slice would leave stale transforms for the
        // rest and a longer one would upload matrices that are never drawn.
        if previous.len() != self.instance_count as usize {
            return false;
        }

        // Errors left behind by earlier code are drained and reported rather
        // than discarded, so the upload's own failures stay attributable.
        let mut errors = drain_gl_errors(api);

        let previous_array_buffer = api.get_integer(GL_ARRAY_BUFFER_BINDING) as u32;
        api.bind_buffer(gl::GL_ARRAY_BUFFER, self.previous_buffer);
        api.buffer_sub_data_previous_instances(0, bytes, data_ptr(previous));
        api.bind_buffer(gl::GL_ARRAY_BUFFER, previous_array_buffer);

        let after = drain_gl_errors(api);
        errors.absorb(after);
        if let Some(error) = errors.report(UPLOAD_PREVIOUS_INSTANCES_OPERATION) {
            if let Some(mesh) = &self.mesh {
                mesh.last_error.set(Some(error));
            }
        }
        after.is_clean()
    }

    /// Whether the batch has a drawable mesh and at least one instance.
    pub fn is_ready(&self) -> bool {
        self.instance_count > 0
            && self
                .mesh
                .as_ref()
                .is_some_and(|mesh| mesh.vao != 0 && mesh.index_count > 0)
    }

    /// Number of instances the next draw submits.
    pub fn instance_count(&self) -> u32 {
        self.instance_count
    }

    /// The current instance matrices, in the order the next draw fetches them.
    ///
    /// This is the CPU copy of the instance buffer's contents: exactly
    /// [`InstancedMeshBatch::instance_count`] matrices after a successful
    /// submission (non-finite matrices were dropped before upload), and empty
    /// before the first submission, after an empty one, or after a failed
    /// creation. A caller holding a previous-frame slice can compare the two
    /// bitwise to decide whether the batch actually moved.
    pub fn instance_transforms(&self) -> &[Mat4] {
        &self.instances
    }

    /// Instances the instance buffer has room for without re-specifying it.
    pub fn instance_capacity(&self) -> usize {
        self.instance_capacity
    }

    /// Draws every instance in one call; a no-op before the first submission,
    /// after a failed one, or when the instance list is empty.
    pub fn draw(&self) {
        self.draw_with(&RealGl);
    }

    fn draw_with(&self, api: &impl MeshGl) {
        let Some(mesh) = &self.mesh else {
            return;
        };
        if self.instance_count == 0 || mesh.vao == 0 {
            return;
        }
        let Some(count) = draw_count(mesh.index_count) else {
            return;
        };
        let previous_vao = api.get_integer(GL_VERTEX_ARRAY_BINDING) as u32;
        api.bind_vertex_array(mesh.vao);
        api.draw_elements_instanced(
            gl::GL_TRIANGLES,
            count,
            gl::GL_UNSIGNED_INT,
            std::ptr::null(),
            self.instance_count,
        );
        api.bind_vertex_array(previous_vao);
    }

    /// The GPU mesh, once created.
    pub fn mesh(&self) -> Option<&GpuMesh> {
        self.mesh.as_ref()
    }

    /// The most recent GL error observed by the batch's mesh or one of its
    /// instance uploads, if any.
    pub fn last_error(&self) -> Option<GlError> {
        self.mesh.as_ref().and_then(GpuMesh::last_error)
    }

    /// Deletes the instance buffers and the mesh's objects exactly once.
    ///
    /// The released mesh stays in place (inert, keeping its error) so
    /// [`InstancedMeshBatch::last_error`] still reports why it failed.
    fn release_with(&mut self, api: &impl MeshGl) {
        if self.instance_buffer != 0 {
            api.delete_buffer(self.instance_buffer);
            self.instance_buffer = 0;
        }
        if self.previous_buffer != 0 {
            api.delete_buffer(self.previous_buffer);
            self.previous_buffer = 0;
        }
        if let Some(mesh) = &mut self.mesh {
            mesh.release(api);
        }
        self.instance_capacity = 0;
        self.instance_count = 0;
        self.instances.clear();
    }
}

impl Drop for InstancedMeshBatch {
    fn drop(&mut self) {
        self.release_with(&RealGl);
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

/// Byte size of `count` instance matrices, or `None` when it does not fit the
/// `isize` GL takes.
fn instance_byte_size(count: usize) -> Option<isize> {
    buffer_size(count, size_of::<Mat4>())
}

/// GL instance count for `count` submitted instances, or `None` when it does
/// not fit the `u32` GL takes. One batch is one draw, so this is where a huge
/// instance list is bounded.
fn instance_draw_count(count: usize) -> Option<u32> {
    u32::try_from(count).ok()
}

/// Whether every element of `matrix` is finite.
fn is_finite_matrix(matrix: &Mat4) -> bool {
    matrix.m.iter().all(|value| value.is_finite())
}

/// Borrows the instances when they are all finite, otherwise returns a copy
/// without the non-finite ones (order of the rest preserved).
fn sanitized_instances(instances: &[Mat4]) -> Cow<'_, [Mat4]> {
    if instances.iter().all(is_finite_matrix) {
        Cow::Borrowed(instances)
    } else {
        Cow::Owned(
            instances
                .iter()
                .copied()
                .filter(is_finite_matrix)
                .collect(),
        )
    }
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
            /// Array/element buffer bound when the upload ran.
            buffer: u32,
            target: u32,
            size: isize,
            usage: u32,
            null: bool,
        },
        BufferSubData {
            buffer: u32,
            target: u32,
            offset: isize,
            size: isize,
        },
        PreviousBufferData {
            buffer: u32,
            size: isize,
            usage: u32,
            null: bool,
        },
        PreviousBufferSubData {
            buffer: u32,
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
        DrawElementsInstanced {
            mode: u32,
            count: i32,
            kind: u32,
            instance_count: u32,
        },
        AttribDivisor {
            index: u32,
            divisor: u32,
        },
        DeleteBuffer(u32),
        DeleteVertexArray(u32),
    }

    /// One attribute slot's state inside one VAO.
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
    struct AttribState {
        enabled: bool,
        size: i32,
        kind: u32,
        normalized: bool,
        stride: i32,
        offset: usize,
        buffer: u32,
        divisor: u32,
    }

    /// Records GL calls and tracks the binding state a real context keeps.
    #[derive(Default)]
    struct FakeGl {
        next_vao: Cell<u32>,
        next_buffer: Cell<u32>,
        vao_binding: Cell<u32>,
        array_binding: Cell<u32>,
        element_binding: RefCell<HashMap<u32, u32>>,
        /// Per-VAO attribute state, exactly what a draw reads and only
        /// `configure`-time calls may write.
        attribute_state: RefCell<HashMap<u32, HashMap<u32, AttribState>>>,
        calls: RefCell<Vec<Call>>,
        /// How many upcoming buffer uploads fail with `GL_OUT_OF_MEMORY`.
        fail_next_buffer_data: Cell<u32>,
        /// How many upcoming instance uploads fail with `GL_OUT_OF_MEMORY`.
        fail_next_instance_data: Cell<u32>,
        /// GL's error queue, oldest error first.
        pending_errors: RefCell<VecDeque<u32>>,
        uploaded_vertices: RefCell<Vec<Vertex>>,
        uploaded_indices: RefCell<Vec<u32>>,
        uploaded_instances: RefCell<Vec<Mat4>>,
        uploaded_previous_instances: RefCell<Vec<Mat4>>,
    }

    impl FakeGl {
        fn new() -> Self {
            Self {
                next_vao: Cell::new(1),
                next_buffer: Cell::new(1),
                ..Self::default()
            }
        }

        /// The buffer a GL upload to `target` would write, from the binding
        /// state a real context keeps.
        fn bound_buffer(&self, target: u32) -> u32 {
            match target {
                gl::GL_ARRAY_BUFFER => self.array_binding.get(),
                gl::GL_ELEMENT_ARRAY_BUFFER => self
                    .element_binding
                    .borrow()
                    .get(&self.vao_binding.get())
                    .copied()
                    .unwrap_or(0),
                _ => 0,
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

        /// Makes the next instance upload fail, leaving the vertex/index
        /// uploads alone.
        fn inject_instance_failure(&self) {
            self.fail_next_instance_data
                .set(self.fail_next_instance_data.get() + 1);
        }

        /// Spends one injected failure from `budget` on the upload that just
        /// ran: the GL error is queued exactly like a driver answering
        /// `GL_OUT_OF_MEMORY`.
        fn spend_injected_failure(&self, budget: &Cell<u32>) {
            if budget.get() > 0 {
                budget.set(budget.get() - 1);
                self.pending_errors
                    .borrow_mut()
                    .push_back(GL_OUT_OF_MEMORY);
            }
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
                        ..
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

        fn instanced_draws(&self) -> Vec<(i32, u32)> {
            self.calls
                .borrow()
                .iter()
                .filter_map(|call| match call {
                    Call::DrawElementsInstanced {
                        count,
                        instance_count,
                        ..
                    } => Some((*count, *instance_count)),
                    _ => None,
                })
                .collect()
        }

        fn divisor_calls(&self) -> Vec<(u32, u32)> {
            self.calls
                .borrow()
                .iter()
                .filter_map(|call| match call {
                    Call::AttribDivisor { index, divisor } => Some((*index, *divisor)),
                    _ => None,
                })
                .collect()
        }

        /// The attribute state a draw of `vao` would read.
        fn vao_attributes(&self, vao: u32) -> HashMap<u32, AttribState> {
            self.attribute_state
                .borrow()
                .get(&vao)
                .cloned()
                .unwrap_or_default()
        }

        /// The previous-instance buffer allocations, in call order, with the
        /// buffer each one was bound to.
        fn previous_buffer_data_calls(&self) -> Vec<(u32, isize, u32, bool)> {
            self.calls
                .borrow()
                .iter()
                .filter_map(|call| match call {
                    Call::PreviousBufferData {
                        buffer,
                        size,
                        usage,
                        null,
                    } => Some((*buffer, *size, *usage, *null)),
                    _ => None,
                })
                .collect()
        }

        /// The previous-instance in-place updates, with the buffer each one
        /// was bound to.
        fn previous_buffer_sub_data_calls(&self) -> Vec<(u32, isize, isize)> {
            self.calls
                .borrow()
                .iter()
                .filter_map(|call| match call {
                    Call::PreviousBufferSubData {
                        buffer,
                        offset,
                        size,
                    } => Some((*buffer, *offset, *size)),
                    _ => None,
                })
                .collect()
        }

        /// Every regular buffer upload with the buffer it was bound to.
        fn bound_upload_calls(&self) -> Vec<(u32, u32, isize)> {
            self.calls
                .borrow()
                .iter()
                .filter_map(|call| match call {
                    Call::BufferData {
                        buffer,
                        target,
                        size,
                        ..
                    }
                    | Call::BufferSubData {
                        buffer,
                        target,
                        size,
                        ..
                    } => Some((*buffer, *target, *size)),
                    _ => None,
                })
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
                buffer: self.bound_buffer(target),
                target,
                size,
                usage,
                null: data.is_null(),
            });
            self.record_upload(target, size, data);
            self.spend_injected_failure(&self.fail_next_buffer_data);
        }

        fn buffer_sub_data(&self, target: u32, offset: isize, size: isize, data: *const c_void) {
            self.calls.borrow_mut().push(Call::BufferSubData {
                buffer: self.bound_buffer(target),
                target,
                offset,
                size,
            });
            self.record_upload(target, size, data);
            self.spend_injected_failure(&self.fail_next_buffer_data);
        }

        fn enable_vertex_attrib_array(&self, index: u32) {
            self.calls.borrow_mut().push(Call::EnableAttrib(index));
            let vao = self.vao_binding.get();
            self.attribute_state
                .borrow_mut()
                .entry(vao)
                .or_default()
                .entry(index)
                .or_default()
                .enabled = true;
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
            let vao = self.vao_binding.get();
            let mut state = self.attribute_state.borrow_mut();
            let entry = state.entry(vao).or_default().entry(index).or_default();
            entry.size = size;
            entry.kind = kind;
            entry.normalized = normalized;
            entry.stride = stride;
            entry.offset = pointer as usize;
            entry.buffer = self.array_binding.get();
        }

        fn draw_elements(&self, mode: u32, count: i32, kind: u32, _indices: *const c_void) {
            self.calls.borrow_mut().push(Call::DrawElements {
                mode,
                count,
                kind,
            });
        }

        fn buffer_data_instances(&self, size: isize, data: *const c_void, _usage: u32) {
            self.calls.borrow_mut().push(Call::BufferData {
                buffer: self.array_binding.get(),
                target: gl::GL_ARRAY_BUFFER,
                size,
                usage: gl::GL_DYNAMIC_DRAW,
                null: data.is_null(),
            });
            if !data.is_null() && size > 0 {
                let count = size as usize / size_of::<Mat4>();
                let uploaded = unsafe { std::slice::from_raw_parts(data.cast::<Mat4>(), count) };
                self.uploaded_instances.borrow_mut().extend_from_slice(uploaded);
            }
            self.spend_injected_failure(&self.fail_next_instance_data);
        }

        fn buffer_sub_data_instances(&self, offset: isize, size: isize, data: *const c_void) {
            self.calls.borrow_mut().push(Call::BufferSubData {
                buffer: self.array_binding.get(),
                target: gl::GL_ARRAY_BUFFER,
                offset,
                size,
            });
            if !data.is_null() && size > 0 {
                let count = size as usize / size_of::<Mat4>();
                let uploaded = unsafe { std::slice::from_raw_parts(data.cast::<Mat4>(), count) };
                self.uploaded_instances.borrow_mut().extend_from_slice(uploaded);
            }
            self.spend_injected_failure(&self.fail_next_instance_data);
        }

        fn buffer_data_previous_instances(&self, size: isize, data: *const c_void, usage: u32) {
            self.calls.borrow_mut().push(Call::PreviousBufferData {
                buffer: self.array_binding.get(),
                size,
                usage,
                null: data.is_null(),
            });
            if !data.is_null() && size > 0 {
                let count = size as usize / size_of::<Mat4>();
                let uploaded = unsafe { std::slice::from_raw_parts(data.cast::<Mat4>(), count) };
                self.uploaded_previous_instances
                    .borrow_mut()
                    .extend_from_slice(uploaded);
            }
            self.spend_injected_failure(&self.fail_next_instance_data);
        }

        fn buffer_sub_data_previous_instances(
            &self,
            offset: isize,
            size: isize,
            data: *const c_void,
        ) {
            self.calls.borrow_mut().push(Call::PreviousBufferSubData {
                buffer: self.array_binding.get(),
                offset,
                size,
            });
            if !data.is_null() && size > 0 {
                let count = size as usize / size_of::<Mat4>();
                let uploaded = unsafe { std::slice::from_raw_parts(data.cast::<Mat4>(), count) };
                self.uploaded_previous_instances
                    .borrow_mut()
                    .extend_from_slice(uploaded);
            }
            self.spend_injected_failure(&self.fail_next_instance_data);
        }

        fn vertex_attrib_divisor(&self, index: u32, divisor: u32) {
            self.calls
                .borrow_mut()
                .push(Call::AttribDivisor { index, divisor });
            let vao = self.vao_binding.get();
            self.attribute_state
                .borrow_mut()
                .entry(vao)
                .or_default()
                .entry(index)
                .or_default()
                .divisor = divisor;
        }

        fn draw_elements_instanced(
            &self,
            mode: u32,
            count: i32,
            kind: u32,
            _indices: *const c_void,
            instance_count: u32,
        ) {
            self.calls.borrow_mut().push(Call::DrawElementsInstanced {
                mode,
                count,
                kind,
                instance_count,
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
            ENGINE_VERTEX_ATTRIBUTES
                .iter()
                .map(|&(index, size, offset)| (index, size, stride, offset))
                .collect::<Vec<_>>()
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

    /// The default layout must be exactly the float-typed attributes the
    /// engine's deferred path binds, in the same order: a same-count swap
    /// (colour vs tangent) has to fail here, so the arrays are compared, not
    /// their lengths.
    #[test]
    fn default_layout_matches_bind_vertex_layout_exactly() {
        // Mirrors `gpu_deferred::bind_vertex_layout` (private and GL-only):
        // (location, components, byte offset) in binding order. It
        // additionally binds bone weights at 7 and bone indices at 8 as an
        // integer attribute; uv1 at 6 is bound by neither, and a `GpuMesh`
        // binds every attribute it owns as `GL_FLOAT`.
        const ENGINE_SHADER_LAYOUT: [(u32, i32, usize); 6] = [
            (0, 3, 0),  // position
            (1, 3, 12), // normal
            (2, 4, 48), // color
            (3, 2, 64), // uv0
            (4, 3, 24), // tangent
            (5, 3, 36), // bitangent
        ];
        let stride = size_of::<Vertex>() as i32;
        let expected: Vec<_> = ENGINE_SHADER_LAYOUT
            .iter()
            .map(|&(index, size, offset)| (index, size, stride, offset))
            .collect();

        // Every production constructor: the plain mesh and both batches.
        let fake = FakeGl::new();
        let mut mesh = GpuMesh::create_with(&fake, &triangle_vertices(), &[0, 1, 2], false);
        assert_eq!(fake.attribute_calls(), expected, "GpuMesh default layout");
        mesh.release(&fake);

        let fake = FakeGl::new();
        let mut batch = MeshBatch::new();
        assert!(batch.submit_with(&fake, &triangle_vertices(), &[0, 1, 2]));
        assert_eq!(fake.attribute_calls(), expected, "MeshBatch layout");
        if let Some(mut mesh) = batch.mesh.take() {
            mesh.release(&fake);
        }

        let fake = FakeGl::new();
        let mut batch = InstancedMeshBatch::new();
        assert!(batch.submit_with(
            &fake,
            &triangle_vertices(),
            &[0, 1, 2],
            &translation_instances(2)
        ));
        let base: Vec<_> = fake
            .attribute_calls()
            .into_iter()
            .filter(|(index, ..)| {
                ENGINE_VERTEX_ATTRIBUTES
                    .iter()
                    .any(|(location, ..)| location == index)
            })
            .collect();
        assert_eq!(base, expected, "InstancedMeshBatch base layout");
        batch.release_with(&fake);
    }

    /// The named `Vertex`-field-order alternative stays usable and keeps
    /// covering every field, so it cannot silently drift from the struct.
    #[test]
    fn vertex_field_layout_covers_every_field_in_struct_order() {
        let fake = FakeGl::new();
        let mut mesh = GpuMesh::create_with_layout(
            &fake,
            &triangle_vertices(),
            &[0, 1, 2],
            false,
            &VERTEX_FIELD_ATTRIBUTES,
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

        mesh.release(&fake);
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
        assert_eq!(drain.additional, MAX_GL_ERRORS_PER_DRAIN);
        assert!(drain.truncated, "more errors remain past the cap");
        assert_eq!(
            fake.pending_error_count(),
            4,
            "one drain reads at most the cap plus its probe"
        );

        // A second check finishes the queue once the driver behaves again.
        let drain = drain_gl_errors(&fake);
        assert!(!drain.truncated);
        assert_eq!(drain.additional, 3);
        assert_eq!(fake.pending_error_count(), 0);
    }

    #[test]
    fn a_drain_of_exactly_the_cap_is_not_truncated() {
        let fake = FakeGl::new();
        for _ in 0..MAX_GL_ERRORS_PER_DRAIN {
            fake.inject_error(GL_OUT_OF_MEMORY);
        }

        let drain = drain_gl_errors(&fake);

        assert_eq!(drain.first, GL_OUT_OF_MEMORY);
        assert_eq!(drain.additional, MAX_GL_ERRORS_PER_DRAIN - 1);
        assert!(!drain.truncated, "nothing remains after exactly the cap");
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
            Call::BufferSubData { target: gl::GL_ARRAY_BUFFER, offset: 0, size, .. }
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

        // The engine's shader layout - the default - reaches the VAO.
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

    // -- Instanced submission ---------------------------------------------

    fn translation_instances(count: usize) -> Vec<Mat4> {
        (0..count)
            .map(|i| Mat4::translation(Vec3::new(i as f32, 0.0, 0.0)))
            .collect()
    }

    /// The DoD: 1,000 instances of one mesh submit as **one** batch and draw
    /// in one call, with every per-instance transform uploaded in order.
    #[test]
    fn instanced_batch_submits_a_thousand_instances_as_one_draw() {
        let fake = FakeGl::new();
        let vertices = triangle_vertices();
        let indices = [0u32, 1, 2];
        let instances = translation_instances(1000);
        let mut batch = InstancedMeshBatch::new();

        assert!(batch.submit_with(&fake, &vertices, &indices, &instances));
        assert_eq!(batch.instance_count(), 1000);
        assert_eq!(batch.instance_capacity(), 1000);
        assert_eq!(
            fake.uploaded_instances.borrow().as_slice(),
            instances.as_slice(),
            "per-instance transforms must upload in submission order"
        );

        // One matrix is four vec4 columns at the reserved locations, each
        // advancing once per instance; the previous-instance columns are the
        // batch's own second stream, bound once with the same divisor.
        assert_eq!(
            fake.divisor_calls(),
            vec![
                (INSTANCE_ATTRIBUTE_BASE, 1),
                (INSTANCE_ATTRIBUTE_BASE + 1, 1),
                (INSTANCE_ATTRIBUTE_BASE + 2, 1),
                (INSTANCE_ATTRIBUTE_BASE + 3, 1),
                (6, 1),
                (13, 1),
                (14, 1),
                (15, 1),
            ]
        );
        let stride = size_of::<Mat4>() as i32;
        let instance_attribs: Vec<_> = fake
            .attribute_calls()
            .into_iter()
            .filter(|(index, ..)| {
                (INSTANCE_ATTRIBUTE_BASE..INSTANCE_ATTRIBUTE_BASE + 4).contains(index)
            })
            .collect();
        assert_eq!(
            instance_attribs,
            vec![(9, 4, stride, 0), (10, 4, stride, 16), (11, 4, stride, 32), (12, 4, stride, 48)]
        );
        let previous_attribs: Vec<_> = fake
            .attribute_calls()
            .into_iter()
            .filter(|(index, ..)| {
                PREVIOUS_INSTANCE_ATTRIBUTE_COLUMNS
                    .iter()
                    .any(|(location, ..)| location == index)
            })
            .collect();
        assert_eq!(
            previous_attribs,
            vec![(6, 4, stride, 0), (13, 4, stride, 16), (14, 4, stride, 32), (15, 4, stride, 48)]
        );
        // The previous stream is allocated once, at the instance buffer's size,
        // with no data yet, and bound to the batch's previous buffer.
        assert_eq!(
            fake.previous_buffer_data_calls(),
            vec![(
                batch.previous_buffer,
                (instances.len() * size_of::<Mat4>()) as isize,
                gl::GL_DYNAMIC_DRAW,
                true
            )]
        );
        assert!(
            fake.bound_upload_calls().contains(&(
                batch.instance_buffer,
                gl::GL_ARRAY_BUFFER,
                (instances.len() * size_of::<Mat4>()) as isize
            )),
            "the instance data must be uploaded into the instance buffer"
        );

        // Every attribute remembers the buffer it reads: the base layout the
        // mesh VBO, the current columns the instance buffer and the history
        // columns the previous buffer. A deleted bind would leave a stale id.
        let (mesh_vao, mesh_vbo) = {
            let mesh = batch.mesh().unwrap();
            (mesh.vao, mesh.vbo)
        };
        let attributes = fake.vao_attributes(mesh_vao);
        for &(location, ..) in &ENGINE_VERTEX_ATTRIBUTES {
            assert_eq!(
                attributes.get(&location).map(|state| state.buffer),
                Some(mesh_vbo),
                "base attribute {location} must read the mesh VBO"
            );
        }
        for column in 0..4 {
            let location = INSTANCE_ATTRIBUTE_BASE + column;
            assert_eq!(
                attributes.get(&location).map(|state| state.buffer),
                Some(batch.instance_buffer),
                "instance column {location} must read the instance buffer"
            );
        }
        for &(location, ..) in &PREVIOUS_INSTANCE_ATTRIBUTE_COLUMNS {
            assert_eq!(
                attributes.get(&location).map(|state| state.buffer),
                Some(batch.previous_buffer),
                "previous column {location} must read the previous buffer"
            );
        }

        fake.calls.borrow_mut().clear();
        batch.draw_with(&fake);
        assert_eq!(fake.instanced_draws(), vec![(3, 1000)]);
        assert!(
            !fake
                .calls
                .borrow()
                .iter()
                .any(|call| matches!(call, Call::DrawElements { .. })),
            "instances must not fall back to per-instance draws"
        );

        batch.release_with(&fake);
    }

    #[test]
    fn instanced_batch_reuses_its_gpu_objects_across_frames() {
        let fake = FakeGl::new();
        let vertices = triangle_vertices();
        let indices = [0u32, 1, 2];
        let instances = translation_instances(1000);
        let mut batch = InstancedMeshBatch::new();
        assert!(batch.submit_with(&fake, &vertices, &indices, &instances));
        let ids = {
            let mesh = batch.mesh().unwrap();
            (mesh.vao, mesh.vbo, mesh.ebo)
        };

        fake.calls.borrow_mut().clear();
        for _ in 0..64 {
            assert!(batch.submit_with(&fake, &vertices, &indices, &instances));
        }

        assert!(!fake
            .calls
            .borrow()
            .iter()
            .any(|call| matches!(call, Call::GenVertexArray | Call::GenBuffer)));
        assert!(
            !fake
                .buffer_data_calls()
                .iter()
                .any(|(target, size, ..)| *target == gl::GL_ARRAY_BUFFER
                    && *size == (instances.len() * size_of::<Mat4>()) as isize),
            "an unchanged instance count must update in place"
        );
        assert_eq!(
            fake.calls
                .borrow()
                .iter()
                .filter(|call| matches!(call, Call::BufferSubData { .. }))
                .count(),
            64 * 3,
            "one vertex, one index and one instance update per frame"
        );
        let instance_updates: Vec<_> = fake
            .bound_upload_calls()
            .into_iter()
            .filter(|(_, target, size)| {
                *target == gl::GL_ARRAY_BUFFER
                    && *size == (instances.len() * size_of::<Mat4>()) as isize
            })
            .collect();
        assert_eq!(instance_updates.len(), 64, "one instance update per frame");
        assert!(
            instance_updates
                .iter()
                .all(|(buffer, ..)| *buffer == batch.instance_buffer),
            "every instance update must bind the instance buffer"
        );
        assert_eq!(batch.mesh().map(|mesh| (mesh.vao, mesh.vbo, mesh.ebo)), Some(ids));

        batch.release_with(&fake);
    }

    #[test]
    fn instanced_batch_reallocates_only_when_the_instance_count_grows() {
        let fake = FakeGl::new();
        let vertices = triangle_vertices();
        let indices = [0u32, 1, 2];
        let mut batch = InstancedMeshBatch::new();
        assert!(batch.submit_with(&fake, &vertices, &indices, &translation_instances(2)));
        assert_eq!(batch.instance_capacity(), 2);

        fake.calls.borrow_mut().clear();
        assert!(batch.submit_with(&fake, &vertices, &indices, &translation_instances(3)));
        assert_eq!(batch.instance_capacity(), 3);
        assert!(fake.buffer_data_calls().iter().any(|(target, size, usage, _)| {
            *target == gl::GL_ARRAY_BUFFER && *size == (3 * size_of::<Mat4>()) as isize && *usage == gl::GL_DYNAMIC_DRAW
        }));

        // Shrinking overwrites in place and keeps the allocation.
        fake.calls.borrow_mut().clear();
        assert!(batch.submit_with(&fake, &vertices, &indices, &translation_instances(1)));
        assert_eq!(batch.instance_capacity(), 3);
        assert!(fake.buffer_data_calls().is_empty());
        assert_eq!(batch.instance_count(), 1);

        batch.release_with(&fake);
    }

    /// The previous-transform buffer is a real per-batch object: created once
    /// with the batch, overwritten in place every history frame and freed
    /// exactly once.
    #[test]
    fn previous_instance_buffer_is_created_once_updated_in_place_and_freed_once() {
        let fake = FakeGl::new();
        let vertices = triangle_vertices();
        let indices = [0u32, 1, 2];
        let mut batch = InstancedMeshBatch::new();
        assert!(batch.submit_with(&fake, &vertices, &indices, &translation_instances(2)));
        let previous_buffer = batch.previous_buffer;
        let instance_buffer = batch.instance_buffer;
        assert_ne!(previous_buffer, 0, "the batch owns its previous buffer");
        assert_ne!(previous_buffer, instance_buffer);

        let previous = translation_instances(2);
        fake.calls.borrow_mut().clear();
        for _ in 0..64 {
            assert!(batch.submit_with(&fake, &vertices, &indices, &translation_instances(2)));
            assert!(batch.upload_previous_instances_with(&fake, &previous));
        }

        // Reused across frames: no new GL object and no re-specification.
        assert!(!fake.calls.borrow().iter().any(|call| matches!(
            call,
            Call::GenBuffer | Call::GenVertexArray | Call::PreviousBufferData { .. }
        )));
        let updates = fake.previous_buffer_sub_data_calls();
        assert_eq!(updates.len(), 64, "one in-place update per history frame");
        assert!(
            updates.iter().all(|(buffer, offset, size)| {
                *buffer == previous_buffer
                    && *offset == 0
                    && *size == (2 * size_of::<Mat4>()) as isize
            }),
            "every history update must bind the previous buffer"
        );
        // The stored vectors are the CPU mirror, in submission order.
        assert_eq!(fake.uploaded_previous_instances.borrow().len(), 64 * 2);
        assert_eq!(&fake.uploaded_previous_instances.borrow()[..2], previous.as_slice());

        let (mesh_vao, mesh_vbo, mesh_ebo) = {
            let mesh = batch.mesh().unwrap();
            (mesh.vao, mesh.vbo, mesh.ebo)
        };
        let delete_count = |fake: &FakeGl, deleted: u32| {
            fake.deletes()
                .iter()
                .filter(|call| matches!(call, Call::DeleteBuffer(buffer) if *buffer == deleted))
                .count()
        };
        let vao_delete_count = |fake: &FakeGl| {
            fake.deletes()
                .iter()
                .filter(|call| matches!(call, Call::DeleteVertexArray(vao) if *vao == mesh_vao))
                .count()
        };

        batch.release_with(&fake);
        assert_eq!(batch.previous_buffer, 0);
        assert_eq!(batch.instance_buffer, 0);
        assert_eq!(delete_count(&fake, previous_buffer), 1);
        assert_eq!(
            delete_count(&fake, instance_buffer),
            1,
            "the instance buffer is deleted exactly once"
        );
        assert_eq!(delete_count(&fake, mesh_vbo), 1);
        assert_eq!(delete_count(&fake, mesh_ebo), 1);
        assert_eq!(vao_delete_count(&fake), 1);

        batch.release_with(&fake);
        assert_eq!(delete_count(&fake, previous_buffer), 1, "release is idempotent");
        assert_eq!(delete_count(&fake, instance_buffer), 1, "release is idempotent");
        assert_eq!(vao_delete_count(&fake), 1, "release is idempotent");
    }

    /// The CPU copy of the instance matrices is exactly what the instance
    /// buffer holds: the sanitized submission in upload order, kept on a
    /// failed upload, and cleared with the draw count and on release.
    #[test]
    fn instance_transforms_mirror_the_uploaded_instance_buffer() {
        let fake = FakeGl::new();
        let vertices = triangle_vertices();
        let indices = [0u32, 1, 2];
        let mut batch = InstancedMeshBatch::new();
        assert!(
            batch.instance_transforms().is_empty(),
            "nothing has been submitted yet"
        );

        let instances = translation_instances(3);
        assert!(batch.submit_with(&fake, &vertices, &indices, &instances));
        assert_eq!(batch.instance_transforms(), instances.as_slice());

        // A shorter submission overwrites in place; the copy follows it.
        let shorter = translation_instances(2);
        assert!(batch.submit_with(&fake, &vertices, &indices, &shorter));
        assert_eq!(batch.instance_transforms(), shorter.as_slice());

        // Non-finite matrices are dropped before upload, and the copy is the
        // same sanitized list in the same order.
        let mut hostile = translation_instances(3);
        hostile[1] = Mat4 { m: [f32::NAN; 16] };
        assert!(batch.submit_with(&fake, &vertices, &indices, &hostile));
        assert_eq!(batch.instance_count(), 2);
        assert_eq!(
            batch.instance_transforms(),
            [hostile[0], hostile[2]].as_slice()
        );

        // A failed upload keeps the previous, still-backed state: the batch
        // still draws its last good instances and the copy is not adopted
        // from the upload that failed.
        fake.inject_instance_failure();
        assert!(batch.submit_with(&fake, &vertices, &indices, &translation_instances(3)));
        assert_eq!(batch.instance_count(), 2);
        assert_eq!(
            batch.instance_transforms(),
            [hostile[0], hostile[2]].as_slice()
        );

        // An empty submission clears the draw count and the copy together.
        assert!(!batch.submit_with(&fake, &vertices, &indices, &[]));
        assert_eq!(batch.instance_count(), 0);
        assert!(batch.instance_transforms().is_empty());

        batch.release_with(&fake);
        assert!(batch.instance_transforms().is_empty());
    }

    /// Growing the instance list grows the previous stream's storage with it,
    /// so the always-enabled columns can never be fetched out of bounds.
    #[test]
    fn growing_the_instance_list_grows_the_previous_storage_too() {
        let fake = FakeGl::new();
        let vertices = triangle_vertices();
        let indices = [0u32, 1, 2];
        let mut batch = InstancedMeshBatch::new();
        assert!(batch.submit_with(&fake, &vertices, &indices, &translation_instances(2)));

        fake.calls.borrow_mut().clear();
        assert!(batch.submit_with(&fake, &vertices, &indices, &translation_instances(5)));
        assert_eq!(
            fake.previous_buffer_data_calls(),
            vec![(
                batch.previous_buffer,
                (5 * size_of::<Mat4>()) as isize,
                gl::GL_DYNAMIC_DRAW,
                true
            )],
            "the previous storage covers every instance the draw fetches"
        );
        assert!(
            fake.bound_upload_calls().contains(&(
                batch.instance_buffer,
                gl::GL_ARRAY_BUFFER,
                (5 * size_of::<Mat4>()) as isize
            )),
            "growing the instance list must upload into the instance buffer"
        );
        // The full previous list then fits without another re-specification.
        assert!(batch.upload_previous_instances_with(&fake, &translation_instances(5)));
        assert_eq!(fake.previous_buffer_data_calls().len(), 1);

        batch.release_with(&fake);
    }

    /// A history draw only binds and draws: the batch's VAO state is equal
    /// before and after without any save/restore code, and no attribute call
    /// runs at all.
    #[test]
    fn drawing_a_history_batch_never_mutates_its_vao() {
        let fake = FakeGl::new();
        let mut batch = InstancedMeshBatch::new();
        assert!(batch.submit_with(
            &fake,
            &triangle_vertices(),
            &[0, 1, 2],
            &translation_instances(3)
        ));
        let vao = batch.mesh().unwrap().vao;
        let before = fake.vao_attributes(vao);
        assert_eq!(
            before.len(),
            6 + 4 + 4,
            "base, current-instance and previous-instance columns are bound"
        );
        fake.vao_binding.set(5);
        fake.array_binding.set(11);
        fake.calls.borrow_mut().clear();

        assert!(batch.upload_previous_instances_with(&fake, &translation_instances(3)));
        batch.draw_with(&fake);

        assert_eq!(
            fake.vao_attributes(vao),
            before,
            "the draw must not mutate the VAO"
        );
        assert!(
            !fake.calls.borrow().iter().any(|call| matches!(
                call,
                Call::EnableAttrib(_) | Call::AttribPointer { .. } | Call::AttribDivisor { .. }
            )),
            "no attribute call may run around a draw"
        );
        assert_eq!(fake.array_binding.get(), 11, "the upload restores the array binding");
        let binds: Vec<u32> = fake
            .calls
            .borrow()
            .iter()
            .filter_map(|call| match call {
                Call::BindVertexArray(vao) => Some(*vao),
                _ => None,
            })
            .collect();
        assert_eq!(binds, vec![vao, 5], "one bind for the draw, one restore");

        batch.release_with(&fake);
    }

    #[test]
    fn previous_instance_upload_rejects_unbacked_short_or_oversized_slices() {
        let fake = FakeGl::new();
        let mut batch = InstancedMeshBatch::new();
        assert!(!batch.upload_previous_instances_with(&fake, &translation_instances(1)));
        assert!(fake.calls.borrow().is_empty(), "an unbacked upload touches no GL");

        assert!(batch.submit_with(
            &fake,
            &triangle_vertices(),
            &[0, 1, 2],
            &translation_instances(2)
        ));
        fake.calls.borrow_mut().clear();
        assert!(!batch.upload_previous_instances_with(&fake, &[]));
        assert!(
            !batch.upload_previous_instances_with(&fake, &translation_instances(1)),
            "a short slice would leave stale transforms for the rest"
        );
        assert!(!batch.upload_previous_instances_with(&fake, &translation_instances(3)));
        assert!(!fake
            .calls
            .borrow()
            .iter()
            .any(|call| matches!(call, Call::PreviousBufferSubData { .. })));
        assert!(batch.upload_previous_instances_with(&fake, &translation_instances(2)));

        // Capacity is not the contract: after drawing one instance out of a
        // three-instance allocation, a two-matrix slice is still short.
        assert!(batch.submit_with(
            &fake,
            &triangle_vertices(),
            &[0, 1, 2],
            &translation_instances(3)
        ));
        assert!(batch.submit_with(
            &fake,
            &triangle_vertices(),
            &[0, 1, 2],
            &translation_instances(1)
        ));
        assert_eq!((batch.instance_count(), batch.instance_capacity()), (1, 3));
        assert!(!batch.upload_previous_instances_with(&fake, &translation_instances(2)));
        assert!(batch.upload_previous_instances_with(&fake, &translation_instances(1)));

        batch.release_with(&fake);
    }

    #[test]
    fn clean_instance_uploads_report_no_gl_error() {
        let fake = FakeGl::new();
        let mut batch = InstancedMeshBatch::new();
        assert!(batch.submit_with(
            &fake,
            &triangle_vertices(),
            &[0, 1, 2],
            &translation_instances(2)
        ));
        assert!(batch.last_error().is_none(), "a clean submit reports nothing");

        assert!(batch.upload_previous_instances_with(&fake, &translation_instances(2)));
        assert!(
            batch.last_error().is_none(),
            "a clean history upload reports nothing"
        );
        assert_eq!(fake.pending_error_count(), 0);

        batch.release_with(&fake);
    }

    #[test]
    fn failed_instance_configuration_reports_the_gl_error_and_stays_inert() {
        let fake = FakeGl::new();
        fake.inject_instance_failure();
        let mut batch = InstancedMeshBatch::new();

        assert!(!batch.submit_with(
            &fake,
            &triangle_vertices(),
            &[0, 1, 2],
            &translation_instances(2)
        ));
        assert!(!batch.is_ready());

        let error = batch
            .last_error()
            .expect("a failed instance configuration must not be silent");
        assert_eq!(error.operation, "InstancedMeshBatch::configure_instances");
        assert_eq!(error.code, GL_OUT_OF_MEMORY);
        assert_eq!(fake.pending_error_count(), 0, "the queue is clean afterwards");
        assert_eq!(batch.instance_buffer, 0, "the failed buffers were released");
        assert_eq!(batch.previous_buffer, 0);

        // The failed context is not retried every frame.
        fake.calls.borrow_mut().clear();
        assert!(!batch.submit_with(
            &fake,
            &triangle_vertices(),
            &[0, 1, 2],
            &translation_instances(2)
        ));
        assert!(fake.calls.borrow().is_empty());
    }

    #[test]
    fn failed_instance_upload_reports_the_gl_error_and_keeps_the_old_state() {
        let fake = FakeGl::new();
        let mut batch = InstancedMeshBatch::new();
        assert!(batch.submit_with(
            &fake,
            &triangle_vertices(),
            &[0, 1, 2],
            &translation_instances(2)
        ));
        fake.inject_instance_failure();

        // The batch still draws its previous, still-backed instances, but the
        // failed reallocation is reported and the new count is not adopted.
        assert!(batch.submit_with(
            &fake,
            &triangle_vertices(),
            &[0, 1, 2],
            &translation_instances(3)
        ));
        let error = batch
            .last_error()
            .expect("a failed instance upload must not be silent");
        assert_eq!(error.operation, "InstancedMeshBatch::upload_instances");
        assert_eq!(error.code, GL_OUT_OF_MEMORY);
        assert_eq!(fake.pending_error_count(), 0, "the queue is clean afterwards");
        assert_eq!(batch.instance_count(), 2, "the old count is kept");
        assert_eq!(batch.instance_capacity(), 2, "the old capacity is kept");

        batch.release_with(&fake);
    }

    #[test]
    fn failed_previous_instance_upload_returns_false_and_reports_the_gl_error() {
        let fake = FakeGl::new();
        let mut batch = InstancedMeshBatch::new();
        assert!(batch.submit_with(
            &fake,
            &triangle_vertices(),
            &[0, 1, 2],
            &translation_instances(2)
        ));
        fake.inject_instance_failure();

        assert!(!batch.upload_previous_instances_with(&fake, &translation_instances(2)));

        let error = batch
            .last_error()
            .expect("a failed history upload must not be silent");
        assert_eq!(
            error.operation,
            "InstancedMeshBatch::upload_previous_instances"
        );
        assert_eq!(error.code, GL_OUT_OF_MEMORY);
        assert_eq!(fake.pending_error_count(), 0, "the queue is clean afterwards");

        // A later clean upload succeeds again.
        assert!(batch.upload_previous_instances_with(&fake, &translation_instances(2)));
        assert_eq!(fake.pending_error_count(), 0);

        batch.release_with(&fake);
    }

    #[test]
    fn previous_instance_upload_drains_errors_queued_before_it() {
        let fake = FakeGl::new();
        let mut batch = InstancedMeshBatch::new();
        assert!(batch.submit_with(
            &fake,
            &triangle_vertices(),
            &[0, 1, 2],
            &translation_instances(2)
        ));
        fake.inject_error(GL_INVALID_VALUE);

        // The upload itself is clean, so it still succeeds ...
        assert!(batch.upload_previous_instances_with(&fake, &translation_instances(2)));
        // ... but the stale error is attributed instead of discarded.
        let error = batch.last_error().expect("queued errors must be reported");
        assert_eq!(
            error.operation,
            "InstancedMeshBatch::upload_previous_instances"
        );
        assert_eq!(error.code, GL_INVALID_VALUE);
        assert_eq!(fake.pending_error_count(), 0);

        batch.release_with(&fake);
    }

    /// Hostile instances: a NaN and an infinite matrix are dropped before
    /// upload, and the finite ones keep their order.
    #[test]
    fn instanced_batch_drops_non_finite_transforms() {
        let fake = FakeGl::new();
        let vertices = triangle_vertices();
        let indices = [0u32, 1, 2];
        let first = Mat4::translation(Vec3::new(1.0, 0.0, 0.0));
        let second = Mat4::translation(Vec3::new(2.0, 0.0, 0.0));
        let hostile = [
            first,
            Mat4 { m: [f32::NAN; 16] },
            second,
            Mat4::translation(Vec3::new(f32::INFINITY, 0.0, 0.0)),
        ];

        let mut batch = InstancedMeshBatch::new();
        assert!(batch.submit_with(&fake, &vertices, &indices, &hostile));

        assert_eq!(batch.instance_count(), 2);
        assert_eq!(fake.uploaded_instances.borrow().as_slice(), &[first, second]);
        fake.calls.borrow_mut().clear();
        batch.draw_with(&fake);
        assert_eq!(fake.instanced_draws(), vec![(3, 2)]);

        batch.release_with(&fake);
    }

    #[test]
    fn empty_instance_submission_clears_the_draw_without_gl() {
        let fake = FakeGl::new();
        let vertices = triangle_vertices();
        let indices = [0u32, 1, 2];
        let mut batch = InstancedMeshBatch::new();
        assert!(batch.submit_with(&fake, &vertices, &indices, &translation_instances(2)));

        fake.calls.borrow_mut().clear();
        assert!(!batch.submit_with(&fake, &vertices, &indices, &[]));
        assert_eq!(batch.instance_count(), 0);
        assert!(!batch.is_ready());
        assert!(fake.calls.borrow().is_empty(), "an empty batch touches no GL");

        batch.draw_with(&fake);
        assert!(fake.calls.borrow().is_empty());

        batch.release_with(&fake);
    }

    #[test]
    fn instanced_batch_restores_the_previous_vertex_array() {
        let fake = FakeGl::new();
        let vertices = triangle_vertices();
        let mut batch = InstancedMeshBatch::new();
        assert!(batch.submit_with(&fake, &vertices, &[0, 1, 2], &translation_instances(4)));
        fake.vao_binding.set(5);
        fake.calls.borrow_mut().clear();

        batch.draw_with(&fake);

        assert_eq!(fake.vao_binding.get(), 5);
        let calls = fake.calls.borrow();
        let mesh_vao = batch.mesh().unwrap().vao;
        assert!(matches!(&calls[0], Call::BindVertexArray(vao) if *vao == mesh_vao));
        assert!(matches!(calls.last(), Some(Call::BindVertexArray(5))));
        drop(calls);

        batch.release_with(&fake);
    }

    #[test]
    fn instanced_batch_draw_is_a_noop_before_submission() {
        let fake = FakeGl::new();
        let batch = InstancedMeshBatch::new();
        assert!(!batch.is_ready());
        batch.draw_with(&fake);
        assert!(fake.calls.borrow().is_empty());
    }

    #[test]
    fn instanced_batch_stays_inert_when_the_first_creation_fails() {
        let fake = FakeGl::new();
        fake.inject_failure();
        let mut batch = InstancedMeshBatch::new();

        assert!(!batch.submit_with(&fake, &triangle_vertices(), &[0, 1, 2], &translation_instances(4)));
        assert!(!batch.is_ready());

        // The failed context is not retried every frame.
        fake.calls.borrow_mut().clear();
        assert!(!batch.submit_with(&fake, &triangle_vertices(), &[0, 1, 2], &translation_instances(4)));
        assert!(fake.calls.borrow().is_empty());
        batch.draw_with(&fake);
        assert!(fake.calls.borrow().is_empty());
    }

    #[test]
    fn instanced_counts_reject_overflow() {
        assert_eq!(size_of::<Mat4>(), 64);
        assert_eq!(instance_byte_size(0), Some(0));
        assert_eq!(instance_byte_size(1), Some(64));
        assert_eq!(instance_byte_size(1000), Some(64000));
        assert_eq!(instance_byte_size(usize::MAX), None);
        assert_eq!(instance_draw_count(0), Some(0));
        assert_eq!(instance_draw_count(u32::MAX as usize), Some(u32::MAX));
        #[cfg(target_pointer_width = "64")]
        assert_eq!(instance_draw_count(u32::MAX as usize + 1), None);
    }

    #[test]
    fn instanced_sanitizer_borrows_clean_lists() {
        let clean = translation_instances(3);
        assert!(matches!(sanitized_instances(&clean), Cow::Borrowed(_)));
        let dirty = [Mat4 { m: [f32::NAN; 16] }];
        assert!(matches!(sanitized_instances(&dirty), Cow::Owned(_)));
        assert!(sanitized_instances(&dirty).is_empty());
    }
}
