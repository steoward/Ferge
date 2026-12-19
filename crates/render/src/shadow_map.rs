//! Hardware Cascaded Shadow Mapping (CSM) Framebuffer.
//!
//! Generates high-resolution depth textures for directional sun lighting,
//! using hardware Percentage-Closer Filtering (PCF) and front-face culling
//! to eliminate shadow acne and peter-panning.
//!
//! # Cascade API
//!
//! The CPU-side cascade math lives in this module and is independent of any
//! graphics API, so it can be unit-tested without a GL context:
//!
//! - [`compute_cascade_splits`] builds the practical split scheme
//!   (uniform/logarithmic blend) for a camera range.
//! - [`fit_cascades`] turns a camera ([`CascadeParams`]) into one
//!   [`Cascade`] per split, each carrying a texel-snapped light-space
//!   orthographic view-projection. [`fit_cascades_orthographic`] does the same
//!   for the rectangular slices of an orthographic camera.
//! - [`frustum_slice_corners`] and [`frustum_slice_corners_orthographic`]
//!   expose the eight corners of a perspective or orthographic frustum slice.
//!
//! Render passes consume the result through [`Cascade::view_projection`],
//! [`Cascade::split_far`] and [`Cascade::texel_world`]. See the `ShadowPass`
//! documentation in `pass.rs` for the wiring the deferred and GPU passes
//! must provide.
//!
//! # Cascade selection (CSM-9, by design)
//!
//! [`select_cascade`] hard-selects exactly one cascade per receiver: there is
//! no cross-cascade blend band, on purpose. Blending would have to sample two
//! depth maps and mix them by view-depth in both the software lighting pass and
//! the GLSL lighting program, and the softened penumbra it buys is small next
//! to the cost of a second depth fetch per pixel on every receiver. The seam
//! is therefore an accepted, documented artefact: across a split the PCF
//! kernel's world width and the per-cascade bias step by the inter-cascade
//! texel ratio, so penumbra softness changes abruptly along the split
//! distance. Callers that need a seam-free look should use fewer, larger
//! cascades or a single map.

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

// ---------------------------------------------------------------------------
// Cascade math
// ---------------------------------------------------------------------------

/// Default weight between the uniform and logarithmic split schemes.
pub const DEFAULT_SPLIT_LAMBDA: f32 = 0.75;

/// Smallest viewport aspect ratio accepted by the slice-corner math.
const MIN_ASPECT: f32 = 1.0e-3;
/// Largest viewport aspect ratio accepted by the slice-corner math.
///
/// A finite but absurd aspect (e.g. `f32::MAX`) would overflow the corner
/// coordinates into infinities, whose means are NaN; clamping keeps the
/// fitted matrices finite for any input.
const MAX_ASPECT: f32 = 1.0e4;
/// Largest half extent of one frustum-slice corner, in world units.
const MAX_SLICE_EXTENT: f32 = 1.0e30;
/// Largest light-space depth magnitude used when fitting a cascade's ortho
/// depth range.
///
/// A corner's view-space depth is a unit-row combination of its three
/// coordinate-clamped components plus the light eye offset (a few slice
/// extents), so it legitimately reaches tens of [`MAX_SLICE_EXTENT`] for
/// in-domain input. Clamping at the slice extent itself would cut the depth
/// range short of a corner; this bound leaves headroom while keeping
/// `near + far` far below f32 overflow.
const MAX_DEPTH_EXTENT: f32 = 32.0 * MAX_SLICE_EXTENT;

/// Hard upper bound on cascades accepted by the split and fitting math.
///
/// The GPU path uploads at most 8 layers and the software frame keeps at most
/// 8 maps, so larger requests are clamped before any allocation.
pub const MAX_CASCADES: u32 = 8;

/// Clamps a requested cascade count to [`MAX_CASCADES`], warning when the
/// request is truncated.
///
/// Construction sites (`ShadowPass`, the deferred frame) use this so an
/// oversized request is reported instead of silently producing a scheme whose
/// far cascades are dropped later.
pub fn capped_cascade_count(cascade_count: u32) -> u32 {
    if cascade_count > MAX_CASCADES {
        eprintln!(
            "ow-render: {cascade_count} shadow cascades requested, capped at {MAX_CASCADES}"
        );
        MAX_CASCADES
    } else {
        cascade_count
    }
}

/// Tuning for [`fit_cascades`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CascadeConfig {
    /// Number of cascades. `0` produces an empty cascade list; values above
    /// [`MAX_CASCADES`] are clamped.
    pub cascade_count: u32,
    /// Practical split weight: `0` is uniform, `1` is logarithmic.
    pub split_lambda: f32,
    /// Resolution of one cascade's square shadow map, in texels.
    pub shadow_map_size: u32,
    /// Extra world-space padding on both ends of each cascade's depth range.
    pub depth_padding: f32,
    /// Snap the light-space origin to whole texels to suppress shimmer.
    pub stabilize: bool,
}

impl Default for CascadeConfig {
    fn default() -> Self {
        Self {
            cascade_count: 3,
            split_lambda: DEFAULT_SPLIT_LAMBDA,
            shadow_map_size: 2048,
            depth_padding: 1.0,
            stabilize: true,
        }
    }
}

/// Camera description used to fit cascades.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CascadeParams {
    /// Camera world-to-view matrix (`Mat4::look_at` convention).
    pub view: Mat4,
    /// Vertical field of view, in radians.
    pub fov_y: f32,
    /// Viewport width divided by height.
    pub aspect: f32,
    /// Camera near plane distance.
    pub near: f32,
    /// Camera far plane distance.
    pub far: f32,
    /// Direction the sunlight travels, from the sun towards the scene.
    pub light_direction: Vec3,
    /// Optional world-space AABB `(min, max)` of the casters.
    ///
    /// A cascade grows its depth range towards any caster in these bounds that
    /// can reach its receiver slice (see [`fit_cascades`]); the bounds never
    /// shrink or widen the receiver slice itself.
    pub scene_bounds: Option<(Vec3, Vec3)>,
}

impl CascadeParams {
    /// Builds parameters from the camera's current matrices and viewport.
    ///
    /// The parameters alone cannot describe an orthographic camera: its
    /// `fov_y` is zero, which [`fit_cascades`] reads as a needle cone. Use
    /// [`fit_cascades_orthographic`] with the camera's `ortho_*` bounds for
    /// those (as `ShadowPass::update_from_camera` does).
    pub fn from_camera(camera: &crate::camera::Camera, light_direction: Vec3) -> Self {
        Self {
            view: camera.view_matrix,
            fov_y: camera.fov_y,
            aspect: camera.viewport.aspect_ratio(),
            near: camera.near,
            far: camera.far,
            light_direction,
            scene_bounds: None,
        }
    }
}

/// One fitted cascade of a cascaded shadow map.
///
/// `view_projection` is the matrix a shadow pass uses to render casters and a
/// lighting shader uses to project receivers; the remaining fields describe
/// the volume for culling and debugging.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Cascade {
    /// Cascade index, `0` being the closest to the camera.
    pub index: u32,
    /// Camera-space distance where this cascade starts.
    pub split_near: f32,
    /// Camera-space distance where this cascade ends.
    pub split_far: f32,
    /// World-space center of the fitted volume (after texel snapping).
    pub center: Vec3,
    /// Half-size of the square light-space ortho volume, in world units.
    pub radius: f32,
    /// Orthographic near distance, measured from the light.
    pub near: f32,
    /// Orthographic far distance, measured from the light.
    pub far: f32,
    /// Light world-to-view matrix.
    pub view: Mat4,
    /// Light orthographic projection matrix.
    pub projection: Mat4,
    /// `projection * view`, ready for the shadow vertex shader.
    pub view_projection: Mat4,
    /// World units covered by one shadow texel.
    pub texel_world: f32,
}

/// Practical split scheme: `lambda` blends the logarithmic and uniform
/// distributions.
///
/// Returns `cascade_count + 1` boundaries. The first is exactly `near`, the
/// last exactly `far`, and the sequence is monotonically non-decreasing (all
/// equal when `near == far`). Interior boundaries are rounded to `1e-4` of the
/// range so a slowly changing far plane does not reshuffle cascades every
/// frame. Invalid input is sanitized: non-finite distances become `0`, a far
/// plane below the near plane is raised to it, an out-of-range `lambda` falls
/// back to [`DEFAULT_SPLIT_LAMBDA`], and counts above [`MAX_CASCADES`] are
/// clamped.
pub fn compute_cascade_splits(
    near: f32,
    far: f32,
    cascade_count: u32,
    lambda: f32,
) -> Vec<f32> {
    let cascade_count = cascade_count.min(MAX_CASCADES);
    if cascade_count == 0 {
        return Vec::new();
    }

    let near = (if near.is_finite() { near.max(0.0) } else { 0.0 }) as f64;
    let far = (if far.is_finite() {
        far.max(near as f32)
    } else {
        near as f32
    }) as f64;
    let lambda = (if lambda.is_finite() {
        lambda.clamp(0.0, 1.0)
    } else {
        DEFAULT_SPLIT_LAMBDA
    }) as f64;
    let count = cascade_count as usize;
    let range = far - near;
    let quantum = range * 1.0e-4;

    let mut splits = Vec::with_capacity(count + 1);
    splits.push(near as f32);
    for index in 1..count {
        let t = index as f64 / count as f64;
        let uniform = near + range * t;
        let logarithmic = if near > 0.0 {
            near * (far / near).powf(t)
        } else {
            uniform
        };
        let mut distance = lambda * logarithmic + (1.0 - lambda) * uniform;
        if quantum > 0.0 {
            distance = (distance / quantum).round() * quantum;
        }
        // Keep the sequence ordered even after f32 rounding or when a
        // quantized split lands on its predecessor.
        let previous = splits[index - 1] as f64;
        if distance <= previous && range > 0.0 {
            distance = previous + quantum.max(f64::EPSILON * far.max(1.0));
        }
        splits.push(distance.min(far) as f32);
    }
    splits.push(far as f32);
    splits
}

/// Returns the eight world-space corners of the camera frustum slice between
/// `slice_near` and `slice_far`: four on the near plane, then four on the far
/// plane, each ordered `(-x,-y)`, `(+x,-y)`, `(+x,+y)`, `(-x,+y)`.
///
/// `view` is the camera world-to-view matrix; a non-invertible view falls back
/// to identity. Non-finite or out-of-range lens parameters are clamped.
pub fn frustum_slice_corners(
    view: &Mat4,
    fov_y: f32,
    aspect: f32,
    slice_near: f32,
    slice_far: f32,
) -> [Vec3; 8] {
    let inverse_view = view.inverse().unwrap_or(Mat4::IDENTITY);
    let fov = if fov_y.is_finite() {
        fov_y.clamp(1.0e-3, std::f32::consts::PI - 1.0e-3)
    } else {
        std::f32::consts::FRAC_PI_3
    };
    let near = if slice_near.is_finite() { slice_near.max(0.0) } else { 0.0 };
    let far = if slice_far.is_finite() { slice_far.max(near) } else { near };
    slice_corners(&inverse_view, fov, aspect, near, far)
}

/// Returns the eight world-space corners of an orthographic camera's frustum
/// slice between `slice_near` and `slice_far`.
///
/// `bounds` is the camera's `(left, right, bottom, top)` orthographic box. The
/// corners are ordered like [`frustum_slice_corners`]'s. Non-finite or
/// inverted bounds are reordered and clamped, and the aspect ratio is not
/// used: an orthographic slice is a rectangular prism, not a cone.
pub fn frustum_slice_corners_orthographic(
    view: &Mat4,
    bounds: (f32, f32, f32, f32),
    slice_near: f32,
    slice_far: f32,
) -> [Vec3; 8] {
    let inverse_view = view.inverse().unwrap_or(Mat4::IDENTITY);
    let near = if slice_near.is_finite() { slice_near.max(0.0) } else { 0.0 };
    let far = if slice_far.is_finite() { slice_far.max(near) } else { near };
    let (left, right, bottom, top) = sanitized_ortho_bounds(bounds);
    let mut corners = [Vec3::ZERO; 8];
    for (plane, distance) in [near, far].into_iter().enumerate() {
        let base = plane * 4;
        for (index, (x, y)) in [
            (left, bottom),
            (right, bottom),
            (right, top),
            (left, top),
        ]
        .into_iter()
        .enumerate()
        {
            let corner = inverse_view.transform_point(Vec3::new(x, y, -distance));
            // A huge inverse-view translation can overflow even the bounded
            // input coordinates; clamp so the documented finiteness holds.
            corners[base + index] = Vec3::new(
                bounded_extent(corner.x),
                bounded_extent(corner.y),
                bounded_extent(corner.z),
            );
        }
    }
    corners
}

