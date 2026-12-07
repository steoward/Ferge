//! Modern GPU-resident mesh buffer using Vertex Array Objects (VAO),
//! Vertex Buffer Objects (VBO), and Element Buffer Objects (EBO).
//!
//! Replaces CPU client-memory pointer streaming (`glVertexAttribPointer` with raw heap pointers)
//! with high-throughput VRAM-resident geometry.

use std::mem::size_of;
use ow_platform::gl;
use crate::mesh::Vertex;

/// A GPU-resident geometry mesh with a Vertex Array Object and VRAM buffers.
#[derive(Debug)]
pub struct GpuMesh {
    pub vao: u32,
    pub vbo: u32,
    pub ebo: u32,
    pub index_count: usize,
    pub vertex_count: usize,
    pub is_dynamic: bool,
}

impl GpuMesh {
    /// Creates a static GPU mesh loaded directly into dedicated VRAM (`GL_STATIC_DRAW`).
    pub fn new_static(vertices: &[Vertex], indices: &[u32]) -> Self {
        Self::create(vertices, indices, false)
    }

    /// Creates a dynamic GPU mesh that can be updated per-frame (`GL_DYNAMIC_DRAW`).
    pub fn new_dynamic(vertices: &[Vertex], indices: &[u32]) -> Self {
        Self::create(vertices, indices, true)
    }

    fn create(vertices: &[Vertex], indices: &[u32], dynamic: bool) -> Self {
        let mut vao = 0u32;
        let mut vbo = 0u32;
        let mut ebo = 0u32;

        let usage = if dynamic {
            gl::GL_DYNAMIC_DRAW
        } else {
            gl::GL_STATIC_DRAW
        };

        unsafe {
            gl::glGenVertexArrays(1, &mut vao);
            gl::glBindVertexArray(vao);

            gl::glGenBuffers(1, &mut vbo);
            gl::glBindBuffer(gl::GL_ARRAY_BUFFER, vbo);
            gl::glBufferData(
                gl::GL_ARRAY_BUFFER,
                (vertices.len() * size_of::<Vertex>()) as isize,
                vertices.as_ptr() as *const _,
                usage,
            );

            gl::glGenBuffers(1, &mut ebo);
            gl::glBindBuffer(gl::GL_ELEMENT_ARRAY_BUFFER, ebo);
            gl::glBufferData(
                gl::GL_ELEMENT_ARRAY_BUFFER,
                (indices.len() * size_of::<u32>()) as isize,
                indices.as_ptr() as *const _,
                usage,
            );

            let stride = size_of::<Vertex>() as i32;

            // 0: position (vec3, offset 0)
            gl::glEnableVertexAttribArray(0);
            gl::glVertexAttribPointer(0, 3, gl::GL_FLOAT, false, stride, 0 as *const _);

            // 1: normal (vec3, offset 12)
            gl::glEnableVertexAttribArray(1);
            gl::glVertexAttribPointer(1, 3, gl::GL_FLOAT, false, stride, 12 as *const _);

            // 2: tangent (vec3, offset 24)
            gl::glEnableVertexAttribArray(2);
            gl::glVertexAttribPointer(2, 3, gl::GL_FLOAT, false, stride, 24 as *const _);

            // 3: bitangent (vec3, offset 36)
            gl::glEnableVertexAttribArray(3);
            gl::glVertexAttribPointer(3, 3, gl::GL_FLOAT, false, stride, 36 as *const _);

            // 4: color (vec4, offset 48)
            gl::glEnableVertexAttribArray(4);
            gl::glVertexAttribPointer(4, 4, gl::GL_FLOAT, false, stride, 48 as *const _);

            // 5: uv0 (vec2, offset 64)
            gl::glEnableVertexAttribArray(5);
            gl::glVertexAttribPointer(5, 2, gl::GL_FLOAT, false, stride, 64 as *const _);

            // 6: uv1 (vec2, offset 72)
            gl::glEnableVertexAttribArray(6);
            gl::glVertexAttribPointer(6, 2, gl::GL_FLOAT, false, stride, 72 as *const _);

            // 7: bone_weights (vec4, offset 80)
            gl::glEnableVertexAttribArray(7);
            gl::glVertexAttribPointer(7, 4, gl::GL_FLOAT, false, stride, 80 as *const _);

            // 8: bone_indices (uvec4 treated as floats/indices, offset 96)
            gl::glEnableVertexAttribArray(8);
            gl::glVertexAttribPointer(8, 4, gl::GL_FLOAT, false, stride, 96 as *const _);

            gl::glBindVertexArray(0);
            gl::glBindBuffer(gl::GL_ARRAY_BUFFER, 0);
            gl::glBindBuffer(gl::GL_ELEMENT_ARRAY_BUFFER, 0);
        }

        Self {
            vao,
            vbo,
            ebo,
            index_count: indices.len(),
            vertex_count: vertices.len(),
            is_dynamic: dynamic,
        }
    }

