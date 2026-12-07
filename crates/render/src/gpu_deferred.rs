//! OpenGL-backed deferred rendering.
//!
//! The software pipeline in [`crate::deferred`] stays as the reference
//! implementation; this module renders the same stages on the GPU:
//!
//! ```text
//! geometry pass  -> MRT G-buffer (albedo | normal | world position) + depth
//! lighting pass  -> full-screen shader reading the G-buffer into an HDR target
//! post pass      -> tone map + gamma into the default framebuffer
//! ```
//!
//! It requires a current OpenGL context (the Prologue window or a hidden
//! benchmark window). All GL constants that the platform binding does not
//! expose are declared locally so the pipeline stays self-contained.

use ow_math::{Mat4, Vec3};
use ow_platform::gl;
use ow_platform::GlProgram;

use crate::mesh::Vertex;

// Framebuffer / texture constants (core GL 3.x values).
const GL_FRAMEBUFFER: u32 = 0x8D40;
const GL_COLOR_ATTACHMENT0: u32 = 0x8CE0;
const GL_DEPTH_ATTACHMENT: u32 = 0x8D00;
const GL_FRAMEBUFFER_COMPLETE: u32 = 0x8CD5;
const GL_DEPTH_COMPONENT: u32 = 0x1902;
const GL_DEPTH_COMPONENT24: i32 = 0x81A6;
const GL_RGBA16F: i32 = 0x881A;
const GL_FLOAT: u32 = 0x1406;
const GL_TEXTURE0: u32 = 0x84C0;

const GEOMETRY_VERTEX: &str = r#"#version 130
in vec3 in_position;
in vec3 in_normal;
in vec4 in_color;
uniform mat4 u_mvp;
uniform mat4 u_model;
out vec3 v_world;
out vec3 v_normal;
out vec4 v_color;
void main() {
    vec4 world = u_model * vec4(in_position, 1.0);
    v_world = world.xyz;
    v_normal = mat3(u_model) * in_normal;
    v_color = in_color;
    gl_Position = u_mvp * vec4(in_position, 1.0);
}
"#;

const GEOMETRY_FRAGMENT: &str = r#"#version 130
in vec3 v_world;
in vec3 v_normal;
in vec4 v_color;
void main() {
    gl_FragData[0] = vec4(v_color.rgb, 0.5);
    gl_FragData[1] = vec4(normalize(v_normal), 0.0);
    gl_FragData[2] = vec4(v_world, 1.0);
}
"#;

const QUAD_VERTEX: &str = r#"#version 130
in vec2 in_position;
out vec2 v_uv;
void main() {
    v_uv = in_position * 0.5 + 0.5;
    gl_Position = vec4(in_position, 0.0, 1.0);
}
"#;

const LIGHTING_FRAGMENT: &str = r#"#version 130
in vec2 v_uv;
uniform sampler2D u_albedo;
uniform sampler2D u_normal;
uniform sampler2D u_position;
uniform vec3 u_light_dir;
uniform vec3 u_light_color;
uniform vec3 u_eye;
out vec4 fragColor;
void main() {
    vec4 position = texture(u_position, v_uv);
    if (position.a < 0.5) {
        fragColor = vec4(0.0, 0.0, 0.0, 1.0);
        return;
    }
    vec3 albedo = texture(u_albedo, v_uv).rgb;
    vec3 normal = normalize(texture(u_normal, v_uv).xyz);
    vec3 world = position.xyz;
    vec3 l = normalize(-u_light_dir);
    float ndl = max(dot(normal, l), 0.0);
    vec3 view = normalize(u_eye - world);
    vec3 half_v = normalize(l + view);
    float spec = pow(max(dot(normal, half_v), 0.0), 32.0) * 0.25;
    vec3 color = albedo * (ndl * u_light_color) + spec * u_light_color + albedo * 0.04;
    fragColor = vec4(color, 1.0);
}
"#;

const POST_FRAGMENT: &str = r#"#version 130
in vec2 v_uv;
uniform sampler2D u_hdr;
out vec4 fragColor;
void main() {
    vec3 color = texture(u_hdr, v_uv).rgb;
    color = color / (color + vec3(1.0));
    color = pow(color, vec3(1.0 / 2.2));
    fragColor = vec4(color, 1.0);
}
"#;