/// Perspective slice corners.
///
/// The aspect ratio is clamped into `MIN_ASPECT..=MAX_ASPECT` and every
/// coordinate is clamped to a finite magnitude before transformation, so no
/// input can produce a non-finite corner.
fn slice_corners(
    inverse_view: &Mat4,
    fov: f32,
    aspect: f32,
    near: f32,
    far: f32,
) -> [Vec3; 8] {
    let tan_half = (fov * 0.5).tan();
    let aspect = if aspect.is_finite() && aspect > 0.0 {
        aspect.clamp(MIN_ASPECT, MAX_ASPECT)
    } else {
        1.0
    };
    let mut corners = [Vec3::ZERO; 8];
    for (plane, distance) in [near, far].into_iter().enumerate() {
        let half_height = bounded_extent(distance * tan_half);
        let half_width = bounded_extent(half_height * aspect);
        let base = plane * 4;
        for (index, (sx, sy)) in [(-1.0, -1.0), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)]
            .into_iter()
            .enumerate()
        {
            let corner = inverse_view.transform_point(Vec3::new(
                sx * half_width,
                sy * half_height,
                -distance,
            ));
            corners[base + index] = Vec3::new(
                bounded_extent(corner.x),
                bounded_extent(corner.y),
                bounded_extent(corner.z),
            );
        }
    }
    corners
}

/// Clamps a coordinate magnitude into `[-MAX_SLICE_EXTENT, MAX_SLICE_EXTENT]`,
/// mapping non-finite values to the bound's sign (or zero).
fn bounded_extent(value: f32) -> f32 {
    if value.is_nan() {
        0.0
    } else {
        value.clamp(-MAX_SLICE_EXTENT, MAX_SLICE_EXTENT)
    }
}

/// Clamps a light-space depth magnitude into
/// `[-MAX_DEPTH_EXTENT, MAX_DEPTH_EXTENT]`, mapping non-finite values to the
/// bound's sign (or zero).
fn bounded_depth(value: f32) -> f32 {
    if value.is_nan() {
        0.0
    } else {
        value.clamp(-MAX_DEPTH_EXTENT, MAX_DEPTH_EXTENT)
    }
}

/// Orders and clamps an orthographic `(left, right, bottom, top)` box.
fn sanitized_ortho_bounds(bounds: (f32, f32, f32, f32)) -> (f32, f32, f32, f32) {
    let sanitize = |low: f32, high: f32| {
        let (low, high) = if low.is_finite() && high.is_finite() {
            (low.min(high), low.max(high))
        } else if low.is_finite() {
            (low, low + 1.0)
        } else if high.is_finite() {
            (high - 1.0, high)
        } else {
            (-1.0, 1.0)
        };
        (
            low.clamp(-MAX_SLICE_EXTENT, MAX_SLICE_EXTENT),
            high.clamp(-MAX_SLICE_EXTENT, MAX_SLICE_EXTENT),
        )
    };
    let (left, right) = sanitize(bounds.0, bounds.1);
    let (bottom, top) = sanitize(bounds.2, bounds.3);
    (left, right, bottom, top)
}

/// Fits one light-space orthographic volume per cascade.
///
/// For every split the frustum slice is bounded by a sphere (stable under
/// camera motion), the sphere center is snapped to the shadow texel grid, and
/// the depth range covers the slice plus any `scene_bounds` caster that can
/// actually shadow it. Along the light direction the map is a pure
/// orthographic projection, so a caster's shadow lands at its own light-space
/// x/y and only reaches receivers farther from the light than the caster: a
/// caster whose x/y misses the slice, or that lies entirely behind it, can
/// never darken a receiver and is ignored. `scene_bounds` therefore never
/// widens the lateral box (the slice sphere already covers every caster that
/// can reach the slice) and never shrinks the receiver slice itself.
///
/// The resulting [`Cascade::view_projection`] matrices can be uploaded
/// directly to per-cascade shadow uniforms. Counts above [`MAX_CASCADES`] are
/// clamped.
pub fn fit_cascades(params: &CascadeParams, config: &CascadeConfig) -> Vec<Cascade> {
    fit_cascades_with(params, config, &|near, far| {
        frustum_slice_corners(&params.view, params.fov_y, params.aspect, near, far)
    })
}

/// Fits one light-space orthographic volume per cascade for an **orthographic**
/// camera.
///
/// `bounds` is the camera's `(left, right, bottom, top)` box; the slices are
/// rectangular prisms between consecutive splits of the camera near..far range.
/// Everything else (texel snapping, caster-inclusive depth range, enclosure)
/// matches [`fit_cascades`], which must not be used for orthographic cameras:
/// it builds a perspective cone from `fov_y`, and an orthographic camera
/// stores `fov_y = 0`, which the cone clamps to a 0.001 rad needle.
pub fn fit_cascades_orthographic(
    params: &CascadeParams,
    config: &CascadeConfig,
    bounds: (f32, f32, f32, f32),
) -> Vec<Cascade> {
    fit_cascades_with(params, config, &|near, far| {
        frustum_slice_corners_orthographic(&params.view, bounds, near, far)
    })
}

fn fit_cascades_with(
    params: &CascadeParams,
    config: &CascadeConfig,
    slice: &dyn Fn(f32, f32) -> [Vec3; 8],
) -> Vec<Cascade> {
    let cascade_count = config.cascade_count.min(MAX_CASCADES);
    if cascade_count == 0 {
        return Vec::new();
    }

    let map_size = config.shadow_map_size.max(1) as f32;
    let direction = sanitized_light_direction(params.light_direction);
    let up = light_up(direction);
    let splits = compute_cascade_splits(
        params.near,
        params.far,
        cascade_count,
        config.split_lambda,
    );
    let scene_bounds = valid_scene_bounds(params.scene_bounds);
    let caster_corners = scene_bounds.map(|(min, max)| aabb_corners(min, max));
    // Fixed-orientation basis. Its translation along the light direction does
    // not affect the x/y light-space coordinates that get snapped.
    let base_view = Mat4::look_at(-direction, Vec3::ZERO, up);
    let base_view_inverse = base_view.inverse().unwrap_or(Mat4::IDENTITY);

    let mut cascades = Vec::with_capacity(cascade_count as usize);
    for index in 0..cascade_count as usize {
        let split_near = splits[index];
        let split_far = splits[index + 1];
        let corners = slice(split_near, split_far);
        let (sphere_center, slice_radius) = bounding_sphere(&corners);
        let slice_radius = slice_radius.max(1.0e-3);
        let (slice_light_min, slice_light_max) = light_space_bounds(&base_view, &corners);

        // A directional caster's shadow lands at its own light-space x/y, and
        // it can only darken receivers that are farther from the light than it
        // is, so only casters overlapping the slice in x/y and not entirely
        // behind it can affect the slice. The lateral box stays the slice's
        // sphere: the overlapping part of a reaching caster is already inside
        // the slice's own light-space bounds, and widening the box for the
        // rest would only trade cascade resolution for margin (the old
        // behaviour, reviewed and measured below). Casters that do reach the
        // slice still grow the depth range towards the sun so the light eye
        // can be placed beyond them.
        let mut caster_sun_distance = 0.0f32;
        let mut caster_reaches_slice = false;
        if let Some(caster_corners) = &caster_corners {
            let (caster_min, caster_max) = light_space_bounds(&base_view, caster_corners);
            // One slice texel of slack: the PCF kernel and the receiver normal
            // offset both reach a little past the receiver itself.
            let slack = 2.0 * slice_radius / map_size;
            let overlaps_xy = caster_min.x <= slice_light_max.x + slack
                && caster_max.x >= slice_light_min.x - slack
                && caster_min.y <= slice_light_max.y + slack
                && caster_max.y >= slice_light_min.y - slack;
            // Light-space z grows towards the light, so a caster entirely
            // behind the slice's farthest receiver shadows nothing in it.
            let towards_light = caster_max.z >= slice_light_min.z - slack;
            caster_reaches_slice = overlaps_xy && towards_light;
            if caster_reaches_slice {
                for corner in caster_corners {
                    caster_sun_distance = caster_sun_distance
                        .max(bounded_extent((*corner - sphere_center).dot(&(-direction))));
                }
            }
        }
        // Enlarge by half a texel so snapping the center can never push a
        // covered corner outside the ortho box.
        let radius = if config.stabilize && map_size > 1.0 {
            slice_radius / (1.0 - 1.0 / map_size)
        } else {
            slice_radius
        };
        let texel = 2.0 * radius / map_size;

        let light_center = base_view.transform_point(sphere_center);
        let mut snap_offset = Vec3::ZERO;
        // With a 1-texel map the snap step equals the whole box width, so
        // snapping could push a covered corner a full radius outside the
        // ortho box (the half-texel enlargement is skipped there too).
        if config.stabilize && map_size > 1.0 && texel.is_finite() && texel > 0.0 {
            // Snap in f64 and accept an axis only when the f32 result stays
            // within half a texel of the original. At huge light-space
            // coordinates one f32 ulp exceeds the texel, so the quotient and
            // product round far past the half-texel shift the enclosure proof
            // covers; keeping the unsnapped coordinate is exact by comparison.
            let snap = |value: f32| -> f32 {
                let step = texel as f64;
                let snapped = ((value as f64 / step).round() * step) as f32;
                if snapped.is_finite() && (snapped as f64 - value as f64).abs() <= step * 0.5 {
                    snapped
                } else {
                    value
                }
            };
            let snapped_x = snap(light_center.x);
            let snapped_y = snap(light_center.y);
            snap_offset = Vec3::new(snapped_x - light_center.x, snapped_y - light_center.y, 0.0);
        }
        // Apply the snap as a light-space *delta* rotated back into world
        // space. Round-tripping the absolute center through the light basis
        // would quantize it to the ulp of its world magnitude (a millionth of
        // a huge coordinate can be larger than the whole cascade), while the
        // delta is at most one texel and keeps the center exact when no snap
        // applies. The final center must still be able to *carry* that delta:
        // when the world ulp is itself a sizeable fraction of a texel the sum
        // rounds past half a texel, and keeping the unsnapped center is the
        // only way to honour the enclosure proof.
        let snapped_center = sphere_center + base_view_inverse.transform_vector(snap_offset);
        let center = if snap_offset == Vec3::ZERO {
            sphere_center
        } else {
            let before = base_view.transform_point(sphere_center);
            let after = base_view.transform_point(snapped_center);
            if (after.x - before.x).abs() <= texel * 0.5 && (after.y - before.y).abs() <= texel * 0.5
            {
                snapped_center
            } else {
                sphere_center
            }
        };

        let eye_distance = bounded_extent(split_far).max(0.0)
            + slice_radius * 2.0
            + 1.0
            + caster_sun_distance.max(0.0);
        // Build the view from the same basis rows the snap used, with the
        // lateral translation anchored at the volume centre. `look_at` would
        // compute `-row * eye`, and when a caster pushes the eye a scene AABB
        // away from a tiny cascade those two ~huge f32 terms cancel: the
        // residual is the basis's orthogonality error times the eye distance,
        // which can exceed the whole cascade. In exact arithmetic
        // `row * (p - eye) == row * (p - center)` for the lateral rows because
        // the eye lies on the light ray through the centre, so anchoring is
        // the same matrix without the cancellation.
        let mut view = base_view;
        let translate = |row: usize, extra: f64| -> f32 {
            let value = view.m[row] as f64 * center.x as f64
                + view.m[4 + row] as f64 * center.y as f64
                + view.m[8 + row] as f64 * center.z as f64
                + extra;
            (-value).clamp(-(f32::MAX as f64), f32::MAX as f64) as f32
        };
        let (translation_x, translation_y, translation_z) = (
            translate(0, 0.0),
            translate(1, 0.0),
            // The depth row keeps the eye offset: it is what puts the slice
            // in front of the near plane.
            translate(2, eye_distance as f64),
        );
        view.m[12] = translation_x;
        view.m[13] = translation_y;
        view.m[14] = translation_z;

        let mut z_min = f32::INFINITY;
        let mut z_max = f32::NEG_INFINITY;
        for corner in corners {
            let z = view.transform_point(corner).z;
            z_min = z_min.min(z);
            z_max = z_max.max(z);
        }
        // Only casters between the light and the slice can shadow it, so grow
        // the depth range towards the light (the z_max side) and never past
        // the receiver slice on the far side. `flatten` yields no corner when
        // the caster cannot reach this slice.
        if caster_reaches_slice {
            for corner in caster_corners.iter().flatten() {
                let z = view.transform_point(*corner).z;
                z_max = z_max.max(z);
            }
        }

        // Bound every intermediate to a finite magnitude: a camera or caster
        // at the f32 limit otherwise overflows the sums below into `inf`,
        // whose symmetric orthographic projection is `NaN`.
        let z_min = bounded_depth(z_min);
        let z_max = bounded_depth(z_max);

        let padding = bounded_extent(config.depth_padding).max(0.0);
        let mut near = (-z_max - padding).max(1.0e-4);
        let mut far = -z_min + padding;
        if !near.is_finite() {
            near = 0.1;
        }
        if !far.is_finite() || far <= near {
            far = near + bounded_extent(split_far - split_near).abs().max(1.0e-3);
            if !far.is_finite() {
                far = f32::MAX;
            }
            if far <= near {
                // `near + span` rounded back onto `near`: take the next
                // representable value so the projection cannot divide by 0.
                far = f32::from_bits(near.to_bits().saturating_add(1));
            }
        }

        let projection = Mat4::orthographic(-radius, radius, -radius, radius, near, far);
        let view_projection = projection * view;
        // The module's promise is a usable matrix for *any* input, not merely
        // a finite one: every published fitted cascade is checked where it is
        // produced, so a regression in the clamps above fails loudly in debug
        // builds and the release tests below instead of silently sampling a
        // black shadow map (CSM-11).
        debug_assert!(
            view_projection.m.iter().all(|value| value.is_finite()),
            "cascade {index}: non-finite view-projection from radius {radius}, depth {near}..{far}"
        );
        debug_assert!(
            radius.is_finite() && radius > 0.0 && texel.is_finite() && texel > 0.0,
            "cascade {index}: degenerate volume radius {radius}, texel {texel}"
        );
        cascades.push(Cascade {
            index: index as u32,
            split_near,
            split_far,
            center,
            radius,
            near,
            far,
            view,
            projection,
            view_projection,
            texel_world: texel,
        });
    }
    cascades
}

