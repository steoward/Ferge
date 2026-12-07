//! Hardware Cascaded Shadow Mapping (CSM) Framebuffer.
//!
//! Generates high-resolution depth textures for directional sun lighting,
//! using hardware Percentage-Closer Filtering (PCF) and front-face culling
//! to eliminate shadow acne and peter-panning.

use ow_math::{Mat4, Vec3};
use ow_platform::gl;

/// Framebuffer Object holding a depth map for dynamic shadow casting.
#[derive(Debug)]
pub struct ShadowMapFbo {
    pub fbo: u32,
    pub depth_tex: u32,
    pub size: u32,
    pub light_space_matrix: Mat4,
}

impl ShadowMapFbo {
    /// Creates a shadow map framebuffer of dimension `size x size` (typically 2048 or 4096).
    pub fn new(size: u32) -> Result<Self, String> {
        let mut fbo = 0u32;
        let mut depth_tex = 0u32;

        unsafe {
            gl::glGenFramebuffers(1, &mut fbo);
            gl::glBindFramebuffer(gl::GL_FRAMEBUFFER, fbo);

            gl::glGenTextures(1, &mut depth_tex);
            gl::glBindTexture(gl::GL_TEXTURE_2D, depth_tex);

            gl::glTexImage2D(
                gl::GL_TEXTURE_2D,
                0,
                gl::GL_DEPTH_COMPONENT24 as i32,
                size as i32,
                size as i32,
                0,
                gl::GL_DEPTH_COMPONENT,
                gl::GL_FLOAT,
                std::ptr::null(),
            );

            gl::glTexParameteri(gl::GL_TEXTURE_2D, gl::GL_TEXTURE_MIN_FILTER, gl::GL_LINEAR as i32);
            gl::glTexParameteri(gl::GL_TEXTURE_2D, gl::GL_TEXTURE_MAG_FILTER, gl::GL_LINEAR as i32);
            gl::glTexParameteri(gl::GL_TEXTURE_2D, gl::GL_TEXTURE_WRAP_S, gl::GL_CLAMP_TO_BORDER);
            gl::glTexParameteri(gl::GL_TEXTURE_2D, gl::GL_TEXTURE_WRAP_T, gl::GL_CLAMP_TO_BORDER);

            // Hardware depth comparison for smooth PCF
            gl::glTexParameteri(gl::GL_TEXTURE_2D, gl::GL_TEXTURE_COMPARE_MODE, gl::GL_COMPARE_R_TO_TEXTURE);
            gl::glTexParameteri(gl::GL_TEXTURE_2D, gl::GL_TEXTURE_COMPARE_FUNC, gl::GL_LEQUAL as i32);

            gl::glFramebufferTexture2D(
                gl::GL_FRAMEBUFFER,
                gl::GL_DEPTH_ATTACHMENT,
                gl::GL_TEXTURE_2D,
                depth_tex,
                0,
            );

            let status = gl::glCheckFramebufferStatus(gl::GL_FRAMEBUFFER);
            gl::glBindFramebuffer(gl::GL_FRAMEBUFFER, 0);

            if status != gl::GL_FRAMEBUFFER_COMPLETE {
                return Err(format!("Shadow Framebuffer incomplete status: 0x{:04X}", status));
            }
        }

        Ok(Self {
            fbo,
            depth_tex,
            size,
            light_space_matrix: Mat4::IDENTITY,
        })
    }

    /// Computes an optimal orthographic light space matrix centered around `focus_point`.
    pub fn update_light_matrix(&mut self, sun_dir: Vec3, focus_point: Vec3, extent: f32, dist: f32) -> Mat4 {
        let norm_dir = if sun_dir.length_squared() > 1e-4 {
            sun_dir.normalize()
        } else {
            Vec3::new(0.5, 0.8, 0.3).normalize()
        };

        let light_pos = focus_point + norm_dir * dist;
        let view = Mat4::look_at(light_pos, focus_point, Vec3::UP);
        let proj = Mat4::orthographic(-extent, extent, -extent, extent, 1.0, dist * 2.5);
        let light_space = proj * view;
        self.light_space_matrix = light_space;
        light_space
    }

    /// Prepares shadow map render pass (binds FBO, sets viewport, clears depth).
    pub fn begin(&self) {
        unsafe {
            gl::glViewport(0, 0, self.size as i32, self.size as i32);
            gl::glBindFramebuffer(gl::GL_FRAMEBUFFER, self.fbo);
            gl::glClear(gl::GL_DEPTH_BUFFER_BIT);
            gl::glEnable(gl::GL_DEPTH_TEST);
            gl::glDepthFunc(gl::GL_LESS);
            // Front-face culling removes shadow acne on outward-facing surfaces
            gl::glEnable(gl::GL_CULL_FACE);
            gl::glCullFace(gl::GL_FRONT);
        }
    }

    /// Completes shadow map pass and restores normal screen viewport and backface culling.
    pub fn end(&self, screen_w: i32, screen_h: i32) {
        unsafe {
            gl::glBindFramebuffer(gl::GL_FRAMEBUFFER, 0);
            gl::glViewport(0, 0, screen_w, screen_h);
            gl::glCullFace(gl::GL_BACK);
        }
    }

    /// Binds the shadow depth texture to a given texture slot.
    pub fn bind_depth_texture(&self, slot: u32) {
        unsafe {
            gl::glActiveTexture(gl::GL_TEXTURE0 + slot);
            gl::glBindTexture(gl::GL_TEXTURE_2D, self.depth_tex);
        }
    }
}

impl Drop for ShadowMapFbo {
    fn drop(&mut self) {
        unsafe {
            if self.depth_tex != 0 {
                gl::glDeleteTextures(1, &self.depth_tex);
                self.depth_tex = 0;
            }
            if self.fbo != 0 {
                gl::glDeleteFramebuffers(1, &self.fbo);
                self.fbo = 0;
            }
        }
    }
}