/// Deferred GPU pipeline owning its framebuffers and programs.
pub struct GpuDeferred {
    width: i32,
    height: i32,
    framebuffer: u32,
    albedo: u32,
    normal: u32,
    position: u32,
    depth: u32,
    lighting_framebuffer: u32,
    lighting: u32,
    geometry: GlProgram,
    lighting_program: GlProgram,
    post: GlProgram,
    quad: [f32; 8],
}

impl GpuDeferred {
    /// Creates the pipeline. Requires a current OpenGL context.
    pub fn new(width: u32, height: u32) -> Result<Self, String> {
        let width = width.max(1) as i32;
        let height = height.max(1) as i32;
        let geometry = GlProgram::from_source(GEOMETRY_VERTEX, GEOMETRY_FRAGMENT)?;
        let lighting_program = GlProgram::from_source_with_attribs(
            QUAD_VERTEX,
            LIGHTING_FRAGMENT,
            &[(0, "in_position")],
        )?;
        let post =
            GlProgram::from_source_with_attribs(QUAD_VERTEX, POST_FRAGMENT, &[(0, "in_position")])?;

        unsafe {
            let mut framebuffer = 0u32;
            gl::glGenFramebuffers(1, &mut framebuffer);
            gl::glBindFramebuffer(GL_FRAMEBUFFER, framebuffer);
            let albedo = create_color_texture(width, height, gl::GL_RGBA as i32, gl::GL_RGBA, gl::GL_UNSIGNED_BYTE);
            let normal = create_color_texture(width, height, gl::GL_RGBA as i32, gl::GL_RGBA, gl::GL_UNSIGNED_BYTE);
            let position = create_color_texture(width, height, gl::GL_RGBA as i32, gl::GL_RGBA, gl::GL_UNSIGNED_BYTE);
            let depth = create_depth_texture(width, height);
            for (index, texture) in [albedo, normal, position].into_iter().enumerate() {
                gl::glFramebufferTexture2D(
                    GL_FRAMEBUFFER,
                    GL_COLOR_ATTACHMENT0 + index as u32,
                    gl::GL_TEXTURE_2D,
                    texture,
                    0,
                );
            }
            gl::glFramebufferTexture2D(
                GL_FRAMEBUFFER,
                GL_DEPTH_ATTACHMENT,
                gl::GL_TEXTURE_2D,
                depth,
                0,
            );
            let attachments = [GL_COLOR_ATTACHMENT0, GL_COLOR_ATTACHMENT0 + 1, GL_COLOR_ATTACHMENT0 + 2];
            gl::glDrawBuffers(3, attachments.as_ptr());
            let status = gl::glCheckFramebufferStatus(GL_FRAMEBUFFER);
            if status != GL_FRAMEBUFFER_COMPLETE {
                return Err(format!("G-buffer framebuffer incomplete ({status:#x})"));
            }

            let mut lighting_framebuffer = 0u32;
            gl::glGenFramebuffers(1, &mut lighting_framebuffer);
            gl::glBindFramebuffer(GL_FRAMEBUFFER, lighting_framebuffer);
            let lighting = create_color_texture(width, height, GL_RGBA16F, gl::GL_RGBA, GL_FLOAT);
            gl::glFramebufferTexture2D(
                GL_FRAMEBUFFER,
                GL_COLOR_ATTACHMENT0,
                gl::GL_TEXTURE_2D,
                lighting,
                0,
            );
            gl::glDrawBuffers(1, [GL_COLOR_ATTACHMENT0].as_ptr());
            let status = gl::glCheckFramebufferStatus(GL_FRAMEBUFFER);
            if status != GL_FRAMEBUFFER_COMPLETE {
                return Err(format!("lighting framebuffer incomplete ({status:#x})"));
            }
            gl::glBindFramebuffer(GL_FRAMEBUFFER, 0);

            Ok(Self {
                width,
                height,
                framebuffer,
                albedo,
                normal,
                position,
                depth,
                lighting_framebuffer,
                lighting,
                geometry,
                lighting_program,
                post,
                // Full-screen triangle strip in clip space.
                quad: [-1.0, -1.0, 1.0, -1.0, -1.0, 1.0, 1.0, 1.0],
            })
        }
    }