/// Picks the cascade whose `[split_near, split_far)` contains `view_depth`.
///
/// Distances before the first split select cascade `0`; distances at or past
/// the last split select the final cascade. An empty slice returns `None`.
///
/// The selection is hard: one cascade per receiver and no blend band, so the
/// penumbra and bias step across a split (see the module-level "Cascade
/// selection" note, CSM-9).
///
/// The choice is the upper bound over `split_far` (the count of boundaries at
/// or below `view_depth`, clamped to the last cascade), exactly like the GPU
/// helper `select_cascade_layer`; the lighting shader agrees for the monotonic
/// splits the fit produces. For those splits this is also the walk over
/// `split_near`; for hand-built non-monotonic input it stays consistent with
/// the GPU helper instead of breaking at the first boundary.
pub fn select_cascade(cascades: &[Cascade], view_depth: f32) -> Option<&Cascade> {
    if cascades.is_empty() {
        return None;
    }
    // Counting (not an early break) keeps this identical to the GPU helper
    // even for hand-built non-monotonic boundaries; the count is at most
    // MAX_CASCADES.
    let index = cascades
        .iter()
        .filter(|cascade| view_depth >= cascade.split_far)
        .count()
        .min(cascades.len() - 1);
    Some(&cascades[index])
}

fn sanitized_light_direction(direction: Vec3) -> Vec3 {
    if direction.length_squared() > 1.0e-8 {
        direction.normalize()
    } else {
        Vec3::new(0.5, 0.8, 0.3).normalize()
    }
}

fn light_up(direction: Vec3) -> Vec3 {
    if direction.dot(&Vec3::UP).abs() > 0.99 {
        Vec3::FORWARD
    } else {
        Vec3::UP
    }
}

fn bounding_sphere(points: &[Vec3]) -> (Vec3, f32) {
    if points.is_empty() {
        return (Vec3::ZERO, 0.0);
    }
    // f64 accumulation: eight corners at the slice-extent clamp would already
    // overflow a naive f32 sum, and a non-finite centre poisons every
    // downstream matrix.
    let mut center = [0.0f64; 3];
    for point in points {
        center[0] += point.x as f64;
        center[1] += point.y as f64;
        center[2] += point.z as f64;
    }
    let count = points.len() as f64;
    // A corner at the f32 limit can put the mean or a corner distance out of
    // f32 range; clamp both so the fitted volume stays finite.
    let center = Vec3::new(
        bounded_extent((center[0] / count) as f32),
        bounded_extent((center[1] / count) as f32),
        bounded_extent((center[2] / count) as f32),
    );
    let mut radius: f64 = 0.0;
    for point in points {
        // Differences in f64: two opposite f32-range points overflow f32.
        let dx = point.x as f64 - center.x as f64;
        let dy = point.y as f64 - center.y as f64;
        let dz = point.z as f64 - center.z as f64;
        radius = radius.max(dx.hypot(dy).hypot(dz));
    }
    // Every corner coordinate is already clamped to `MAX_SLICE_EXTENT`, so the
    // true radius is at most `2 * sqrt(3) * MAX_SLICE_EXTENT` and always fits
    // an f32. Clamping at that corner-spread bound keeps the volume finite
    // without ever cutting the sphere short of a corner (a clamp at the slice
    // extent itself under-covered diagonal corners and broke enclosure).
    let clamp = 4.0 * MAX_SLICE_EXTENT as f64;
    (center, radius.min(clamp) as f32)
}

fn valid_scene_bounds(bounds: Option<(Vec3, Vec3)>) -> Option<(Vec3, Vec3)> {
    let (min, max) = bounds?;
    let finite = |v: Vec3| v.x.is_finite() && v.y.is_finite() && v.z.is_finite();
    if finite(min) && finite(max) && min.x <= max.x && min.y <= max.y && min.z <= max.z {
        Some((min, max))
    } else {
        None
    }
}

/// Axis-aligned light-space bounds of `corners` in the fixed cascade basis.
///
/// This is the basis texel snapping works in: its orientation is the light's,
/// so x/y are the coordinates the shadow map projects along and z grows
/// towards the light. Every per-cascade view shares that orientation and
/// differs only by a translation, so comparing a caster's bounds against a
/// slice's bounds here decides reachability exactly, whatever the eye offset.
fn light_space_bounds(base_view: &Mat4, corners: &[Vec3; 8]) -> (Vec3, Vec3) {
    let mut min = Vec3::new(f32::INFINITY, f32::INFINITY, f32::INFINITY);
    let mut max = Vec3::new(f32::NEG_INFINITY, f32::NEG_INFINITY, f32::NEG_INFINITY);
    for corner in corners {
        let p = base_view.transform_point(*corner);
        min = Vec3::new(min.x.min(p.x), min.y.min(p.y), min.z.min(p.z));
        max = Vec3::new(max.x.max(p.x), max.y.max(p.y), max.z.max(p.z));
    }
    (min, max)
}