    /// Updates existing vertex data in a dynamic mesh buffer.
    pub fn update_vertices(&mut self, vertices: &[Vertex]) {
        if vertices.len() > self.vertex_count {
            // Buffer resize needed
            unsafe {
                gl::glBindBuffer(gl::GL_ARRAY_BUFFER, self.vbo);
                gl::glBufferData(
                    gl::GL_ARRAY_BUFFER,
                    (vertices.len() * size_of::<Vertex>()) as isize,
                    vertices.as_ptr() as *const _,
                    gl::GL_DYNAMIC_DRAW,
                );
                gl::glBindBuffer(gl::GL_ARRAY_BUFFER, 0);
            }
            self.vertex_count = vertices.len();
        } else if !vertices.is_empty() {
            unsafe {
                gl::glBindBuffer(gl::GL_ARRAY_BUFFER, self.vbo);
                gl::glBufferSubData(
                    gl::GL_ARRAY_BUFFER,
                    0,
                    (vertices.len() * size_of::<Vertex>()) as isize,
                    vertices.as_ptr() as *const _,
                );
                gl::glBindBuffer(gl::GL_ARRAY_BUFFER, 0);
            }
        }
    }

    /// Updates index data in a dynamic mesh buffer.
    pub fn update_indices(&mut self, indices: &[u32]) {
        if indices.len() > self.index_count {
            unsafe {
                gl::glBindBuffer(gl::GL_ELEMENT_ARRAY_BUFFER, self.ebo);
                gl::glBufferData(
                    gl::GL_ELEMENT_ARRAY_BUFFER,
                    (indices.len() * size_of::<u32>()) as isize,
                    indices.as_ptr() as *const _,
                    gl::GL_DYNAMIC_DRAW,
                );
                gl::glBindBuffer(gl::GL_ELEMENT_ARRAY_BUFFER, 0);
            }
            self.index_count = indices.len();
        } else if !indices.is_empty() {
            unsafe {
                gl::glBindBuffer(gl::GL_ELEMENT_ARRAY_BUFFER, self.ebo);
                gl::glBufferSubData(
                    gl::GL_ELEMENT_ARRAY_BUFFER,
                    0,
                    (indices.len() * size_of::<u32>()) as isize,
                    indices.as_ptr() as *const _,
                );
                gl::glBindBuffer(gl::GL_ELEMENT_ARRAY_BUFFER, 0);
            }
            self.index_count = indices.len();
        }
    }

    /// Submits draw call to the GPU for this mesh.
    pub fn draw(&self) {
        if self.index_count == 0 || self.vao == 0 {
            return;
        }
        unsafe {
            gl::glBindVertexArray(self.vao);
            gl::glDrawElements(
                gl::GL_TRIANGLES,
                self.index_count as i32,
                gl::GL_UNSIGNED_INT,
                0 as *const _,
            );
            gl::glBindVertexArray(0);
        }
    }
}

impl Drop for GpuMesh {
    fn drop(&mut self) {
        unsafe {
            if self.vbo != 0 {
                gl::glDeleteBuffers(1, &self.vbo);
                self.vbo = 0;
            }
            if self.ebo != 0 {
                gl::glDeleteBuffers(1, &self.ebo);
                self.ebo = 0;
            }
            if self.vao != 0 {
                gl::glDeleteVertexArrays(1, &self.vao);
                self.vao = 0;
            }
        }
    }
}