    pub fn width(&self) -> u32 {
        self.width as u32
    }

    pub fn height(&self) -> u32 {
        self.height as u32
    }

    /// Runs the three deferred stages for one frame.
    pub fn render(
        &self,
        objects: &[(&[Vertex], &[u32], Mat4)],
        view: &Mat4,
        projection: &Mat4,
        light_direction: Vec3,
        light_color: Vec3,
        eye: Vec3,
    ) {
        let view_projection = *projection * *view;
        unsafe {
            // -- Geometry into the G-buffer --
            gl::glBindFramebuffer(GL_FRAMEBUFFER, self.framebuffer);
            gl::glViewport(0, 0, self.width, self.height);
            gl::glEnable(gl::GL_DEPTH_TEST);
            gl::glDisable(gl::GL_BLEND);
            gl::glDisable(gl::GL_CULL_FACE);
            gl::glClearColor(0.0, 0.0, 0.0, 0.0);
            gl::glClearDepth(1.0);
            gl::glClear(gl::GL_COLOR_BUFFER_BIT | gl::GL_DEPTH_BUFFER_BIT);

            self.geometry.bind();
            for (vertices, indices, model) in objects {
                if vertices.is_empty() || indices.is_empty() {
                    continue;
                }
                let mvp = view_projection * *model;
                self.geometry.set_uniform_mat4("u_mvp", &mvp);
                self.geometry.set_uniform_mat4("u_model", model);
                bind_vertex_layout(vertices);
                gl::glDrawElements(
                    gl::GL_TRIANGLES,
                    indices.len() as i32,
                    gl::GL_UNSIGNED_INT,
                    indices.as_ptr() as *const _,
                );
            }
            disable_vertex_layout();

            // -- Lighting into the HDR target --
            gl::glBindFramebuffer(GL_FRAMEBUFFER, self.lighting_framebuffer);
            gl::glDisable(gl::GL_DEPTH_TEST);
            gl::glClearColor(0.0, 0.0, 0.0, 1.0);
            gl::glClear(gl::GL_COLOR_BUFFER_BIT);

            self.lighting_program.bind();
            bind_unit(0, self.albedo);
            bind_unit(1, self.normal);
            bind_unit(2, self.position);
            self.lighting_program.set_uniform_1i("u_albedo", 0);
            self.lighting_program.set_uniform_1i("u_normal", 1);
            self.lighting_program.set_uniform_1i("u_position", 2);
            self.lighting_program
                .set_uniform_3f("u_light_dir", light_direction.x, light_direction.y, light_direction.z);
            self.lighting_program
                .set_uniform_3f("u_light_color", light_color.x, light_color.y, light_color.z);
            self.lighting_program.set_uniform_3f("u_eye", eye.x, eye.y, eye.z);
            draw_quad(&self.quad);

            // -- Post: tone map to the default framebuffer --
            gl::glBindFramebuffer(GL_FRAMEBUFFER, 0);
            gl::glViewport(0, 0, self.width, self.height);
            gl::glClearColor(0.0, 0.0, 0.0, 1.0);
            gl::glClear(gl::GL_COLOR_BUFFER_BIT);
            self.post.bind();
            bind_unit(0, self.lighting);
            self.post.set_uniform_1i("u_hdr", 0);
            draw_quad(&self.quad);
        }
    }

    /// Blocks until the GPU is idle (used for benchmark timing).
    pub fn finish(&self) {
        unsafe { gl::glFinish() }
    }

    /// Reads one RGBA pixel from the final framebuffer.
    pub fn read_pixel(&self, x: i32, y: i32) -> [u8; 4] {
        let mut pixel = [0u8; 4];
        unsafe {
            gl::glReadPixels(
                x,
                y,
                1,
                1,
                gl::GL_RGBA,
                gl::GL_UNSIGNED_BYTE,
                pixel.as_mut_ptr() as *mut _,
            );
        }
        pixel
    }
}

impl Drop for GpuDeferred {
    fn drop(&mut self) {
        unsafe {
            for texture in [self.albedo, self.normal, self.position, self.depth, self.lighting] {
                gl::glDeleteTextures(1, &texture);
            }
            gl::glDeleteFramebuffers(1, &self.framebuffer);
            gl::glDeleteFramebuffers(1, &self.lighting_framebuffer);
        }
    }
}