fn aabb_corners(min: Vec3, max: Vec3) -> [Vec3; 8] {
    [
        Vec3::new(min.x, min.y, min.z),
        Vec3::new(max.x, min.y, min.z),
        Vec3::new(max.x, max.y, min.z),
        Vec3::new(min.x, max.y, min.z),
        Vec3::new(min.x, min.y, max.z),
        Vec3::new(max.x, min.y, max.z),
        Vec3::new(max.x, max.y, max.z),
        Vec3::new(min.x, max.y, max.z),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use ow_math::Vec4;

    const FOV: f32 = std::f32::consts::FRAC_PI_3;
    const ASPECT: f32 = 16.0 / 9.0;

    fn view_at(position: Vec3, target: Vec3) -> Mat4 {
        Mat4::look_at(position, target, Vec3::UP)
    }

    fn fit(
        view: Mat4,
        near: f32,
        far: f32,
        light: Vec3,
        bounds: Option<(Vec3, Vec3)>,
        count: u32,
        size: u32,
    ) -> Vec<Cascade> {
        fit_cascades(
            &CascadeParams {
                view,
                fov_y: FOV,
                aspect: ASPECT,
                near,
                far,
                light_direction: light,
                scene_bounds: bounds,
            },
            &CascadeConfig {
                cascade_count: count,
                shadow_map_size: size,
                ..Default::default()
            },
        )
    }

    fn ndc(cascade: &Cascade, point: Vec3) -> Vec3 {
        let clip = cascade.view_projection * Vec4::new(point.x, point.y, point.z, 1.0);
        assert!(clip.w > 0.0, "point {point:?} fell behind the light");
        Vec3::new(clip.x / clip.w, clip.y / clip.w, clip.z / clip.w)
    }

    fn texel_coordinates(cascade: &Cascade, point: Vec3, map_size: f32) -> [f32; 2] {
        let ndc = ndc(cascade, point);
        [
            (ndc.x * 0.5 + 0.5) * map_size,
            (ndc.y * 0.5 + 0.5) * map_size,
        ]
    }

    fn assert_contains(cascade: &Cascade, point: Vec3, tolerance: f32) {
        let ndc = ndc(cascade, point);
        let range = (-1.0 - tolerance)..=(1.0 + tolerance);
        assert!(
            range.contains(&ndc.x),
            "cascade {} clips x of {point:?}: {ndc:?}",
            cascade.index
        );
        assert!(
            range.contains(&ndc.y),
            "cascade {} clips y of {point:?}: {ndc:?}",
            cascade.index
        );
        assert!(
            range.contains(&ndc.z),
            "cascade {} clips depth of {point:?}: {ndc:?}",
            cascade.index
        );
    }

    #[test]
    fn splits_are_monotonic_and_cover_the_camera_range() {
        for (near, far) in [(0.1f32, 100.0f32), (1.0, 10.0), (0.05, 1.0e6)] {
            for count in 1..=4u32 {
                for lambda in [0.0f32, 0.5, 0.75, 1.0] {
                    let splits = compute_cascade_splits(near, far, count, lambda);
                    assert_eq!(splits.len(), count as usize + 1);
                    assert_eq!(splits[0], near);
                    assert_eq!(*splits.last().unwrap(), far);
                    for pair in splits.windows(2) {
                        assert!(
                            pair[0] <= pair[1],
                            "splits not monotonic for {near}..{far} x{count} lambda {lambda}: {splits:?}"
                        );
                        assert!(pair[0] >= near && pair[1] <= far, "split outside range: {splits:?}");
                    }
                }
            }
        }
    }

    #[test]
    fn lambda_selects_uniform_or_logarithmic_distribution() {
        let (near, far, count) = (1.0f32, 100.0f32, 4u32);
        let uniform = compute_cascade_splits(near, far, count, 0.0);
        for (index, split) in uniform.iter().enumerate() {
            let expected = near + (far - near) * index as f32 / count as f32;
            assert!(
                (split - expected).abs() <= (far - near) * 2.0e-4,
                "uniform split {index}: {split} vs {expected}"
            );
        }

        let logarithmic = compute_cascade_splits(near, far, count, 1.0);
        let ratio = (far / near).powf(1.0 / count as f32);
        for (index, split) in logarithmic.iter().enumerate().skip(1) {
            let expected = near * ratio.powi(index as i32);
            assert!(
                (split - expected).abs() <= (far - near) * 2.0e-4,
                "logarithmic split {index}: {split} vs {expected}"
            );
        }
    }

    #[test]
    fn splits_are_quantized_so_small_range_changes_do_not_reshuffle() {
        let base = compute_cascade_splits(0.1, 1000.0, 4, 0.75);
        let nudged = compute_cascade_splits(0.1, 1000.0001, 4, 0.75);
        assert_eq!(base[0], nudged[0]);
        for (a, b) in base[1..base.len() - 1]
            .iter()
            .zip(&nudged[1..nudged.len() - 1])
        {
            assert!((a - b).abs() <= 1.0e-3, "split moved: {a} -> {b}");
        }
    }

    #[test]
    fn near_equals_far_produces_flat_splits() {
        assert_eq!(compute_cascade_splits(7.5, 7.5, 4, 0.75), vec![7.5; 5]);
        assert_eq!(compute_cascade_splits(10.0, 1.0, 2, 0.5), vec![10.0; 3]);
        assert!(compute_cascade_splits(0.1, 10.0, 0, 0.5).is_empty());
    }

    #[test]
    fn non_finite_parameters_are_sanitized() {
        let splits = compute_cascade_splits(f32::NAN, f32::INFINITY, 3, f32::NAN);
        assert_eq!(splits.len(), 4);
        assert!(splits.iter().all(|split| split.is_finite()));

        let params = CascadeParams {
            view: Mat4::IDENTITY,
            fov_y: f32::NAN,
            aspect: 0.0,
            near: f32::NAN,
            far: f32::NEG_INFINITY,
            light_direction: Vec3::ZERO,
            scene_bounds: Some((Vec3::splat(f32::NAN), Vec3::splat(1.0))),
        };
        let cascades = fit_cascades(
            &params,
            &CascadeConfig {
                cascade_count: 2,
                ..Default::default()
            },
        );
        assert_eq!(cascades.len(), 2);
        for cascade in &cascades {
            assert!(cascade.view_projection.m.iter().all(|value| value.is_finite()));
        }
    }

    #[test]
    fn frustum_slice_corners_lie_on_their_planes() {
        let view = view_at(Vec3::ZERO, Vec3::new(0.0, 0.0, -1.0));
        let corners = frustum_slice_corners(&view, FOV, ASPECT, 1.0, 10.0);
        let half_width = |distance: f32| distance * (FOV * 0.5).tan() * ASPECT;
        for (index, corner) in corners.iter().enumerate() {
            let view_space = view.transform_point(*corner);
            let plane = if index < 4 { 1.0 } else { 10.0 };
            assert!((view_space.z + plane).abs() < 1.0e-4, "corner {index}: {view_space:?}");
            assert!(
                view_space.x.abs() <= half_width(plane) + 1.0e-4,
                "corner {index} outside the horizontal plane: {view_space:?}"
            );
        }
    }

    #[test]
    fn every_cascade_ortho_volume_encloses_its_frustum_slice() {
        let view = view_at(Vec3::new(3.0, 4.0, -5.0), Vec3::new(0.0, 1.0, 2.0));
        let cascades = fit(view, 0.1, 500.0, Vec3::new(0.3, -1.0, 0.2), None, 4, 1024);
        assert_eq!(cascades.len(), 4);
        for cascade in &cascades {
            assert!(cascade.split_near <= cascade.split_far);
            let corners = frustum_slice_corners(
                &view,
                FOV,
                ASPECT,
                cascade.split_near,
                cascade.split_far,
            );
            for corner in corners {
                assert_contains(cascade, corner, 2.0e-3);
            }
        }
    }

    #[test]
    fn huge_scenes_stay_finite_and_enclose_the_slice() {
        let view = view_at(Vec3::new(0.0, 100.0, 0.0), Vec3::new(0.0, 0.0, -1.0));
        // Bounds large enough to contain the whole slice keep the enclosure
        // guarantee while the numbers themselves are huge.
        let bounds = Some((Vec3::splat(-2.0e7), Vec3::splat(2.0e7)));
        let cascades = fit(view, 0.1, 1.0e7, Vec3::new(0.0, -1.0, 0.0), bounds, 4, 2048);
        assert_eq!(cascades.len(), 4);
        for cascade in &cascades {
            assert!(cascade.view_projection.m.iter().all(|value| value.is_finite()));
            assert!(cascade.radius.is_finite() && cascade.radius > 0.0);
            assert!(cascade.near.is_finite() && cascade.far.is_finite() && cascade.far > cascade.near);
            let corners = frustum_slice_corners(
                &view,
                FOV,
                ASPECT,
                cascade.split_near,
                cascade.split_far,
            );
            for corner in corners {
                assert_contains(cascade, corner, 2.0e-2);
            }
        }
    }

    #[test]
    fn degenerate_near_equals_far_fits_finite_cascades() {
        let view = view_at(Vec3::new(0.0, 0.0, 5.0), Vec3::ZERO);
        let cascades = fit(view, 10.0, 10.0, Vec3::new(0.5, -1.0, 0.2), None, 2, 512);
        assert_eq!(cascades.len(), 2);
        for cascade in &cascades {
            assert!(cascade.view_projection.m.iter().all(|value| value.is_finite()));
            assert!(cascade.far > cascade.near);
            assert!(cascade.radius > 0.0);
        }
    }

    #[test]
    fn scene_bounds_extend_the_depth_range_towards_casters() {
        let view = view_at(Vec3::new(0.0, 30.0, 30.0), Vec3::ZERO);
        let light = Vec3::new(0.0, -1.0, 0.0);
        let open = fit(view, 0.1, 300.0, light, None, 3, 1024);
        // Casters far on the sun side of every slice, wide enough that their
        // light-space x/y projection overlaps every slice (a caster that
        // misses a slice in x/y cannot shadow it; that contract is covered by
        // `scene_bounds_never_widen_the_lateral_box`).
        let bounds = (
            Vec3::new(-1000.0, 1000.0, -1000.0),
            Vec3::new(1000.0, 1010.0, 1000.0),
        );
        let with_casters = fit(view, 0.1, 300.0, light, Some(bounds), 3, 1024);
        for (open, casters) in open.iter().zip(with_casters.iter()) {
            let caster_corners = aabb_corners(bounds.0, bounds.1);
            // The open fit really would clip a caster corner, otherwise this
            // test proves nothing.
            assert!(
                caster_corners.iter().any(|corner| {
                    let depth = -open.view.transform_point(*corner).z;
                    depth < open.near || depth > open.far
                }),
                "cascade {}: the caster box is inside the open fit already",
                open.index
            );
            // The caster-aware fit keeps every caster corner.
            for corner in caster_corners {
                let depth = -casters.view.transform_point(corner).z;
                assert!(
                    depth >= casters.near - 1.0e-2 && depth <= casters.far + 1.0e-2,
                    "cascade {} clips a caster at depth {depth} outside {}..{}",
                    casters.index,
                    casters.near,
                    casters.far
                );
            }
            // And the receiver slice stays enclosed.
            let corners = frustum_slice_corners(
                &view,
                FOV,
                ASPECT,
                casters.split_near,
                casters.split_far,
            );
            for corner in corners {
                let depth = -casters.view.transform_point(corner).z;
                assert!(
                    depth >= casters.near - 1.0e-2 && depth <= casters.far + 1.0e-2,
                    "cascade {} clips a receiver at depth {depth} outside {}..{}",
                    casters.index,
                    casters.near,
                    casters.far
                );
            }
        }
    }

    #[test]
    fn scene_bounds_never_widen_the_lateral_box() {
        // Measured trade-off of the old growth (same 4-cascade 1024 fit,
        // near 0.08 far 900, camera (0,5,12) -> origin, bounds
        // (-200,-50,-200)..(200,100,200)): per-cascade texel
        // 0.142/0.280/0.551/2.172 without it became
        // 0.570/0.655/0.783/2.172 with it, i.e. 4.0x / 2.3x / 1.4x coarser for
        // the three near cascades while the far one was unchanged.
        let view = view_at(Vec3::new(0.0, 0.0, 10.0), Vec3::ZERO);
        let light = Vec3::new(0.0, -1.0, 0.0);
        let open = fit(view, 0.1, 100.0, light, None, 2, 1024);
        let cases = [
            // Far to the side at receiver depth: the light-space x/y
            // projection misses the slice, so its shadow cannot land on it.
            (Vec3::new(500.0, -2.0, -2.0), Vec3::new(502.0, 2.0, 2.0)),
            // A wide slab behind the slice: x/y covers it, but every receiver
            // is closer to the light than the slab is.
            (Vec3::new(-500.0, -60.0, -500.0), Vec3::new(500.0, -50.0, 500.0)),
            // A sun-side caster that does reach the slice: its depth must be
            // included, but it still must not cost lateral resolution.
            (Vec3::new(-1000.0, 100.0, -1000.0), Vec3::new(1000.0, 110.0, 1000.0)),
        ];
        for (case, bounds) in cases.into_iter().enumerate() {
            let fitted = fit(view, 0.1, 100.0, light, Some(bounds), 2, 1024);
            for (open, fitted) in open.iter().zip(&fitted) {
                assert_eq!(
                    fitted.radius, open.radius,
                    "case {case} cascade {}: the lateral box grew to {} from {}",
                    open.index, fitted.radius, open.radius
                );
                assert_eq!(
                    fitted.texel_world, open.texel_world,
                    "case {case} cascade {}: the texel size changed",
                    open.index
                );
            }
        }
        // The reaching caster (case 2) is still inside the depth range: the
        // sun-side growth is what keeps it from being clipped.
        let reaching = fit(view, 0.1, 100.0, light, Some(cases[2]), 2, 1024);
        let open = fit(view, 0.1, 100.0, light, None, 2, 1024);
        for (open, reaching) in open.iter().zip(&reaching) {
            assert!(
                aabb_corners(cases[2].0, cases[2].1).iter().any(|corner| {
                    let depth = -open.view.transform_point(*corner).z;
                    depth < open.near || depth > open.far
                }),
                "cascade {}: the reaching caster is inside the open fit already",
                open.index
            );
            for corner in aabb_corners(cases[2].0, cases[2].1) {
                let depth = -reaching.view.transform_point(corner).z;
                assert!(
                    depth >= reaching.near - 1.0e-2 && depth <= reaching.far + 1.0e-2,
                    "cascade {} clips a reaching caster at depth {depth} outside {}..{}",
                    reaching.index,
                    reaching.near,
                    reaching.far
                );
            }
        }
    }

    #[test]
    fn cascade_count_is_capped_before_allocating() {
        assert_eq!(MAX_CASCADES, 8);
        assert_eq!(capped_cascade_count(3), 3);
        assert_eq!(capped_cascade_count(u32::MAX), MAX_CASCADES);

        let splits = compute_cascade_splits(0.1, 100.0, u32::MAX, 0.75);
        assert_eq!(splits.len(), MAX_CASCADES as usize + 1);
        assert_eq!(*splits.last().unwrap(), 100.0);
        let cascades = fit(
            view_at(Vec3::new(0.0, 0.0, 10.0), Vec3::ZERO),
            0.1,
            100.0,
            Vec3::new(0.0, -1.0, 0.0),
            None,
            u32::MAX,
            512,
        );
        assert_eq!(cascades.len(), MAX_CASCADES as usize);
        for pair in cascades.windows(2) {
            assert_eq!(pair[0].split_far, pair[1].split_near);
            assert!(pair[0].split_far < pair[1].split_far);
        }
    }

    #[test]
    fn texel_snapping_is_stable_under_sub_texel_camera_motion() {
        let base_position = Vec3::new(10.0, 5.0, 20.0);
        let target = Vec3::new(-2.0, 1.0, -4.0);
        let light = Vec3::new(0.4, -1.0, 0.2);
        let map_size = 1024u32;
        let fit_at = |offset: Vec3| {
            let view = view_at(base_position + offset, target + offset);
            fit(view, 0.1, 200.0, light, None, 3, map_size)
        };
        let base = fit_at(Vec3::ZERO);
        let smallest_texel = base
            .iter()
            .map(|cascade| cascade.texel_world)
            .fold(f32::INFINITY, f32::min);
        let sample_points = [
            Vec3::new(0.0, 0.0, 0.0),
            Vec3::new(5.0, 2.0, -3.0),
            Vec3::new(-8.0, 1.0, 4.0),
        ];

        for step in [0.1f32, 0.25, 0.4] {
            let offset = Vec3::new(
                smallest_texel * step,
                -smallest_texel * step * 0.5,
                smallest_texel * step * 0.25,
            );
            let moved = fit_at(offset);
            for (before, after) in base.iter().zip(moved.iter()) {
                assert_eq!(before.split_near, after.split_near);
                assert!(
                    (before.radius - after.radius).abs() <= before.radius * 1.0e-5,
                    "radius changed with the camera: {} -> {}",
                    before.radius,
                    after.radius
                );
                for point in sample_points {
                    let a = texel_coordinates(before, point, map_size as f32);
                    let b = texel_coordinates(after, point, map_size as f32);
                    for (axis, (a, b)) in a.iter().zip(b.iter()).enumerate() {
                        let delta = (a - b).abs();
                        assert!(
                            (delta - delta.round()).abs() < 5.0e-3,
                            "cascade {} axis {axis} drifted {delta} texels for {point:?}",
                            before.index
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn select_cascade_follows_split_boundaries() {
        let view = view_at(Vec3::new(0.0, 0.0, 10.0), Vec3::ZERO);
        let cascades = fit(view, 0.1, 100.0, Vec3::new(0.0, -1.0, 0.0), None, 3, 1024);
        assert_eq!(select_cascade(&cascades, -5.0).unwrap().index, 0);
        assert_eq!(
            select_cascade(&cascades, cascades[0].split_far + 0.001).unwrap().index,
            1
        );
        assert_eq!(
            select_cascade(&cascades, cascades[1].split_far + 0.001).unwrap().index,
            2
        );
        assert_eq!(select_cascade(&cascades, 1.0e9).unwrap().index, 2);
        assert!(select_cascade(&[], 1.0).is_none());
    }

    #[test]
    fn selector_matches_the_gpu_count_rule_for_non_monotonic_boundaries() {
        let view = view_at(Vec3::new(0.0, 0.0, 10.0), Vec3::ZERO);
        let mut cascades = fit(view, 0.1, 100.0, Vec3::new(0.0, -1.0, 0.0), None, 3, 256);
        // Hand-built boundaries out of order (off-contract input).
        cascades[0].split_far = 30.0;
        cascades[1].split_far = 10.0;
        cascades[2].split_far = 20.0;
        let fars = [30.0f32, 10.0, 20.0];
        for depth in [0.0f32, 5.0, 10.0, 15.0, 20.0, 25.0, 30.0, 45.0] {
            // The GPU helper counts boundaries at or below the depth.
            let expected = fars.iter().filter(|far| depth >= **far).count().min(2);
            assert_eq!(
                select_cascade(&cascades, depth).unwrap().index as usize,
                expected,
                "depth {depth}"
            );
        }
    }

    #[test]
    fn orthographic_slice_corners_lie_on_their_planes() {
        let view = view_at(Vec3::new(1.0, 2.0, 3.0), Vec3::new(-1.0, 0.0, 2.0));
        let bounds = (-4.0f32, 6.0f32, -2.0f32, 3.0f32);
        let corners = frustum_slice_corners_orthographic(&view, bounds, 2.0, 9.0);
        for (index, corner) in corners.iter().enumerate() {
            let view_space = view.transform_point(*corner);
            let plane = if index < 4 { 2.0 } else { 9.0 };
            assert!((view_space.z + plane).abs() < 1.0e-4, "corner {index}: {view_space:?}");
            assert!(
                view_space.x >= bounds.0 - 1.0e-4
                    && view_space.x <= bounds.1 + 1.0e-4
                    && view_space.y >= bounds.2 - 1.0e-4
                    && view_space.y <= bounds.3 + 1.0e-4,
                "corner {index} outside the ortho box: {view_space:?}"
            );
        }
        // Inverted and non-finite bounds are reordered and clamped.
        let sanitized =
            frustum_slice_corners_orthographic(&view, (6.0, -4.0, f32::NAN, f32::INFINITY), 2.0, 9.0);
        assert!(sanitized
            .iter()
            .all(|corner| corner.x.is_finite() && corner.y.is_finite() && corner.z.is_finite()));
    }

    #[test]
    fn orthographic_cameras_fit_rectangular_slices_not_a_needle_cone() {
        let view = view_at(Vec3::new(0.0, 0.0, 20.0), Vec3::ZERO);
        let light = Vec3::new(0.3, -1.0, 0.2);
        let bounds = (-40.0f32, 40.0f32, -10.0f32, 10.0f32);
        // An orthographic camera stores fov_y = 0.
        let params = CascadeParams {
            view,
            fov_y: 0.0,
            aspect: 4.0,
            near: 0.1,
            far: 100.0,
            light_direction: light,
            scene_bounds: None,
        };
        let config = CascadeConfig {
            cascade_count: 3,
            shadow_map_size: 512,
            ..Default::default()
        };
        let ortho = fit_cascades_orthographic(&params, &config, bounds);
        assert_eq!(ortho.len(), 3);
        for cascade in &ortho {
            let corners = frustum_slice_corners_orthographic(
                &view,
                bounds,
                cascade.split_near,
                cascade.split_far,
            );
            for corner in corners {
                assert_contains(cascade, corner, 2.0e-3);
            }
        }
        assert!(
            ortho[0].radius > 10.0,
            "ortho slice is tens of units wide: {}",
            ortho[0].radius
        );
        // The perspective fit reads fov_y = 0 as a 0.001 rad needle cone: it
        // cannot enclose the off-axis corners of the same ortho slice.
        let perspective = fit_cascades(&params, &config);
        let needle_corners = frustum_slice_corners_orthographic(
            &view,
            bounds,
            perspective[0].split_near,
            perspective[0].split_far,
        );
        let outside = needle_corners
            .iter()
            .filter(|corner| {
                let ndc = ndc(&perspective[0], **corner);
                ndc.x.abs() > 1.0 || ndc.y.abs() > 1.0
            })
            .count();
        assert!(
            outside > 0,
            "the needle-cone fit must not enclose an ortho slice"
        );
    }

    #[test]
    fn absurd_aspect_and_lens_inputs_stay_finite() {
        let view = view_at(Vec3::ZERO, Vec3::new(0.0, 0.0, -1.0));
        for aspect in [f32::MAX, f32::MIN_POSITIVE, 1.0e-30, 1.0e30, f32::NAN] {
            let corners = frustum_slice_corners(&view, FOV, aspect, 1.0, 10.0);
            assert!(
                corners
                    .iter()
                    .flat_map(|corner| [corner.x, corner.y, corner.z])
                    .all(|value| value.is_finite()),
                "aspect {aspect} produced a non-finite corner"
            );
        }
        let params = CascadeParams {
            view,
            fov_y: FOV,
            aspect: f32::MAX,
            near: 0.1,
            far: 1.0e6,
            light_direction: Vec3::new(0.0, -1.0, 0.0),
            scene_bounds: None,
        };
        let cascades = fit_cascades(
            &params,
            &CascadeConfig {
                cascade_count: 3,
                ..Default::default()
            },
        );
        assert_eq!(cascades.len(), 3);
        for cascade in &cascades {
            assert!(cascade.view_projection.m.iter().all(|value| value.is_finite()));
            assert!(cascade.radius.is_finite() && cascade.radius > 0.0);
            assert!(cascade.texel_world.is_finite());
        }
    }

    #[test]
    fn extreme_view_scale_still_yields_finite_corners_and_fits() {
        // A tiny view scale has a large, exactly certifiable inverse; the
        // transformed corners would overflow f32 without the bounds clamp.
        let view = Mat4::identity().scale(Vec3::splat(1.0e-30));
        assert!(
            view.inverse().is_some(),
            "the test needs the real inverse, not the identity fallback"
        );
        let inverse = view.inverse().unwrap();
        assert!(
            !inverse
                .transform_point(Vec3::new(1.0e30, 1.0e30, -1.0e6))
                .x
                .is_finite(),
            "the raw transform must overflow, otherwise the clamp is untested"
        );
        let perspective = frustum_slice_corners(&view, FOV, f32::MAX, 0.1, 1.0e6);
        let orthographic = frustum_slice_corners_orthographic(
            &view,
            (-f32::MAX, f32::MAX, -f32::MAX, f32::MAX),
            0.1,
            1.0e6,
        );
        for corners in [perspective, orthographic] {
            assert!(corners
                .iter()
                .all(|corner| corner.x.is_finite()
                    && corner.y.is_finite()
                    && corner.z.is_finite()));
        }
        let cascades = fit(view, 0.1, 1.0e6, Vec3::new(0.0, -1.0, 0.0), None, 3, 1024);
        for cascade in &cascades {
            assert!(cascade.view_projection.m.iter().all(|value| value.is_finite()));
            assert!(cascade.radius.is_finite() && cascade.radius > 0.0);
            assert!(cascade.near.is_finite() && cascade.far.is_finite() && cascade.far > cascade.near);
        }
    }

    #[test]
    fn extreme_ranges_and_scene_bounds_stay_finite() {
        let view = view_at(Vec3::new(0.0, 10.0, 10.0), Vec3::ZERO);
        let light = Vec3::new(0.3, -1.0, 0.2);
        let extreme_bounds = Some((Vec3::splat(-f32::MAX), Vec3::splat(f32::MAX)));
        for (far, bounds) in [
            (f32::MAX, None),
            (f32::MAX, extreme_bounds),
            (1.0e7, extreme_bounds),
        ] {
            let cascades = fit(view, 0.1, far, light, bounds, 4, 2);
            assert_eq!(cascades.len(), 4);
            for cascade in &cascades {
                assert!(
                    cascade.view_projection.m.iter().all(|value| value.is_finite()),
                    "far {far} bounds {bounds:?}: non-finite view-projection {:?}",
                    cascade.view_projection.m
                );
                assert!(cascade.radius.is_finite() && cascade.radius > 0.0);
                assert!(cascade.texel_world.is_finite() && cascade.texel_world > 0.0);
                assert!(cascade.center.x.is_finite() && cascade.center.y.is_finite() && cascade.center.z.is_finite());
                assert!(
                    cascade.near.is_finite()
                        && cascade.far.is_finite()
                        && cascade.far > cascade.near,
                    "far {far}: bad depth range {}..{}",
                    cascade.near,
                    cascade.far
                );
            }
        }

        // The orthographic slice path accepts the same extreme bounds.
        let params = CascadeParams {
            view,
            fov_y: 0.0,
            aspect: 1.0,
            near: 0.1,
            far: f32::MAX,
            light_direction: light,
            scene_bounds: None,
        };
        let ortho = fit_cascades_orthographic(
            &params,
            &CascadeConfig {
                cascade_count: 4,
                shadow_map_size: 2,
                ..Default::default()
            },
            (-f32::MAX, f32::MAX, -f32::MAX, f32::MAX),
        );
        assert_eq!(ortho.len(), 4);
        for cascade in &ortho {
            assert!(cascade.view_projection.m.iter().all(|value| value.is_finite()));
            assert!(cascade.radius.is_finite() && cascade.radius > 0.0);
            assert!(cascade.near.is_finite() && cascade.far.is_finite() && cascade.far > cascade.near);
        }
    }

    /// Deterministic LCG so the sweep is reproducible without a dependency.
    fn lcg(state: &mut u64) -> f32 {
        *state = state.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        ((*state >> 40) as f32) / ((1u64 << 24) as f32)
    }

    #[test]
    fn random_fits_keep_every_slice_corner_inside_its_ortho_volume() {
        let mut state = 0x5eed_1234_abcd_9876u64;
        for case in 0..96 {
            let position = Vec3::new(
                (lcg(&mut state) - 0.5) * 500.0,
                (lcg(&mut state) - 0.5) * 500.0,
                (lcg(&mut state) - 0.5) * 500.0,
            );
            let target = position
                + Vec3::new(
                    (lcg(&mut state) - 0.5) * 100.0,
                    (lcg(&mut state) - 0.5) * 100.0,
                    (lcg(&mut state) - 0.5) * 100.0,
                );
            let view = if (target - position).length_squared() > 1.0e-2 {
                view_at(position, target)
            } else {
                view_at(position, position + Vec3::new(0.0, 0.0, -1.0))
            };
            let near = 0.05 + lcg(&mut state) * 2.0;
            let far = near + 5.0 + lcg(&mut state) * 4000.0;
            let aspect = 0.2 + lcg(&mut state) * 4.0;
            let fov = 0.2 + lcg(&mut state) * 2.1;
            let light = Vec3::new(
                lcg(&mut state) * 2.0 - 1.0,
                lcg(&mut state) * 2.0 - 1.0,
                lcg(&mut state) * 2.0 - 1.0,
            );
            let count = 1 + case % MAX_CASCADES;
            let size = [1u32, 2, 3, 7, 64, 512, 2048][case as usize % 7];
            let bounds = match case % 4 {
                0 => None,
                1 => Some((
                    Vec3::new(-30.0, -5.0, -30.0),
                    Vec3::new(30.0, 40.0, 30.0),
                )),
                2 => Some((
                    Vec3::new(200.0, -2.0, -2.0),
                    Vec3::new(240.0, 12.0, 2.0),
                )),
                _ => Some((Vec3::splat(-4000.0), Vec3::splat(4000.0))),
            };
            let params = CascadeParams {
                view,
                fov_y: fov,
                aspect,
                near,
                far,
                light_direction: light,
                scene_bounds: bounds,
            };
            let config = CascadeConfig {
                cascade_count: count,
                split_lambda: lcg(&mut state),
                shadow_map_size: size,
                depth_padding: lcg(&mut state) * 4.0,
                stabilize: case % 3 != 0,
            };
            let cascades = fit_cascades(&params, &config);
            assert_eq!(cascades.len(), count as usize, "case {case}");
            for cascade in &cascades {
                assert!(
                    cascade.view_projection.m.iter().all(|value| value.is_finite()),
                    "case {case}: non-finite fit {:?}",
                    cascade.view_projection.m
                );
                assert!(
                    cascade.radius.is_finite()
                        && cascade.radius > 0.0
                        && cascade.texel_world.is_finite()
                        && cascade.texel_world > 0.0
                        && cascade.near.is_finite()
                        && cascade.far.is_finite()
                        && cascade.far > cascade.near,
                    "case {case}: bad volume radius {} texel {} depth {}..{}",
                    cascade.radius,
                    cascade.texel_world,
                    cascade.near,
                    cascade.far
                );
                assert!(
                    cascade.split_near <= cascade.split_far,
                    "case {case}: inverted split range"
                );
                let corners = frustum_slice_corners(
                    &view,
                    fov,
                    aspect,
                    cascade.split_near,
                    cascade.split_far,
                );
                for corner in corners {
                    // A far cascade can be thousands of units wide, so the
                    // enclosure is only asserted to a relative tolerance.
                    assert_contains(cascade, corner, 5.0e-3);
                }
            }

            // The orthographic path (CSM-8) owns the same guarantee for its
            // rectangular prism slices, so every case is fitted twice.
            let ortho_bounds = (
                -10.0 - lcg(&mut state) * 200.0,
                10.0 + lcg(&mut state) * 200.0,
                -5.0 - lcg(&mut state) * 40.0,
                5.0 + lcg(&mut state) * 40.0,
            );
            let ortho = fit_cascades_orthographic(&params, &config, ortho_bounds);
            assert_eq!(ortho.len(), count as usize, "ortho case {case}");
            for cascade in &ortho {
                assert!(
                    cascade.view_projection.m.iter().all(|value| value.is_finite()),
                    "ortho case {case}: non-finite fit {:?}",
                    cascade.view_projection.m
                );
                assert!(
                    cascade.radius.is_finite()
                        && cascade.radius > 0.0
                        && cascade.texel_world.is_finite()
                        && cascade.texel_world > 0.0,
                    "ortho case {case}: bad volume radius {}",
                    cascade.radius
                );
                let corners = frustum_slice_corners_orthographic(
                    &view,
                    ortho_bounds,
                    cascade.split_near,
                    cascade.split_far,
                );
                for corner in corners {
                    assert_contains(cascade, corner, 5.0e-3);
                }
            }
        }
    }

    #[test]
    fn map_size_one_skips_texel_snapping_and_still_encloses_the_slice() {
        let view = view_at(Vec3::new(3.0, 4.0, -5.0), Vec3::new(0.0, 1.0, 2.0));
        let light = Vec3::new(0.3, -1.0, 0.2);
        let snapped = fit(view, 0.1, 200.0, light, None, 2, 1);
        let unsnapped = fit_cascades(
            &CascadeParams {
                view,
                fov_y: FOV,
                aspect: ASPECT,
                near: 0.1,
                far: 200.0,
                light_direction: light,
                scene_bounds: None,
            },
            &CascadeConfig {
                cascade_count: 2,
                shadow_map_size: 1,
                stabilize: false,
                ..Default::default()
            },
        );
        for (snapped, unsnapped) in snapped.iter().zip(&unsnapped) {
            assert_eq!(
                snapped.center, unsnapped.center,
                "a 1x1 map must not snap: its snap step is the whole box"
            );
        }
        for cascade in &snapped {
            let corners =
                frustum_slice_corners(&view, FOV, ASPECT, cascade.split_near, cascade.split_far);
            for corner in corners {
                assert_contains(cascade, corner, 2.0e-3);
            }
        }
    }

    // ------------------------------------------------------------------
    // Model check: an independent reference over random scenes
    // ------------------------------------------------------------------

    /// Uniform pick from a slice.
    fn pick<T: Copy>(state: &mut u64, values: &[T]) -> T {
        let index = (lcg(state) * values.len() as f32) as usize % values.len();
        values[index]
    }

    /// A finite direction of length one (the draws are finite by
    /// construction; a degenerate zero draw falls back to +x).
    fn unit_direction(state: &mut u64) -> Vec3 {
        let direction = Vec3::new(
            lcg(state) * 2.0 - 1.0,
            lcg(state) * 2.0 - 1.0,
            lcg(state) * 2.0 - 1.0,
        )
        .normalize();
        if direction == Vec3::ZERO {
            Vec3::RIGHT
        } else {
            direction
        }
    }

    /// Next representable f32 above `value` (unchanged for non-finite values).
    fn next_up(value: f32) -> f32 {
        if !value.is_finite() {
            return value;
        }
        if value == 0.0 {
            f32::from_bits(1)
        } else if value > 0.0 {
            f32::from_bits(value.to_bits() + 1)
        } else {
            f32::from_bits(value.to_bits() - 1)
        }
    }

    /// Next representable f32 below `value`.
    fn next_down(value: f32) -> f32 {
        -next_up(-value)
    }

    /// Brute-force slab intersection of a ray and an AABB, in f64.
    ///
    /// Returns the entry/exit distances along the ray clipped to the forward
    /// half-line; `None` when the ray misses the box or the box is behind it.
    fn ray_aabb(origin: Vec3, direction: Vec3, min: Vec3, max: Vec3) -> Option<(f64, f64)> {
        let origin = [origin.x as f64, origin.y as f64, origin.z as f64];
        let direction = [direction.x as f64, direction.y as f64, direction.z as f64];
        let min = [min.x as f64, min.y as f64, min.z as f64];
        let max = [max.x as f64, max.y as f64, max.z as f64];
        let mut entry = f64::NEG_INFINITY;
        let mut exit = f64::INFINITY;
        for axis in 0..3 {
            if direction[axis] == 0.0 {
                if origin[axis] < min[axis] || origin[axis] > max[axis] {
                    return None;
                }
                continue;
            }
            let a = (min[axis] - origin[axis]) / direction[axis];
            let b = (max[axis] - origin[axis]) / direction[axis];
            entry = entry.max(a.min(b));
            exit = exit.min(a.max(b));
        }
        if exit < entry || exit < 0.0 {
            return None;
        }
        Some((entry.max(0.0), exit))
    }

    /// The reference's notion of a usable scene AABB: finite and ordered.
    fn reference_scene_bounds(bounds: Option<(Vec3, Vec3)>) -> Option<(Vec3, Vec3)> {
        let (min, max) = bounds?;
        let finite = |v: Vec3| v.x.is_finite() && v.y.is_finite() && v.z.is_finite();
        (finite(min) && finite(max) && min.x <= max.x && min.y <= max.y && min.z <= max.z)
            .then_some((min, max))
    }

    /// Near/far view distances of one fitted slice, read from its corners.
    fn slice_planes(view: &Mat4, fov: f32, aspect: f32, cascade: &Cascade) -> (f32, f32) {
        let corners =
            frustum_slice_corners(view, fov, aspect, cascade.split_near, cascade.split_far);
        let plane = |start: usize| {
            corners[start..start + 4]
                .iter()
                .map(|corner| -view.transform_point(*corner).z)
                .sum::<f32>()
                / 4.0
        };
        (plane(0), plane(4))
    }

    /// Brute-force cascade for a view depth: scan the geometric slices in
    /// order and take the first whose far plane is beyond the depth (the
    /// documented half-open `[split_near, split_far)` rule, before the first
    /// split and past the last one included).
    fn reference_cascade(planes: &[(f32, f32)], depth: f32) -> usize {
        for (index, (_, far)) in planes.iter().enumerate() {
            if depth < *far {
                return index;
            }
        }
        planes.len().saturating_sub(1)
    }

    /// The documented per-cascade `(normal offset, depth bias)`, re-derived
    /// here from the formula instead of calling the implementation.
    fn reference_shadow_parameters(
        texel_world: f32,
        depth_range: f32,
        map_size: u32,
        bias: f32,
    ) -> (f32, f32) {
        let size = map_size.max(1) as f32;
        let offset = texel_world.max(0.02);
        let margin_texels = bias * 6.0 * size;
        let depth_range = depth_range.max(texel_world * size).max(1.0e-4);
        (offset, (margin_texels * texel_world / depth_range).max(bias))
    }

    /// Asserts the three selectors agree with the reference at `depth`.
    fn assert_selection(cascades: &[Cascade], planes: &[(f32, f32)], depth: f32, context: &str) {
        let expected = reference_cascade(planes, depth);
        assert_eq!(
            select_cascade(cascades, depth).unwrap().index as usize,
            expected,
            "{context}: select_cascade at {depth}"
        );
        assert_eq!(
            crate::deferred::select_cascade_position(cascades, depth),
            Some(expected),
            "{context}: select_cascade_position at {depth}"
        );
        let split_fars: Vec<f32> = cascades.iter().map(|cascade| cascade.split_far).collect();
        assert_eq!(
            crate::gpu_deferred::select_cascade_layer(depth, &split_fars),
            expected,
            "{context}: GPU layer at {depth}"
        );
    }

    /// Checks the software lookup samples the reference cascade's map.
    ///
    /// Every map gets its cascade's matrix and a distinct texel pattern, so
    /// sampling the wrong map changes the PCF result. Returns whether this
    /// probe can tell the expected map from its neighbour: only those probes
    /// prove the lookup, the rest merely do not contradict it.
    fn sampled_lookup_matches_reference(
        cascades: &[Cascade],
        world: Vec3,
        depth: f32,
        expected: usize,
    ) -> bool {
        let mut shadow = crate::deferred::ShadowCascades::new(8, cascades.len() as u32);
        shadow.set_cascades(cascades.to_vec());
        for (index, map) in shadow.maps_mut().iter_mut().enumerate() {
            map.light_view_proj = cascades[index].view_projection;
            for (texel, value) in map.depth.iter_mut().enumerate() {
                *value = ((texel * 7 + index * 13) % 17) as f32 / 17.0;
            }
        }
        let bias = 0.005f32;
        let wanted = shadow.map(expected).directional_factor(world, bias);
        let sampled = shadow.directional_factor_at_depth(world, bias, depth);
        assert_eq!(
            sampled, wanted,
            "lookup did not sample cascade {expected} for {world:?} at depth {depth}"
        );
        let neighbour = (expected + 1) % cascades.len();
        wanted != shadow.map(neighbour).directional_factor(world, bias)
    }

    #[test]
    fn model_check_matches_a_brute_force_reference_over_random_scenes() {
        let mut state = 0x5eed_2026_0bad_f00du64;
        let mut scenes = 0usize;
        let mut probes = 0usize;
        let mut sensitive_probes = 0usize;
        for case in 0..256u32 {
            // Positional values share one scale so f32 rounding of the camera
            // stays well below the enclosure tolerance; the lens, scene AABB,
            // cascade count and map size are drawn independently, absurd
            // values included.
            let scale = 10f32.powf(-3.0 + lcg(&mut state) * 13.0);
            let position =
                unit_direction(&mut state) * (scale * (0.1 + lcg(&mut state) * 3.0));
            let target = position
                + unit_direction(&mut state) * (scale * (0.01 + lcg(&mut state) * 50.0));
            let view = view_at(position, target);
            let near = scale * pick(&mut state, &[0.0f32, 1.0e-4, 0.01, 0.1, 1.0, 10.0]);
            let far = (scale * 10f32.powf(-2.0 + lcg(&mut state) * 22.0)).max(near);
            assert!(near.is_finite() && far.is_finite(), "case {case}: range");
            let fov = pick(
                &mut state,
                &[
                    0.0f32,
                    1.0e-6,
                    0.2,
                    FOV,
                    3.0,
                    std::f32::consts::PI - 1.0e-6,
                    std::f32::consts::PI,
                    f32::MAX,
                    f32::MIN_POSITIVE,
                ],
            );
            let aspect = pick(
                &mut state,
                &[
                    1.0e-6f32,
                    1.0e-3,
                    0.5,
                    ASPECT,
                    10.0,
                    1.0e4,
                    1.0e6,
                    f32::MAX,
                    f32::MIN_POSITIVE,
                ],
            );
            let light = pick(
                &mut state,
                &[
                    Vec3::ZERO,
                    Vec3::UP,
                    Vec3::new(0.3, -1.0, 0.2),
                    Vec3::splat(1.0e30),
                    Vec3::new(-1.0, 0.001, 0.5),
                ],
            );
            let bounds = match case % 6 {
                0 => None,
                // Inverted: ignored by the documented contract.
                1 => Some((Vec3::new(1.0, 0.0, 0.0), Vec3::new(-1.0, 1.0, 1.0))),
                // Tiny, around the camera.
                2 => Some((
                    position - Vec3::splat(1.0e-6),
                    position + Vec3::splat(1.0e-6),
                )),
                // Scene-sized.
                3 => Some((Vec3::splat(-scale * 10.0), Vec3::splat(scale * 10.0))),
                // At the slice-extent clamp.
                4 => Some((Vec3::splat(-1.0e30), Vec3::splat(1.0e30))),
                // Non-finite entries: ignored.
                _ => Some((
                    Vec3::new(f32::NAN, -1.0, -1.0),
                    Vec3::new(1.0, f32::INFINITY, 1.0),
                )),
            };
            let count = 1 + case % 4;
            let size =
                [1u32, 2, 3, 4, 7, 16, 64, 255, 1024, 2048, 4096][(case / 4) as usize % 11];
            let config = CascadeConfig {
                cascade_count: count,
                split_lambda: lcg(&mut state),
                shadow_map_size: size,
                depth_padding: lcg(&mut state) * 4.0,
                stabilize: case % 3 != 0,
            };
            let params = CascadeParams {
                view,
                fov_y: fov,
                aspect,
                near,
                far,
                light_direction: light,
                scene_bounds: bounds,
            };

            let cascades = fit_cascades(&params, &config);
            scenes += 1;
            assert_eq!(cascades.len(), count as usize, "case {case}: count");
            assert_eq!(cascades[0].split_near, near, "case {case}: first split");
            assert_eq!(
                cascades[count as usize - 1].split_far,
                far,
                "case {case}: last split"
            );
            for pair in cascades.windows(2) {
                assert_eq!(
                    pair[0].split_far, pair[1].split_near,
                    "case {case}: split chain"
                );
            }
            for cascade in &cascades {
                // The existing enclosure property, extended to this sweep.
                let corners = frustum_slice_corners(
                    &view,
                    fov,
                    aspect,
                    cascade.split_near,
                    cascade.split_far,
                );
                for corner in corners {
                    let clip =
                        cascade.view_projection * Vec4::new(corner.x, corner.y, corner.z, 1.0);
                    assert!(clip.w > 0.0, "case {case}: corner behind the light");
                    let corner_ndc =
                        Vec3::new(clip.x / clip.w, clip.y / clip.w, clip.z / clip.w);
                    // The depth row subtracts two large terms; when the fitted
                    // depth range is tiny next to its magnitude (a wide
                    // pancake slice) f32 evaluation rounds by a few ulp of the
                    // larger term. Everything else keeps the geometric 5e-3.
                    let depth_scale = (cascade.projection.m[10] * corner.z)
                        .abs()
                        .max(cascade.projection.m[14].abs());
                    let depth_tolerance =
                        5.0e-3f32.max(4.0 * f32::EPSILON * depth_scale);
                    assert!(
                        corner_ndc.x.abs() <= 1.005
                            && corner_ndc.y.abs() <= 1.005
                            && corner_ndc.z.abs() <= 1.0 + depth_tolerance,
                        "case {case}: cascade {} corner {corner:?} ndc {corner_ndc:?} \
                         split {}..{} radius {:e} depth {:e}..{:e} fov {fov:e} aspect {aspect:e}",
                        cascade.index,
                        cascade.split_near,
                        cascade.split_far,
                        cascade.radius,
                        cascade.near,
                        cascade.far,
                    );
                }
                // The documented texel formula on the CPU fit and on the
                // matrix the GPU actually consumes.
                let size_f = size.max(1) as f32;
                assert_eq!(
                    cascade.texel_world,
                    2.0 * cascade.radius / size_f,
                    "case {case}: documented texel formula"
                );
                assert!(
                    (cascade.texel_world - (2.0 / size_f) / cascade.projection.m[0]).abs()
                        <= cascade.texel_world * 1.0e-4,
                    "case {case}: texel from the projection"
                );
                let expected = reference_shadow_parameters(
                    cascade.texel_world,
                    cascade.far - cascade.near,
                    size,
                    0.005,
                );
                // The exact pinned pair, on both parameter paths.
                assert_eq!(
                    crate::deferred::cascade_shadow_parameters(cascade, size, 0.005),
                    expected,
                    "case {case}: CPU parameter pair"
                );
                assert_eq!(
                    (
                        crate::deferred::shadow_normal_offset(cascade.texel_world),
                        crate::gpu_deferred::cascade_shadow_bias(
                            0.005,
                            cascade.texel_world,
                            cascade.far - cascade.near,
                            size
                        )
                    ),
                    expected,
                    "case {case}: GPU parameter pair"
                );
            }

            // The GPU carrier derives the same matrix, split, texel and depth
            // range from a ShadowPass fit with this scene's settings.
            let mut pass = crate::pass::ShadowPass::new(size, count)
                .with_split_lambda(config.split_lambda)
                .with_depth_padding(config.depth_padding)
                .with_stabilization(config.stabilize);
            if let Some((min, max)) = bounds {
                pass = pass.with_scene_bounds(min, max);
            }
            pass.update_cascades(&view, fov, aspect, near, far, light);
            let gpu = crate::gpu_deferred::GpuCascade::from_shadow_pass(&pass);
            assert_eq!(gpu.len(), cascades.len(), "case {case}: GPU count");
            for (gpu, cascade) in gpu.iter().zip(&cascades) {
                assert_eq!(gpu.view_projection, cascade.view_projection, "case {case}: GPU matrix");
                assert_eq!(gpu.split_far, cascade.split_far, "case {case}: GPU split");
                assert_eq!(gpu.texel_world, cascade.texel_world, "case {case}: GPU texel");
                assert_eq!(
                    gpu.depth_range,
                    (cascade.far - cascade.near).max(0.0),
                    "case {case}: GPU depth range"
                );
                assert_eq!(gpu.shadow_map_size, size, "case {case}: GPU map size");
            }

            // Reference selection from the frustum slice intervals: the scan
            // below is the brute-force form of the documented half-open rule,
            // independent of the count/clamp formulation the selectors use.
            let planes: Vec<(f32, f32)> = cascades
                .iter()
                .map(|cascade| (cascade.split_near, cascade.split_far))
                .collect();
            for cascade in &cascades {
                // The corner round trip agrees with those planes up to f32
                // rounding: a very wide slice (huge fov or aspect) has corners
                // whose world magnitude dwarfs the slice depth, so only a
                // magnitude-relative bound is meaningful.
                let corners = frustum_slice_corners(
                    &view,
                    fov,
                    aspect,
                    cascade.split_near,
                    cascade.split_far,
                );
                let magnitude = corners
                    .iter()
                    .map(|corner| corner.x.abs().max(corner.y.abs()).max(corner.z.abs()))
                    .fold(0.0f32, f32::max);
                // A corner at the coordinate clamp has lost its depth
                // entirely; there is nothing left to reconstruct.
                if magnitude >= MAX_SLICE_EXTENT {
                    continue;
                }
                let tolerance =
                    cascade.split_far.abs().max(1.0) * 1.0e-4 + magnitude * 8.0 * f32::EPSILON;
                let (near_plane, far_plane) = slice_planes(&view, fov, aspect, cascade);
                assert!(
                    (near_plane - cascade.split_near).abs() <= tolerance,
                    "case {case}: near plane {near_plane} vs {} (tolerance {tolerance})",
                    cascade.split_near
                );
                assert!(
                    (far_plane - cascade.split_far).abs() <= tolerance,
                    "case {case}: far plane {far_plane} vs {} (tolerance {tolerance})",
                    cascade.split_far
                );
            }
            // Exact boundary ownership: a split belongs to the next cascade.
            for index in 0..cascades.len().saturating_sub(1) {
                let boundary = cascades[index].split_far;
                if boundary < cascades[index + 1].split_far {
                    assert_eq!(
                        select_cascade(&cascades, boundary).unwrap().index as usize,
                        index + 1,
                        "case {case}: boundary {boundary} belongs to the next cascade"
                    );
                    let below = next_down(boundary);
                    if below >= cascades[index].split_near {
                        assert_eq!(
                            select_cascade(&cascades, below).unwrap().index as usize,
                            index,
                            "case {case}: just below {boundary}"
                        );
                    }
                }
            }
            assert_selection(&cascades, &planes, f32::INFINITY, &format!("case {case}"));
            assert_selection(&cascades, &planes, -1.0, &format!("case {case}"));

            // View rays through random pixels, clipped to the scene AABB.
            if let Some(inverse) = view.inverse() {
                let origin = inverse.transform_point(Vec3::ZERO);
                let scene = reference_scene_bounds(bounds);
                let mut hits: Vec<(Vec3, f64, f64)> = Vec::new();
                for _ in 0..4 {
                    let direction = inverse
                        .transform_vector(Vec3::new(
                            lcg(&mut state) * 2.0 - 1.0,
                            lcg(&mut state) * 2.0 - 1.0,
                            -1.0,
                        ))
                        .normalize();
                    if direction == Vec3::ZERO {
                        continue;
                    }
                    match scene {
                        Some((min, max)) => {
                            if let Some((entry, exit)) = ray_aabb(origin, direction, min, max) {
                                hits.push((direction, entry, exit));
                            }
                        }
                        None => hits.push((direction, 0.0, far.max(1.0) as f64)),
                    }
                }
                for (direction, entry, exit) in hits {
                    let span = (exit - entry).max(0.0);
                    for t in [entry, entry + span * 0.5, exit, exit + span * 0.1] {
                        let point = origin + direction * t as f32;
                        if !point.x.is_finite() || !point.y.is_finite() || !point.z.is_finite() {
                            continue;
                        }
                        let depth = -(view.transform_point(point)).z;
                        if !depth.is_finite() {
                            continue;
                        }
                        // Plane means round; skip probes sitting on a boundary.
                        let tolerance = depth.abs().max(1.0) * 1.0e-4;
                        if planes
                            .iter()
                            .any(|(_, far_plane)| (depth - far_plane).abs() <= tolerance)
                        {
                            continue;
                        }
                        assert_selection(&cascades, &planes, depth, &format!("case {case}"));
                        probes += 1;
                        let expected = reference_cascade(&planes, depth);
                        if sampled_lookup_matches_reference(&cascades, point, depth, expected) {
                            sensitive_probes += 1;
                        }
                    }
                }
            }

            // The orthographic path owns the same enclosure guarantee for its
            // rectangular prism slices.
            let ortho_bounds = (
                -scale * (0.1 + lcg(&mut state) * 100.0),
                scale * (0.1 + lcg(&mut state) * 100.0),
                -scale * (0.1 + lcg(&mut state) * 10.0),
                scale * (0.1 + lcg(&mut state) * 10.0),
            );
            let ortho = fit_cascades_orthographic(&params, &config, ortho_bounds);
            assert_eq!(ortho.len(), count as usize, "case {case}: ortho count");
            for (index, cascade) in ortho.iter().enumerate() {
                let corners = frustum_slice_corners_orthographic(
                    &view,
                    ortho_bounds,
                    cascade.split_near,
                    cascade.split_far,
                );
                for corner in corners {
                    let clip =
                        cascade.view_projection * Vec4::new(corner.x, corner.y, corner.z, 1.0);
                    assert!(clip.w > 0.0, "case {case}: ortho corner behind the light");
                    let corner_ndc = Vec3::new(clip.x / clip.w, clip.y / clip.w, clip.z / clip.w);
                    let depth_scale = (cascade.projection.m[10] * corner.z)
                        .abs()
                        .max(cascade.projection.m[14].abs());
                    let depth_tolerance =
                        5.0e-3f32.max(4.0 * f32::EPSILON * depth_scale);
                    assert!(
                        corner_ndc.x.abs() <= 1.005
                            && corner_ndc.y.abs() <= 1.005
                            && corner_ndc.z.abs() <= 1.0 + depth_tolerance,
                        "case {case}: ortho cascade {} corner {corner:?} ndc {corner_ndc:?} \
                         light-corner {:?} split {}..{} radius {:e} center {:?} depth {:e}..{:e} bounds {ortho_bounds:?}",
                        cascade.index,
                        cascade.view.transform_point(corner),
                        cascade.split_near,
                        cascade.split_far,
                        cascade.radius,
                        cascade.center,
                        cascade.near,
                        cascade.far,
                    );
                }
                assert_eq!(
                    cascade.texel_world,
                    2.0 * cascade.radius / size.max(1) as f32,
                    "case {case}: ortho texel formula"
                );
                // Splits are camera properties: both slice shapes share them.
                assert_eq!(cascade.split_near, cascades[index].split_near, "case {case}");
                assert_eq!(cascade.split_far, cascades[index].split_far, "case {case}");
            }
        }
        assert_eq!(scenes, 256);
        assert!(probes >= 256, "only {probes} selection probes ran");
        assert!(
            sensitive_probes * 4 >= probes,
            "only {sensitive_probes} of {probes} probes could tell maps apart"
        );
        println!(
            "shadow model check: {scenes} scenes, {probes} selection probes \
             ({sensitive_probes} discriminate the sampled map)"
        );
    }

    // ------------------------------------------------------------------
    // Regression pins for the extremes the model check exposed
    // ------------------------------------------------------------------

    #[test]
    fn texel_snap_never_shifts_the_center_past_half_a_texel() {
        // At large world magnitudes one f32 ulp of the light-space center can
        // be a sizeable fraction of a texel: the naive f32 snap then rounds to
        // that ulp, shifting the volume by more than the half texel the
        // enclosure proof covers. The guarded f64 snap either lands on the
        // grid within half a texel or leaves the center untouched.
        let light = Vec3::new(0.3, -1.0, 0.2);
        let direction = sanitized_light_direction(light);
        let base_view = Mat4::look_at(-direction, Vec3::ZERO, light_up(direction));
        for magnitude in [1.0e8f32, 1.0e9, 1.0e10, 1.0e11, 1.0e12, 1.0e13, 1.0e14] {
            let view = view_at(Vec3::splat(magnitude), Vec3::ZERO);
            let cascades = fit(view, 0.1, 1.0e7, light, None, 4, 1024);
            for cascade in &cascades {
                let corners = frustum_slice_corners(
                    &view,
                    FOV,
                    ASPECT,
                    cascade.split_near,
                    cascade.split_far,
                );
                let (sphere_center, _) = bounding_sphere(&corners);
                let unsnapped = base_view.transform_point(sphere_center);
                let fitted = base_view.transform_point(cascade.center);
                let texel = cascade.texel_world;
                assert!(
                    (unsnapped.x - fitted.x).abs() <= texel * 0.5,
                    "magnitude {magnitude:e} cascade {}: x shifted {} texels",
                    cascade.index,
                    (unsnapped.x - fitted.x).abs() / texel
                );
                assert!(
                    (unsnapped.y - fitted.y).abs() <= texel * 0.5,
                    "magnitude {magnitude:e} cascade {}: y shifted {} texels",
                    cascade.index,
                    (unsnapped.y - fitted.y).abs() / texel
                );
            }
        }
    }

    #[test]
    fn bounding_sphere_covers_diagonal_corners_at_the_slice_extent() {
        // Eight corners on the box diagonals: the true radius is sqrt(3) times
        // the per-axis extent. Clamping the radius at the axis extent cut the
        // sphere short of those corners.
        let mut corners = [Vec3::ZERO; 8];
        for (index, corner) in corners.iter_mut().enumerate() {
            *corner = Vec3::new(
                if index & 1 == 0 { -MAX_SLICE_EXTENT } else { MAX_SLICE_EXTENT },
                if index & 2 == 0 { -MAX_SLICE_EXTENT } else { MAX_SLICE_EXTENT },
                if index & 4 == 0 { -MAX_SLICE_EXTENT } else { MAX_SLICE_EXTENT },
            );
        }
        let (center, radius) = bounding_sphere(&corners);
        assert_eq!(center, Vec3::ZERO);
        for corner in corners {
            let distance = (corner - center).length();
            assert!(
                distance <= radius,
                "corner at {distance:e} outside radius {radius:e}"
            );
        }
    }

    #[test]
    fn cascades_enclose_slices_at_the_slice_extent_limit() {
        // far = MAX_SLICE_EXTENT: corners sit at the documented coordinate
        // clamp while their view-space depth is several slice extents, so a
        // depth clamp at the extent itself cut the ortho range short.
        let view = view_at(Vec3::splat(1.0e6), Vec3::ZERO);
        let cascades = fit(view, 0.1, 1.0e30, Vec3::new(0.3, -1.0, 0.2), None, 4, 1024);
        for cascade in &cascades {
            let corners = frustum_slice_corners(
                &view,
                FOV,
                ASPECT,
                cascade.split_near,
                cascade.split_far,
            );
            for corner in corners {
                assert_contains(cascade, corner, 5.0e-3);
            }
        }
    }

    #[test]
    fn lateral_volume_center_survives_a_scene_aabb_far_from_a_tiny_cascade() {
        // A caster box reaching the slice-extent clamp pushes the light eye
        // ~1e30 away while the cascade itself is ~tens of units wide.
        // Computing the lateral translation as `-row * eye` cancels two huge
        // f32 terms and loses the cascade; anchoring it at the fitted center
        // keeps every slice corner inside.
        let view = view_at(Vec3::new(0.0, 0.0, 50.0), Vec3::ZERO);
        let params = CascadeParams {
            view,
            fov_y: FOV,
            aspect: ASPECT,
            near: 0.1,
            far: 100.0,
            light_direction: Vec3::new(0.3, -1.0, 0.2),
            scene_bounds: Some((Vec3::splat(-1.0e30), Vec3::splat(1.0e30))),
        };
        let config = CascadeConfig {
            cascade_count: 3,
            shadow_map_size: 512,
            ..Default::default()
        };
        let ortho_bounds = (-10.0, 10.0, -10.0, 10.0);
        let ortho = fit_cascades_orthographic(&params, &config, ortho_bounds);
        for cascade in &ortho {
            let corners = frustum_slice_corners_orthographic(
                &view,
                ortho_bounds,
                cascade.split_near,
                cascade.split_far,
            );
            for corner in corners {
                assert_contains(cascade, corner, 5.0e-3);
            }
        }
    }

    // ------------------------------------------------------------------
    // Hostile camera inputs
    // ------------------------------------------------------------------

    #[test]
    fn hostile_camera_falls_back_to_the_documented_policy_without_panicking() {
        let hostile_views = [
            Mat4 { m: [f32::NAN; 16] },
            view_at(Vec3::new(f32::NAN, 1.0, 2.0), Vec3::ZERO),
            view_at(Vec3::new(f32::INFINITY, 0.0, 0.0), Vec3::new(1.0, 0.0, 0.0)),
            Mat4::identity().scale(Vec3::splat(0.0)),
        ];
        for (case, view) in hostile_views.into_iter().enumerate() {
            let params = CascadeParams {
                view,
                fov_y: f32::NAN,
                aspect: f32::NAN,
                near: f32::NAN,
                far: f32::NEG_INFINITY,
                light_direction: Vec3::splat(f32::NAN),
                scene_bounds: Some((Vec3::splat(f32::NAN), Vec3::splat(f32::INFINITY))),
            };
            let cascades = fit_cascades(
                &params,
                &CascadeConfig {
                    cascade_count: 3,
                    shadow_map_size: 4,
                    ..Default::default()
                },
            );
            assert_eq!(cascades.len(), 3, "case {case}");
            // Documented fallbacks: a non-invertible view falls back to
            // identity, non-finite lens values are clamped, and every
            // published matrix stays finite.
            let corners = frustum_slice_corners(&view, f32::NAN, f32::NAN, f32::NAN, f32::NAN);
            assert!(
                corners.iter().all(|corner| corner.x.is_finite()
                    && corner.y.is_finite()
                    && corner.z.is_finite()),
                "case {case}: corners"
            );
            for cascade in &cascades {
                assert!(
                    cascade.view_projection.m.iter().all(|value| value.is_finite()),
                    "case {case}: non-finite matrix"
                );
                assert!(cascade.radius.is_finite() && cascade.radius > 0.0, "case {case}");
                assert!(
                    cascade.texel_world.is_finite() && cascade.texel_world > 0.0,
                    "case {case}"
                );
                assert!(
                    cascade.near.is_finite()
                        && cascade.far.is_finite()
                        && cascade.far > cascade.near,
                    "case {case}"
                );
                assert!(
                    cascade.center.x.is_finite()
                        && cascade.center.y.is_finite()
                        && cascade.center.z.is_finite(),
                    "case {case}"
                );
            }
            // The documented selection rule counts boundaries at or below the
            // depth: a NaN depth is before every boundary, +inf past all.
            assert_eq!(
                select_cascade(&cascades, f32::NAN).unwrap().index,
                0,
                "case {case}: NaN depth"
            );
            assert_eq!(
                select_cascade(&cascades, f32::NEG_INFINITY).unwrap().index,
                0,
                "case {case}: before"
            );
            assert_eq!(
                select_cascade(&cascades, f32::INFINITY).unwrap().index,
                2,
                "case {case}: past"
            );
            // Sampling a NaN receiver is outside every volume: lit, no panic.
            let shadow = crate::deferred::ShadowCascades::new(4, 3);
            assert_eq!(
                shadow.directional_factor_at_depth(Vec3::splat(f32::NAN), 0.005, f32::NAN),
                1.0,
                "case {case}: NaN sample"
            );
        }
        // Zero light direction falls back to the documented default instead
        // of producing a degenerate basis.
        let view = view_at(Vec3::ZERO, Vec3::new(0.0, 0.0, -1.0));
        let params = |light_direction| CascadeParams {
            view,
            fov_y: FOV,
            aspect: ASPECT,
            near: 0.1,
            far: 100.0,
            light_direction,
            scene_bounds: None,
        };
        let config = CascadeConfig {
            cascade_count: 2,
            ..Default::default()
        };
        assert_eq!(
            fit_cascades(&params(Vec3::ZERO), &config),
            fit_cascades(&params(Vec3::new(0.5, 0.8, 0.3)), &config)
        );
    }}