fn create_color_texture(
    width: i32,
    height: i32,
    internal_format: i32,
    format: u32,
    type_: u32,
) -> u32 {
    unsafe {
        let mut texture = 0u32;
        gl::glGenTextures(1, &mut texture);
        gl::glBindTexture(gl::GL_TEXTURE_2D, texture);
        gl::glTexParameteri(gl::GL_TEXTURE_2D, gl::GL_TEXTURE_MIN_FILTER, gl::GL_NEAREST as i32);
        gl::glTexParameteri(gl::GL_TEXTURE_2D, gl::GL_TEXTURE_MAG_FILTER, gl::GL_NEAREST as i32);
        gl::glTexParameteri(gl::GL_TEXTURE_2D, gl::GL_TEXTURE_WRAP_S, gl::GL_CLAMP_TO_EDGE as i32);
        gl::glTexParameteri(gl::GL_TEXTURE_2D, gl::GL_TEXTURE_WRAP_T, gl::GL_CLAMP_TO_EDGE as i32);
        gl::glTexImage2D(
            gl::GL_TEXTURE_2D,
            0,
            internal_format,
            width,
            height,
            0,
            format,
            type_,
            std::ptr::null(),
        );
        texture
    }
}

fn create_depth_texture(width: i32, height: i32) -> u32 {
    unsafe {
        let mut texture = 0u32;
        gl::glGenTextures(1, &mut texture);
        gl::glBindTexture(gl::GL_TEXTURE_2D, texture);
        gl::glTexParameteri(gl::GL_TEXTURE_2D, gl::GL_TEXTURE_MIN_FILTER, gl::GL_NEAREST as i32);
        gl::glTexParameteri(gl::GL_TEXTURE_2D, gl::GL_TEXTURE_MAG_FILTER, gl::GL_NEAREST as i32);
        gl::glTexParameteri(gl::GL_TEXTURE_2D, gl::GL_TEXTURE_WRAP_S, gl::GL_CLAMP_TO_EDGE as i32);
        gl::glTexParameteri(gl::GL_TEXTURE_2D, gl::GL_TEXTURE_WRAP_T, gl::GL_CLAMP_TO_EDGE as i32);
        gl::glTexImage2D(
            gl::GL_TEXTURE_2D,
            0,
            GL_DEPTH_COMPONENT24,
            width,
            height,
            0,
            GL_DEPTH_COMPONENT,
            gl::GL_UNSIGNED_INT,
            std::ptr::null(),
        );
        texture
    }
}

unsafe fn bind_unit(unit: u32, texture: u32) {
    gl::glActiveTexture(GL_TEXTURE0 + unit);
    gl::glBindTexture(gl::GL_TEXTURE_2D, texture);
}

/// Matches the engine's interleaved `Vertex`: position 0, normal 12,
/// colour 48, uv 64.
unsafe fn bind_vertex_layout(vertices: &[Vertex]) {
    let stride = std::mem::size_of::<Vertex>() as i32;
    let base = vertices.as_ptr() as *const u8;
    gl::glEnableVertexAttribArray(0);
    gl::glEnableVertexAttribArray(1);
    gl::glEnableVertexAttribArray(2);
    gl::glVertexAttribPointer(0, 3, gl::GL_FLOAT, false, stride, base as *const _);
    gl::glVertexAttribPointer(1, 3, gl::GL_FLOAT, false, stride, base.add(12) as *const _);
    gl::glVertexAttribPointer(2, 4, gl::GL_FLOAT, false, stride, base.add(48) as *const _);
}

unsafe fn disable_vertex_layout() {
    gl::glDisableVertexAttribArray(2);
    gl::glDisableVertexAttribArray(1);
    gl::glDisableVertexAttribArray(0);
}

unsafe fn draw_quad(quad: &[f32; 8]) {
    gl::glEnableVertexAttribArray(0);
    gl::glVertexAttribPointer(
        0,
        2,
        gl::GL_FLOAT,
        false,
        0,
        quad.as_ptr() as *const _,
    );
    gl::glDrawArrays(gl::GL_TRIANGLE_STRIP, 0, 4);
    gl::glDisableVertexAttribArray(0);
}
