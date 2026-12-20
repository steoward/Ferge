//! Deferred rendering targets and the software passes that fill them.
//!
//! The pipeline is the classic RAGE-style split:
//! `ShadowPass` -> `GeometryPass` -> `LightingPass` -> `PostProcessPass`.
//! Targets live on a [`DeferredFrame`] owned by the [`Renderer`], so the four
//! passes compose automatically when added in that order.
//!
//! Everything is CPU-side and deterministic; the output can be inspected
//! pixel by pixel, which is what the tests below do.
//!
//! # Skinning
//!
//! [`RenderObject`] carries no bone palette, so objects submitted through the
//! renderer render in bind pose. A skinned draw is submitted to the frame
//! directly with [`DeferredFrame::submit_skinned`] and a [`SkinnedObject`],
//! which pairs a mesh with the current-pose bone palette. Each vertex is
//! skinned with linear blend skinning, `v' = Σ w_i * (M_i * v)`, where `M_i` is
//! `bone_palette[bone_indices[i]]`: the weighted matrices are summed and the
//! sum is applied to position, normal, tangent and bitangent, exactly like the
//! GPU geometry shader's `skin_mat * local_pos` (the normal is then
//! renormalised, the GPU normalises after interpolation instead).
//!
//! One hostile-input rule, matching the animation crate's reference skinning
//! plus a finiteness check on the palette:
//!
//! - a weight that is non-finite or `<= 0` is ignored;
//! - a bone index outside the palette is ignored;
//! - a palette matrix with a non-finite element is ignored (treated as
//!   missing);
//! - the remaining weights are renormalised (in `f64`) into a convex
//!   combination;
//! - if no influence remains - a zero-weight vertex, an empty palette, every
//!   index out of range - the vertex keeps its bind-pose attributes.
//!
//! The GPU shader clamps instead (index into the palette, weight into
//! `[0, 1]`) and does not renormalise; for well-formed assets (indices in
//! range, weights summing to one) both compute the same sum. An empty or
//! all-identity palette is a no-op, so a static object is bit-identical to the
//! unskinned path, and [`SkinnedObject::world_bounds`] recomputes bounds from
//! the skinned positions. Every software shadow map (single-map and cascaded
//! directional, spot, point cube) rasterises skinned casters through the same
//! palette, so a posed caster casts its posed shadow.
//!
//! The GPU shadow vertex program has no bone inputs, so the GPU shadow passes
//! are fed CPU-posed copies of the skinned vertices: `gpu_deferred` poses each
//! skinned object once per frame with [`skinned_position`] (the same linear
//! blend skinning and hostile-input rule as above) before rasterising any
//! shadow map, while the G-buffer keeps the GPU skinning path. Both paths
//! therefore cast the current pose, and the geometry pass remains the parity
//! reference they share.
//!
//! # Limitations
//!
//! - Particles are composited by [`DeferredFrame::render_particles`] at the
//!   end of the lighting pass, not by the geometry pass: submitted instances
//!   are sorted back to front and depth-tested against the opaque G-buffer
//!   without writing depth. The queue is consumed by that pass, so one
//!   submission draws exactly once.

use std::collections::{HashMap, HashSet};
use std::ops::{Deref, DerefMut};
use std::panic::{catch_unwind, resume_unwind, AssertUnwindSafe};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock};

use parking_lot::{Condvar, Mutex, RwLock};

use ow_math::{Mat4, Vec2, Vec3, Vec4};

use crate::camera::{Camera, CameraType};
use crate::light::{Light, LightType};
use crate::material::{Material, MaterialProperty, Texture};
use crate::mesh::{Mesh, Vertex};
use crate::particles::{
    sort_instances_back_to_front, ParticleInstance, ParticleQuadVertex, ParticleSystem,
};
use crate::pass::PostProcessEffect;
use crate::renderer::{Frustum, Renderer};
use crate::shadow_map::{
    fit_cascades, fit_cascades_orthographic, select_cascade, Cascade, CascadeConfig, CascadeParams,
};

/// Number of bloom mip levels kept by the post stack.
///
/// The GPU post chain has exactly two bloom targets (half and quarter
/// resolution), so the software chain keeps the same two.
pub const BLOOM_MIPS: usize = 2;

/// Hard cap on the directional shadow cascades a [`DeferredFrame`] keeps.
///
/// [`crate::pass::ShadowPass`] accepts any count, but each cascade owns a full
/// depth map, so the deferred frame bounds the vector to keep memory finite.
pub const MAX_SHADOW_CASCADES: u32 = crate::shadow_map::MAX_CASCADES;

// ---------------------------------------------------------------------------
// Targets
// ---------------------------------------------------------------------------

/// HDR color target.
#[derive(Debug, Clone)]
pub struct RenderTarget {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<Vec4>,
}

impl RenderTarget {
    pub fn new(width: u32, height: u32, clear: Vec4) -> Self {
        let width = width.max(1);
        let height = height.max(1);
        Self {
            width,
            height,
            pixels: vec![clear; (width * height) as usize],
        }
    }

    pub fn clear(&mut self, color: Vec4) {
        self.pixels.fill(color);
    }

    #[inline]
    pub fn get(&self, x: u32, y: u32) -> Vec4 {
        if x < self.width && y < self.height {
            self.pixels[(y * self.width + x) as usize]
        } else {
            Vec4::new(0.0, 0.0, 0.0, 0.0)
        }
    }

    #[inline]
    pub fn set(&mut self, x: u32, y: u32, value: Vec4) {
        if x < self.width && y < self.height {
            self.pixels[(y * self.width + x) as usize] = value;
        }
    }

    pub fn resize(&mut self, width: u32, height: u32, clear: Vec4) {
        if self.width != width.max(1) || self.height != height.max(1) {
            *self = Self::new(width, height, clear);
        } else {
            self.clear(clear);
        }
    }
}

/// Depth buffer, cleared to `1.0` (far).
#[derive(Debug, Clone)]
pub struct DepthTarget {
    pub width: u32,
    pub height: u32,
    pub depth: Vec<f32>,
}

impl DepthTarget {
    pub fn new(width: u32, height: u32) -> Self {
        let width = width.max(1);
        let height = height.max(1);
        Self {
            width,
            height,
            depth: vec![1.0; (width * height) as usize],
        }
    }

    pub fn clear(&mut self) {
        self.depth.fill(1.0);
    }

    #[inline]
    pub fn get(&self, x: u32, y: u32) -> f32 {
        if x < self.width && y < self.height {
            self.depth[(y * self.width + x) as usize]
        } else {
            1.0
        }
    }

    /// Writes `value` when it is closer than the stored depth.
    #[inline]
    pub fn test_and_set(&mut self, x: u32, y: u32, value: f32) -> bool {
        if x >= self.width || y >= self.height || !(0.0..=1.0).contains(&value) {
            return false;
        }
        let index = (y * self.width + x) as usize;
        if value < self.depth[index] {
            self.depth[index] = value;
            true
        } else {
            false
        }
    }
}

/// Geometry buffer: albedo+roughness, normal+metallic, world position, depth.
///
/// This is the software reference G-buffer. The GPU G-buffer
/// ([`crate::gpu_deferred`]) carries one extra colour attachment the software
/// path does not: per-pixel motion vectors (previous-minus-current UV, the
/// previous view depth and a validity flag) consumed by the GPU-only TAA
/// resolve. The parity harness compares attachments 0-2, which both paths
/// share.
#[derive(Debug, Clone)]
pub struct GBuffer {
    pub width: u32,
    pub height: u32,
    pub albedo: RenderTarget,
    pub normal: RenderTarget,
    pub position: RenderTarget,
    pub depth: DepthTarget,
}

impl GBuffer {
    pub fn new(width: u32, height: u32) -> Self {
        let width = width.max(1);
        let height = height.max(1);
        Self {
            width,
            height,
            albedo: RenderTarget::new(width, height, Vec4::new(0.0, 0.0, 0.0, 0.5)),
            normal: RenderTarget::new(width, height, Vec4::new(0.0, 0.0, 1.0, 0.0)),
            position: RenderTarget::new(width, height, Vec4::new(0.0, 0.0, 0.0, 1.0)),
            depth: DepthTarget::new(width, height),
        }
    }

    pub fn clear(&mut self) {
        self.albedo.clear(Vec4::new(0.0, 0.0, 0.0, 0.5));
        self.normal.clear(Vec4::new(0.0, 0.0, 1.0, 0.0));
        self.position.clear(Vec4::new(0.0, 0.0, 0.0, 1.0));
        self.depth.clear();
    }

    /// Pixels with geometry written.
    pub fn occupied(&self) -> usize {
        self.depth.depth.iter().filter(|d| **d < 1.0).count()
    }
}

/// Directional shadow map with PCF sampling.
#[derive(Debug, Clone)]
pub struct ShadowMap {
    pub size: u32,
    pub depth: Vec<f32>,
    pub light_view_proj: Mat4,
    /// World size of one texel of the light volume this map was fitted with.
    ///
    /// Set by the fit ([`DeferredFrame::render_shadows`],
    /// [`DeferredFrame::update_cascades`]); `0.0` means "unknown", which the
    /// receiver offset floors at [`MIN_SHADOW_NORMAL_OFFSET`].
    pub texel_world: f32,
}

impl ShadowMap {
    pub fn new(size: u32) -> Self {
        let size = size.max(1);
        Self {
            size,
            depth: vec![1.0; (size * size) as usize],
            light_view_proj: Mat4::identity(),
            texel_world: 0.0,
        }
    }

    pub fn ensure_size(&mut self, size: u32) {
        let size = size.max(1);
        if self.size != size {
            *self = Self::new(size);
        } else {
            self.depth.fill(1.0);
        }
    }

    #[inline]
    pub fn get(&self, x: u32, y: u32) -> f32 {
        if x < self.size && y < self.size {
            self.depth[(y * self.size + x) as usize]
        } else {
            1.0
        }
    }

    #[inline]
    pub fn test_and_set(&mut self, x: u32, y: u32, value: f32) -> bool {
        if x >= self.size || y >= self.size || !(0.0..=1.0).contains(&value) {
            return false;
        }
        let index = (y * self.size + x) as usize;
        if value < self.depth[index] {
            self.depth[index] = value;
            true
        } else {
            false
        }
    }

    /// Projects a world position into shadow-map UV space and normalized depth.
    pub fn project(&self, world: Vec3) -> Option<(f32, f32, f32)> {
        let clip = self.light_view_proj * Vec4::new(world.x, world.y, world.z, 1.0);
        if clip.w <= 1.0e-5 {
            return None;
        }
        let inv_w = 1.0 / clip.w;
        let ndc = Vec3::new(clip.x * inv_w, clip.y * inv_w, clip.z * inv_w);
        let u = (ndc.x + 1.0) * 0.5;
        let v = (1.0 - ndc.y) * 0.5;
        let depth = (ndc.z + 1.0) * 0.5;
        if !(0.0..=1.0).contains(&u) || !(0.0..=1.0).contains(&v) || !(0.0..=1.0).contains(&depth) {
            return None;
        }
        Some((u, v, depth))
    }

    /// Fraction of shadow texels that contain an occluder.
    pub fn occluded_fraction(&self) -> f32 {
        let written = self.depth.iter().filter(|d| **d < 1.0).count();
        written as f32 / self.depth.len().max(1) as f32
    }

    /// PCF shadow test: true when the world point is visible from the light.
    ///
    /// Binary `>= 5 of 9` majority, matching the GPU point/spot shaders. The
    /// directional light uses [`ShadowMap::directional_factor`] instead.
    pub fn is_lit(&self, world: Vec3, bias: f32) -> bool {
        let Some((u, v, depth)) = self.project(world) else {
            return true;
        };
        let x = (u * self.size as f32) as i32;
        let y = (v * self.size as f32) as i32;
        // `size` is a public field: a hand-built empty map degrades to "lit"
        // through the bounds-guarded `get` instead of panicking in `clamp`.
        let last = self.size.saturating_sub(1) as i32;
        let mut lit_samples = 0;
        let mut total = 0;
        for dy in -1..=1 {
            for dx in -1..=1 {
                // GL samples the shadow map with CLAMP_TO_EDGE: an
                // out-of-range tap repeats the border texel.
                let sx = (x + dx).clamp(0, last) as u32;
                let sy = (y + dy).clamp(0, last) as u32;
                if depth - bias <= self.get(sx, sy) {
                    lit_samples += 1;
                }
                total += 1;
            }
        }
        lit_samples * 2 >= total
    }

    /// Fractional 3x3 PCF for the directional light.
    ///
    /// Mirrors the GPU directional shader: the nine taps are spaced 1.5
    /// texels apart and the result is the fraction that passed the depth
    /// test (`lit / 9`), so penumbrae are soft instead of binary. Taps clamp
    /// to the edge texel like `GL_CLAMP_TO_EDGE`.
    pub fn directional_factor(&self, world: Vec3, bias: f32) -> f32 {
        let Some((u, v, depth)) = self.project(world) else {
            return 1.0;
        };
        let size = self.size as f32;
        // Same hand-built-empty-map guard as `is_lit`: keep the clamp range
        // non-empty, then let the bounds-guarded `get` return "lit".
        let last = (size - 1.0).max(0.0);
        let x = u * size;
        let y = v * size;
        let mut lit = 0.0;
        for dy in -1..=1 {
            for dx in -1..=1 {
                let sx = (x + dx as f32 * 1.5).floor().clamp(0.0, last) as u32;
                let sy = (y + dy as f32 * 1.5).floor().clamp(0.0, last) as u32;
                if depth - bias <= self.get(sx, sy) {
                    lit += 1.0;
                }
            }
        }
        lit / 9.0
    }
}

/// Six-face shadow map for one point light.
#[derive(Debug, Clone)]
pub struct CubeShadowMap {
    pub faces: [ShadowMap; 6],
    pub position: Vec3,
    pub far: f32,
}

impl CubeShadowMap {
    pub fn new(size: u32) -> Self {
        Self {
            faces: std::array::from_fn(|_| ShadowMap::new(size)),
            position: Vec3::ZERO,
            far: 100.0,
        }
    }

    pub fn ensure_size(&mut self, size: u32) {
        for face in &mut self.faces {
            face.ensure_size(size);
        }
    }

    /// Installs the six face view-projections for a light at `position`.
    pub fn set_position(&mut self, position: Vec3, near: f32, far: f32) {
        self.position = position;
        self.far = far.max(near + 0.01);
        let matrices = crate::gpu_deferred::cube_face_view_projections(position, near, self.far);
        for (face, matrix) in self.faces.iter_mut().zip(matrices) {
            face.light_view_proj = matrix;
        }
    }

    /// PCF shadow test for a world point, mirroring the GPU cube shader: nine
    /// taps offset in direction space by `0.004` along the face
    /// tangent/bitangent, each compared against the cube depth its direction
    /// hits, and a `>= 5 of 9` majority.
    pub fn is_lit(&self, world: Vec3, bias: f32) -> bool {
        let offset = world - self.position;
        let distance = offset.length();
        if distance >= self.far || distance < 1.0e-5 {
            return true;
        }
        let direction = offset / distance;
        let face = crate::gpu_deferred::cube_face_for_direction(direction);
        // Fragment depth comes straight from clip space like the shader:
        // only a `w <= 0` guard, no uv/depth bounds rejection.
        let clip = self.faces[face].light_view_proj * Vec4::new(world.x, world.y, world.z, 1.0);
        if clip.w <= 0.0 {
            return true;
        }
        let fragment_depth = (clip.z / clip.w) * 0.5 + 0.5;
        let helper = if direction.y.abs() > 0.99 {
            Vec3::new(0.0, 0.0, 1.0)
        } else {
            Vec3::new(0.0, 1.0, 0.0)
        };
        let tangent = helper.cross(direction).normalize();
        let bitangent = direction.cross(tangent);
        let mut lit = 0;
        for y in -1..=1 {
            for x in -1..=1 {
                let sample_direction =
                    (direction + (tangent * x as f32 + bitangent * y as f32) * 0.004).normalize();
                let (sample_face, s, t) = cube_face_uv(sample_direction);
                let map = &self.faces[sample_face];
                // CPU face rows are stored top-down (`v = 1 - t`), the flip of
                // the GL cube-map `t`; sample the same texel `texture()` would.
                // `size` is a public field, so a hand-built zero-size map must
                // degrade to "lit" through the guarded `get` instead of
                // underflowing `size - 1` in a debug build.
                let last = map.size.saturating_sub(1);
                let tx = ((s * map.size as f32) as u32).min(last);
                let ty = (((1.0 - t) * map.size as f32) as u32).min(last);
                if fragment_depth - bias <= map.get(tx, ty) {
                    lit += 1;
                }
            }
        }
        lit >= 5
    }

    /// Face, texture coordinates and normalised depth of a world point, used
    /// to cross-check the GPU cube readback.
    pub fn project(&self, world: Vec3) -> Option<(usize, f32, f32, f32)> {
        let relative = world - self.position;
        if relative.length() >= self.far {
            return None;
        }
        let face = crate::gpu_deferred::cube_face_for_direction(relative);
        let (u, v, depth) = self.faces[face].project(world)?;
        Some((face, u, v, depth))
    }
}

/// OpenGL cube-map `(face, s, t)` for a direction.
///
/// Mirrors the GL `(sc, tc)` table (the same mapping as
/// [`crate::gpu_deferred::cube_face_axes`]); `s` and `t` are ordinary texture
/// coordinates in `0..=1`.
pub fn cube_face_uv(direction: Vec3) -> (usize, f32, f32) {
    let (x, y, z) = (direction.x, direction.y, direction.z);
    let (ax, ay, az) = (x.abs(), y.abs(), z.abs());
    if ax >= ay && ax >= az {
        if x >= 0.0 {
            (0, (-z / ax + 1.0) * 0.5, (-y / ax + 1.0) * 0.5)
        } else {
            (1, (z / ax + 1.0) * 0.5, (-y / ax + 1.0) * 0.5)
        }
    } else if ay >= az {
        if y >= 0.0 {
            (2, (x / ay + 1.0) * 0.5, (z / ay + 1.0) * 0.5)
        } else {
            (3, (x / ay + 1.0) * 0.5, (-z / ay + 1.0) * 0.5)
        }
    } else if z >= 0.0 {
        (4, (x / az + 1.0) * 0.5, (-y / az + 1.0) * 0.5)
    } else {
        (5, (-x / az + 1.0) * 0.5, (-y / az + 1.0) * 0.5)
    }
}

/// HDR lighting plus the bloom mip chain and the final LDR image.
#[derive(Debug, Clone)]
pub struct PostTargets {
    pub bloom: Vec<RenderTarget>,
    pub final_target: RenderTarget,
    /// Reused working image; avoids a per-frame allocation.
    pub hdr: Vec<Vec4>,
    /// Reused FXAA output, swapped with `hdr` after the pass.
    pub fxaa_out: Vec<Vec4>,
    /// Reused FXAA luma cache.
    pub luma: Vec<f32>,
}

impl PostTargets {
    pub fn new(width: u32, height: u32) -> Self {
        let mut bloom = Vec::with_capacity(BLOOM_MIPS);
        let mut w = (width / 2).max(1);
        let mut h = (height / 2).max(1);
        for _ in 0..BLOOM_MIPS {
            bloom.push(RenderTarget::new(w, h, Vec4::ZERO));
            w = (w / 2).max(1);
            h = (h / 2).max(1);
        }
        let pixels = width.max(1) as usize * height.max(1) as usize;
        Self {
            bloom,
            final_target: RenderTarget::new(width, height, Vec4::ZERO),
            hdr: vec![Vec4::ZERO; pixels],
            fxaa_out: vec![Vec4::ZERO; pixels],
            luma: vec![0.0; pixels],
        }
    }

    pub fn resize(&mut self, width: u32, height: u32) {
        if self.final_target.width != width.max(1) || self.final_target.height != height.max(1) {
            *self = Self::new(width, height);
        } else {
            for mip in &mut self.bloom {
                mip.clear(Vec4::ZERO);
            }
            self.final_target.clear(Vec4::ZERO);
        }
    }
}

/// Runs `f` with object-submission view culling set to `enabled`, restoring
/// the caller's setting afterwards (also when `f` panics).
///
/// The render pipeline executes passes sequentially, so scoping the
/// renderer-wide flag is safe, and nested scopes restore the previous value.
/// The split it expresses is deliberate: the camera geometry submission is the
/// only place where the camera frustum is the right volume
/// ([`DeferredFrame::render_geometry`]), while every shadow enumeration runs
/// inside an `enabled = false` scope ([`DeferredFrame::render_shadows`])
/// because casters outside the view must still reach the light volumes.
fn with_culling<T>(renderer: &Renderer, enabled: bool, f: impl FnOnce() -> T) -> T {
    let _scope = CullingScope::new(renderer, enabled);
    f()
}

/// The RAII half of [`with_culling`]: sets the flag on construction and
/// restores the previous value on drop.
struct CullingScope<'a> {
    renderer: &'a Renderer,
    previous: bool,
}

impl<'a> CullingScope<'a> {
    fn new(renderer: &'a Renderer, enabled: bool) -> Self {
        let previous = renderer.culling_enabled();
        renderer.set_culling_enabled(enabled);
        Self { renderer, previous }
    }
}

impl Drop for CullingScope<'_> {
    fn drop(&mut self) {
        self.renderer.set_culling_enabled(self.previous);
    }
}

/// World-space bounding sphere of `mesh` drawn with `transform`.
///
/// Mirrors the renderer's submission test (`renderer::world_bounding_sphere`,
/// private to that module): the largest axis scale keeps the sphere
/// conservative under rotation and non-uniform scale, and an untrusted radius
/// or scale becomes `+infinity`, so the object is never dropped. Used only
/// when the caller has not enabled the renderer's own culling counters - the
/// camera submission is culled either way.
fn world_bounding_sphere(mesh: &Mesh, transform: &Mat4) -> (Vec3, f32) {
    let (center, radius) = mesh.bounding_sphere;
    let m = &transform.m;
    let column_length = |column: usize| {
        Vec3::new(m[column * 4], m[column * 4 + 1], m[column * 4 + 2]).length()
    };
    let scale = column_length(0).max(column_length(1)).max(column_length(2));
    let world_center = transform.transform_point(center);
    let world_radius = if radius.is_finite() && scale.is_finite() {
        let world = radius.max(0.0) * scale;
        if world.is_finite() {
            world
        } else {
            f32::INFINITY
        }
    } else {
        f32::INFINITY
    };
    (world_center, world_radius)
}

/// Identity of one submitted object for the geometry pass's cull mask.
///
/// View culling is a pure function of the mesh's bounding sphere and the
/// object transform ([`crate::renderer::Frustum::intersects_sphere`] on the
/// world bound), so two objects with equal keys always receive the same
/// decision. The banded rasterisation can therefore reuse the decision of one
/// culled enumeration instead of testing (and counting) the same object again
/// in every band.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct ObjectCullKey {
    bound: [u32; 4],
    transform: [u32; 16],
}

impl ObjectCullKey {
    fn new(mesh: &Mesh, transform: &Mat4) -> Self {
        let (center, radius) = mesh.bounding_sphere;
        Self {
            bound: [
                center.x.to_bits(),
                center.y.to_bits(),
                center.z.to_bits(),
                radius.to_bits(),
            ],
            transform: transform.m.map(f32::to_bits),
        }
    }
}

/// Enumerates the casters of a shadow pass, which are tested against the light
/// volumes and never the camera frustum.
///
/// [`DeferredFrame::render_shadows`] enters this code with view culling
/// disabled and restores the caller's setting on return; the assertion catches
/// a future path that reaches a shadow enumeration without that scope.
fn for_each_shadow_object<F>(renderer: &Renderer, f: F)
where
    F: FnMut(&Mesh, Option<&Material>, Mat4),
{
    debug_assert!(
        !renderer.culling_enabled(),
        "shadow casters are enumerated against the light volumes, not the camera frustum"
    );
    renderer.for_each_object(f);
}

/// Logical worker count used to split per-pixel passes.
///
/// Cached once per process: the value cannot change at runtime and the
/// lighting/post passes ask for it many times per frame.
fn worker_bands() -> usize {
    use std::sync::OnceLock;
    static BANDS: OnceLock<usize> = OnceLock::new();
    *BANDS.get_or_init(|| {
        std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(4)
            .max(1)
    })
}

/// OS threads the band pool has spawned so far (test-only pin counter).
#[cfg(test)]
static BAND_THREADS_SPAWNED: AtomicUsize = AtomicUsize::new(0);

/// Threads spawned by the band pool so far (test-only pin counter).
#[cfg(test)]
fn band_threads_spawned() -> usize {
    BAND_THREADS_SPAWNED.load(Ordering::Relaxed)
}

/// One band execution: the band index and the worker thread that ran it.
#[cfg(test)]
type BandRun = (usize, std::thread::ThreadId);

/// One job submitted to the band pool: its band count and the executions of
/// its bands, in the order the workers finished them.
#[cfg(test)]
type PoolJobRuns = (usize, Vec<BandRun>);

#[cfg(test)]
thread_local! {
    /// Jobs this thread submitted to the band pool, in submission order.
    /// Thread-local on the submitter, so tests running in parallel cannot
    /// pollute each other's record.
    static POOL_BAND_RUNS: std::cell::RefCell<Vec<PoolJobRuns>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

/// Takes the band executions recorded for jobs this thread submitted.
#[cfg(test)]
fn take_pool_band_runs() -> Vec<PoolJobRuns> {
    POOL_BAND_RUNS.with(|log| std::mem::take(&mut *log.borrow_mut()))
}

/// The process-wide band pool, created by the first banded pass.
fn band_pool() -> &'static BandPool {
    static POOL: OnceLock<BandPool> = OnceLock::new();
    POOL.get_or_init(|| BandPool::new(worker_bands()))
}

thread_local! {
    /// True on a band-pool worker. A banded call made from there runs inline:
    /// the pool owns one job at a time and that job is the one the worker is
    /// already running, so waiting for it would deadlock.
    static IS_BAND_WORKER: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Persistent worker pool feeding every banded software pass.
///
/// The bands of a pass are disjoint slices of one output, so they run
/// concurrently and each writes only its own pixels. The pool is created once
/// per process and later passes only install a job; workers live for the
/// process lifetime. One caller owns the pool at a time (renders are
/// sequential in practice); concurrent callers queue instead of clobbering the
/// shared job slot.
struct BandPool {
    shared: Arc<BandPoolShared>,
}

struct BandPoolShared {
    state: Mutex<BandState>,
    /// Signals workers that a job was installed.
    work: Condvar,
    /// Signals the owning caller that every band finished.
    done: Condvar,
    /// Signals queued callers that the pool is free again.
    idle: Condvar,
}

struct BandState {
    /// Installed job; `None` between jobs.
    job: Option<BandJob>,
    /// Bands handed out so far; `next_band..bands` still have to run.
    next_band: usize,
    /// Bands in the current job.
    bands: usize,
    /// Bands still running.
    remaining: usize,
    /// First panic payload raised by a band, re-raised by the caller.
    panic: Option<Box<dyn std::any::Any + Send>>,
    /// True while a caller owns the pool.
    active: bool,
    /// Bands the workers finished for the installed job, as
    /// `(band, worker thread)`. Test-only: the pool pins prove the bands
    /// really ran on workers instead of inline on the caller.
    #[cfg(test)]
    runs: Vec<BandRun>,
}

/// A type-erased band job borrowed from the caller that installed it.
#[derive(Clone, Copy)]
struct BandJob {
    /// Monomorphised trampoline for the job's element and closure types.
    run: unsafe fn(*mut (), usize, usize, usize),
    /// Pointer to the caller's [`BandJobCtx`].
    ctx: *mut (),
    /// Elements per band.
    chunk: usize,
    /// Elements in the whole slice.
    total: usize,
}

// SAFETY: the pointers are only dereferenced by workers while the pool reports
// the job running, and the caller that installed it keeps the slice and the
// closure alive until every band has finished (see `BandPool::run`).
unsafe impl Send for BandJob {}

/// Borrowed inputs of one [`BandJob`], owned by the waiting caller's stack.
struct BandJobCtx<T, F> {
    data: *mut T,
    f: *const F,
}

/// Runs one band of an installed job.
///
/// # Safety
///
/// `ctx` must point at the `BandJobCtx<T, F>` of the job currently installed in
/// the pool (same `T` and `F`), `band` must be below the job's band count, and
/// the caller of [`BandPool::run`] must keep the slice and closure alive until
/// the pool reports the job complete.
unsafe fn run_band<T, F>(ctx: *mut (), band: usize, chunk: usize, total: usize)
where
    T: Send,
    F: Fn(usize, usize, &mut [T]) + Sync,
{
    // SAFETY: guaranteed by the caller, see the function docs.
    let ctx = unsafe { &*ctx.cast::<BandJobCtx<T, F>>() };
    let offset = band * chunk;
    let len = chunk.min(total - offset);
    // SAFETY: bands cover disjoint ranges of the caller's slice, which stays
    // alive and is not otherwise accessed until the job completes.
    let part = unsafe { std::slice::from_raw_parts_mut(ctx.data.add(offset), len) };
    // SAFETY: the caller keeps the closure alive for the whole job.
    let f = unsafe { &*ctx.f };
    f(band, offset, part);
}

/// Body of one band worker: drains the installed job band by band, then parks
/// until the next job.
fn band_worker(shared: Arc<BandPoolShared>) {
    IS_BAND_WORKER.with(|flag| flag.set(true));
    loop {
        let (job, band) = {
            let mut state = shared.state.lock();
            while state.next_band >= state.bands {
                shared.work.wait(&mut state);
            }
            let job = state
                .job
                .expect("a band is available only while a job is installed");
            let band = state.next_band;
            state.next_band += 1;
            (job, band)
        };
        let result = catch_unwind(AssertUnwindSafe(|| {
            // SAFETY: the owning caller keeps the job's context alive until
            // every band reports completion; this is one of its bands.
            unsafe { (job.run)(job.ctx, band, job.chunk, job.total) }
        }));
        let mut state = shared.state.lock();
        #[cfg(test)]
        state.runs.push((band, std::thread::current().id()));
        if let Err(payload) = result {
            if state.panic.is_none() {
                state.panic = Some(payload);
            }
        }
        state.remaining -= 1;
        if state.remaining == 0 {
            shared.done.notify_all();
        }
    }
}

impl BandPool {
    fn new(workers: usize) -> Self {
        let workers = workers.max(1);
        let shared = Arc::new(BandPoolShared {
            state: Mutex::new(BandState {
                job: None,
                next_band: 0,
                bands: 0,
                remaining: 0,
                panic: None,
                active: false,
                #[cfg(test)]
                runs: Vec::new(),
            }),
            work: Condvar::new(),
            done: Condvar::new(),
            idle: Condvar::new(),
        });
        for index in 0..workers {
            let shared = Arc::clone(&shared);
            // The pool lives for the process lifetime, so the handles are
            // detached: a worker exits with the process, never with the pool.
            std::thread::Builder::new()
                .name(format!("ow-render-band-{index}"))
                .spawn(move || band_worker(shared))
                .expect("spawn a band worker");
            #[cfg(test)]
            BAND_THREADS_SPAWNED.fetch_add(1, Ordering::Relaxed);
        }
        Self { shared }
    }

    /// Runs `f(band, offset, slice)` for every band of `data` and waits for all
    /// of them.
    ///
    /// The caller keeps `data` and `f` alive across the wait, which is what
    /// makes the type erasure in [`BandJob`] sound. A call made from a worker
    /// runs its bands inline instead of waiting for a pool it is part of.
    fn run<T, F>(&self, data: &mut [T], chunk: usize, f: F)
    where
        T: Send,
        F: Fn(usize, usize, &mut [T]) + Sync,
    {
        debug_assert!(chunk > 0);
        let chunk = chunk.max(1);
        let bands = data.len().div_ceil(chunk);
        if bands == 0 {
            return;
        }
        if bands == 1 || IS_BAND_WORKER.with(|flag| flag.get()) {
            for band in 0..bands {
                let offset = band * chunk;
                let len = chunk.min(data.len() - offset);
                f(band, offset, &mut data[offset..offset + len]);
            }
            return;
        }
        let ctx = BandJobCtx {
            data: data.as_mut_ptr(),
            f: &f as *const F,
        };
        let job = BandJob {
            run: run_band::<T, F>,
            ctx: (&ctx as *const BandJobCtx<T, F>).cast_mut().cast(),
            chunk,
            total: data.len(),
        };
        let shared = &self.shared;
        let mut state = shared.state.lock();
        while state.active {
            shared.idle.wait(&mut state);
        }
        state.active = true;
        state.job = Some(job);
        state.bands = bands;
        state.next_band = 0;
        state.remaining = bands;
        state.panic = None;
        drop(state);
        shared.work.notify_all();

        let mut state = shared.state.lock();
        while state.remaining > 0 {
            shared.done.wait(&mut state);
        }
        state.job = None;
        state.active = false;
        let panic = state.panic.take();
        #[cfg(test)]
        let runs = std::mem::take(&mut state.runs);
        drop(state);
        shared.idle.notify_one();
        #[cfg(test)]
        POOL_BAND_RUNS.with(|log| log.borrow_mut().push((bands, runs)));
        if let Some(payload) = panic {
            resume_unwind(payload);
        }
    }
}

/// Splits `data` into contiguous bands and runs `f(band, element_offset, slice)`
/// for each band on the persistent band pool.
///
/// The work inside a band is independent by construction: the deferred passes
/// only write the pixels of their own band and read immutable inputs. The band
/// split and the per-band work order are unchanged from the scoped-thread
/// version, so the output stays bit-identical.
fn parallel_bands<T, F>(data: &mut [T], bands: usize, f: F)
where
    T: Send,
    F: Fn(usize, usize, &mut [T]) + Sync,
{
    let bands = bands.clamp(1, data.len().max(1));
    // Small bands cost more to dispatch than to run; keep tiny mips serial.
    if bands == 1 || data.len() < 4096 {
        f(0, 0, data);
        return;
    }
    let chunk = data.len().div_ceil(bands);
    parallel_chunks(data, chunk, f);
}

/// Runs `f(band, element_offset, slice)` over `data` in chunks of exactly
/// `chunk` elements on the band pool.
///
/// This is the row-aligned form: band `i` starts at `i * chunk`, so a caller
/// that passes a whole number of rows keeps every band on row boundaries, the
/// split the hand-spawned shadow, geometry and presentation passes used.
fn parallel_chunks<T, F>(data: &mut [T], chunk: usize, f: F)
where
    T: Send,
    F: Fn(usize, usize, &mut [T]) + Sync,
{
    debug_assert!(chunk > 0);
    if data.is_empty() {
        return;
    }
    let chunk = chunk.max(1);
    if data.len() <= chunk {
        f(0, 0, data);
        return;
    }
    band_pool().run(data, chunk, f);
}

/// Distance-fog parameters for the deferred lighting pass.
///
/// The formula matches the GPU lighting shader exactly:
/// `fog = 1 - exp(-density * distance)` and
/// `color = mix(color, fog_color, clamp(fog, 0, 1))`, where `distance` is
/// `length(world_position - eye)`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FogSettings {
    /// Exponential falloff per world unit; `0` disables fog.
    pub density: f32,
    /// Linear HDR color the scene fades into with distance.
    pub color: Vec3,
}

impl FogSettings {
    /// Fog disabled: zero density.
    pub const NONE: Self = Self {
        density: 0.0,
        color: Vec3::ZERO,
    };

    /// Sanitized constructor: a non-finite or non-positive density disables
    /// fog, and non-finite color channels fall back to black.
    pub fn new(density: f32, color: Vec3) -> Self {
        if !density.is_finite() || density <= 0.0 {
            return Self::NONE;
        }
        Self {
            density,
            color: Vec3::new(
                finite_or(color.x, 0.0),
                finite_or(color.y, 0.0),
                finite_or(color.z, 0.0),
            ),
        }
    }

    /// Fraction of the fog color at `distance`, in `0..=1`.
    ///
    /// Non-finite density or a NaN distance never produce NaN: they degrade
    /// to no fog. An infinite distance saturates to full fog.
    #[inline]
    pub fn amount(&self, distance: f32) -> f32 {
        if !self.density.is_finite() || self.density <= 0.0 || distance.is_nan() {
            return 0.0;
        }
        let distance = distance.max(0.0);
        (1.0 - (-self.density * distance).exp()).clamp(0.0, 1.0)
    }

    /// Blends `color` towards the fog color for a point at `distance`.
    #[inline]
    pub fn apply(&self, color: Vec3, distance: f32) -> Vec3 {
        let amount = self.amount(distance);
        if amount <= 0.0 {
            return color;
        }
        // Fields are public, so sanitize here too: a bad channel keeps the
        // source color instead of poisoning the blend.
        let target = Vec3::new(
            finite_or(self.color.x, color.x),
            finite_or(self.color.y, color.y),
            finite_or(self.color.z, color.z),
        );
        color.lerp(&target, amount)
    }
}

impl Default for FogSettings {
    fn default() -> Self {
        Self::NONE
    }
}

/// Directional shadow maps, one per cascade, plus the cascades that fitted
/// them.
///
/// The vector always holds at least one map and is capped at
/// [`MAX_SHADOW_CASCADES`]. `Deref` exposes the first map so the pre-cascade
/// API (`frame.shadow.read().is_lit(..)`) keeps working for single-cascade
/// scenes; use [`ShadowCascades::maps`] and [`ShadowCascades::cascades`] for
/// the full set.
#[derive(Debug, Clone)]
pub struct ShadowCascades {
    maps: Vec<ShadowMap>,
    cascades: Vec<Cascade>,
}

/// Position in the slice of the cascade [`select_cascade`] picks for
/// `view_depth`.
///
/// The map to sample is the one at this *position*: [`ShadowCascades`] writes
/// map `i` from cascade `i` (a positional zip, see
/// [`DeferredFrame::render_cascaded_directional_shadows`]) and the fits stamp
/// `Cascade::index` from their loop counter, so for every fitted cascade the
/// two agree. A caller can publish a cascade list through the public
/// [`ShadowCascades::set_cascades`] whose `index` field disagrees with its
/// position — the fields are public — and sampling `cascade.index` there would
/// read another cascade's depth map (CSM-15). Deriving the position from the
/// slice instead makes the field purely informational on the sampling path.
pub fn select_cascade_position(cascades: &[Cascade], view_depth: f32) -> Option<usize> {
    let selected = select_cascade(cascades, view_depth)?;
    let position = cascades
        .iter()
        .position(|cascade| std::ptr::eq(cascade, selected))?;
    // `select_cascade` returns an element of the slice, so the search above
    // always succeeds; the position is clamped for the same reason
    // `ShadowCascades::map` clamps, so a hostile list can never index past the
    // maps.
    Some(position.min(cascades.len().saturating_sub(1)))
}

impl ShadowCascades {
    pub fn new(size: u32, cascade_count: u32) -> Self {
        let count = sanitized_cascade_count(cascade_count) as usize;
        Self {
            maps: (0..count).map(|_| ShadowMap::new(size)).collect(),
            cascades: Vec::new(),
        }
    }

    /// Number of maps, one per configured cascade.
    pub fn len(&self) -> usize {
        self.maps.len()
    }

    /// Always false: a cascade set holds at least one map.
    pub fn is_empty(&self) -> bool {
        self.maps.is_empty()
    }

    pub fn maps(&self) -> &[ShadowMap] {
        &self.maps
    }

    pub fn maps_mut(&mut self) -> &mut [ShadowMap] {
        &mut self.maps
    }

    /// Cascades fitted for the current maps; empty on the single-map path.
    pub fn cascades(&self) -> &[Cascade] {
        &self.cascades
    }

    /// The first map, the one the single-cascade path renders and samples.
    pub fn first(&self) -> &ShadowMap {
        &self.maps[0]
    }

    pub fn first_mut(&mut self) -> &mut ShadowMap {
        &mut self.maps[0]
    }

    /// Map for a cascade index; out-of-range indices clamp to the last map so
    /// stale cascade metadata can never panic.
    pub fn map(&self, index: usize) -> &ShadowMap {
        &self.maps[index.min(self.maps.len() - 1)]
    }

    /// Resizes every map, keeping the current cascade count.
    pub fn ensure_size(&mut self, size: u32) {
        for map in &mut self.maps {
            map.ensure_size(size);
        }
    }

    /// Rebuilds `count` maps of `size`, dropping any fitted cascades.
    pub fn resize(&mut self, size: u32, count: u32) {
        let count = sanitized_cascade_count(count) as usize;
        if self.maps.len() != count {
            self.maps = (0..count).map(|_| ShadowMap::new(size)).collect();
        } else {
            for map in &mut self.maps {
                map.ensure_size(size);
            }
        }
        self.cascades.clear();
    }

    /// Stores fitted cascades, truncated to the number of maps.
    pub fn set_cascades(&mut self, cascades: Vec<Cascade>) {
        self.cascades = cascades;
        self.cascades.truncate(self.maps.len());
    }

    pub fn clear_cascades(&mut self) {
        self.cascades.clear();
    }

    /// PCF factor from the cascade selected by camera-space `view_depth`.
    ///
    /// With fewer than two fitted cascades this is exactly the single-map
    /// [`ShadowMap::directional_factor`], so the pre-cascade output is kept.
    pub fn directional_factor_at_depth(&self, world: Vec3, bias: f32, view_depth: f32) -> f32 {
        let index = if self.cascades.len() > 1 {
            // Position, not `Cascade::index`: map `i` is the one fitted for the
            // cascade at position `i` (CSM-15).
            select_cascade_position(&self.cascades, view_depth).unwrap_or(0)
        } else {
            0
        };
        self.map(index).directional_factor(world, bias)
    }
}

impl Deref for ShadowCascades {
    type Target = ShadowMap;

    fn deref(&self) -> &ShadowMap {
        self.first()
    }
}

impl DerefMut for ShadowCascades {
    fn deref_mut(&mut self) -> &mut ShadowMap {
        self.first_mut()
    }
}

/// Clamps a requested cascade count into the supported `1..=MAX` range,
/// warning when the upper bound truncates the request.
fn sanitized_cascade_count(count: u32) -> u32 {
    crate::shadow_map::capped_cascade_count(count).max(1)
}

/// Fits cascades for a camera and sun direction at `map_size` resolution.
fn fit_cascades_for(
    camera: &Camera,
    light_direction: Vec3,
    map_size: u32,
    config: &CascadeConfig,
    scene_bounds: Option<(Vec3, Vec3)>,
) -> Vec<Cascade> {
    let cascade_count = sanitized_cascade_count(config.cascade_count);
    if cascade_count <= 1 {
        return Vec::new();
    }
    let params = CascadeParams {
        scene_bounds,
        ..CascadeParams::from_camera(camera, light_direction)
    };
    let config = CascadeConfig {
        cascade_count,
        shadow_map_size: map_size,
        ..*config
    };
    // Mirror `ShadowPass::update_from_camera`: an orthographic camera's
    // fov_y is zero, which the perspective cone would read as a needle.
    match camera.camera_type {
        CameraType::Perspective => fit_cascades(&params, &config),
        CameraType::Orthographic => fit_cascades_orthographic(
            &params,
            &config,
            (
                camera.ortho_left,
                camera.ortho_right,
                camera.ortho_bottom,
                camera.ortho_top,
            ),
        ),
    }
}

/// Smallest world-space normal offset applied before projecting a shadow
/// receiver.
///
/// Canonical for both paths: the GPU shader hard-codes the same value through
/// [`crate::gpu_deferred`], and every offset helper here is mirrored there.
pub const MIN_SHADOW_NORMAL_OFFSET: f32 = 0.02;

/// Canonical receiver normal offset for a shadow-map texel.
///
/// Pushing a receiver along its normal by at least one shadow texel is what
/// keeps a surface out of its own texel's depth range at every scale: the
/// legacy `0.02` is far below a texel for large ortho fits it under-offsets
/// (acne relies on the depth bias alone), while a fixed offset that dwarfs the
/// texel at centimetre scales leaks light through thin geometry. Non-finite
/// input degrades to the floor instead of pushing the receiver to infinity.
pub fn shadow_normal_offset(texel_world: f32) -> f32 {
    let texel = if texel_world.is_finite() {
        texel_world.max(0.0)
    } else {
        0.0
    };
    texel.max(MIN_SHADOW_NORMAL_OFFSET)
}

/// World size of one texel of a right-angle cube shadow face at `distance`.
///
/// A cube face spans 90 degrees, so a face of `size` texels covers `2 *
/// distance` world units at that distance.
pub fn cube_face_texel_world(size: u32, distance: f32) -> f32 {
    let size = size.max(1) as f32;
    let distance = if distance.is_finite() {
        distance.max(0.0)
    } else {
        0.0
    };
    2.0 * distance / size
}

/// World size of one texel of a perspective shadow map at `distance`.
///
/// `fov` is the vertical field of view the map was fitted with; a non-finite
/// or degenerate angle degenerates to the map floor the GPU also clamps to.
pub fn perspective_texel_world(fov: f32, size: u32, distance: f32) -> f32 {
    let size = size.max(1) as f32;
    let distance = if distance.is_finite() {
        distance.max(0.0)
    } else {
        0.0
    };
    let half = if fov.is_finite() {
        (fov.abs() * 0.5).clamp(1.0e-4, std::f32::consts::FRAC_PI_2)
    } else {
        1.0e-4
    };
    2.0 * distance * half.tan() / size
}

/// Normal offset and depth bias for one fitted cascade, shared by the software
/// path and the GPU uniform upload so the two can never drift apart.
///
/// The offset is [`shadow_normal_offset`] of the cascade's own texel size; the
/// bias is [`crate::gpu_deferred::cascade_shadow_bias`], which rescales the
/// legacy margin to the cascade's tighter depth range.
pub fn cascade_shadow_parameters(cascade: &Cascade, map_size: u32, bias: f32) -> (f32, f32) {
    let texel = if cascade.texel_world.is_finite() {
        cascade.texel_world.max(0.0)
    } else {
        0.0
    };
    (
        shadow_normal_offset(texel),
        crate::gpu_deferred::cascade_shadow_bias(bias, texel, cascade.far - cascade.near, map_size),
    )
}

/// Directional shadow factor for a world point.
///
/// Selects the cascade containing the point by camera-space view depth and
/// samples that cascade's map with the same fractional PCF as the single-map
/// path. The normal offset and the depth bias come from
/// [`cascade_shadow_parameters`], the exact pair the GPU uploads per cascade
/// (`u_cascade_texel`/`u_cascade_bias`). Without fitted cascades (or with just
/// one) this samples the first map with the legacy margin.
fn directional_shadow_factor(
    shadow: &ShadowCascades,
    camera: Option<&Camera>,
    world: Vec3,
    normal: Vec3,
    bias: f32,
) -> f32 {
    let map_size = shadow.first().size;
    // One texel of the map actually being sampled: the fitted cascade's, or the
    // legacy single map's own ortho extent.
    let single_texel = shadow.first().texel_world;
    let offset_world = world + normal * shadow_normal_offset(single_texel);
    if shadow.cascades().len() <= 1 {
        return shadow.first().directional_factor(offset_world, bias);
    }
    // Layer selection uses the unoffset receiver, exactly like the cascade
    // shader's `-(u_cascade_view * vec4(world, 1.0)).z`.
    let view_depth = camera
        .map(|camera| -(camera.view_matrix * Vec4::new(world.x, world.y, world.z, 1.0)).z)
        .unwrap_or(0.0);
    // Position, not `Cascade::index`: the map at position `i` is the one
    // rasterised from the cascade at position `i` (CSM-15).
    let index = select_cascade_position(shadow.cascades(), view_depth).unwrap_or(0);
    let Some(cascade) = shadow
        .cascades()
        .get(index.min(shadow.cascades().len() - 1))
        .copied()
    else {
        return shadow.first().directional_factor(offset_world, bias);
    };
    let (offset, cascade_bias) = cascade_shadow_parameters(&cascade, map_size, bias);
    shadow.map(index).directional_factor(
        world + normal * offset,
        cascade_bias,
    )
}

/// World-space axis-aligned bounds of one submitted caster, or `None` when it
/// has no vertices to bound.
///
/// `bone_palette` applies the geometry pass's skinning rule before the object
/// transform, so a posed caster is bounded by the vertices the shadow
/// rasteriser actually writes (a bind-pose bound could cull geometry that the
/// pose moved into a cascade).
fn caster_world_bounds(
    mesh: &Mesh,
    transform: &Mat4,
    bone_palette: Option<&[Mat4]>,
) -> Option<(Vec3, Vec3)> {
    let world_of = |vertex: &Vertex| match bone_palette {
        Some(palette) => transform.transform_point(skinned_position(vertex, palette)),
        None => transform.transform_point(vertex.position),
    };
    let mut vertices = mesh.vertex_buffer.vertices.iter();
    let first = world_of(vertices.next()?);
    let mut min = first;
    let mut max = first;
    for vertex in vertices {
        let world = world_of(vertex);
        min = Vec3::new(min.x.min(world.x), min.y.min(world.y), min.z.min(world.z));
        max = Vec3::new(max.x.max(world.x), max.y.max(world.y), max.z.max(world.z));
    }
    (min.x.is_finite()
        && min.y.is_finite()
        && min.z.is_finite()
        && max.x.is_finite()
        && max.y.is_finite()
        && max.z.is_finite())
    .then_some((min, max))
}

/// True when `bounds` cannot rasterise into the volume `view_projection`
/// samples: all eight corners land beyond one of the six clip-space planes.
///
/// The test is the standard conservative AABB-vs-frustum rejection. It is
/// exact for the orthographic cascade matrices, where the normalized x/y/z
/// limits are affine in world position, so a box whose projected extent misses
/// `[-1, 1]` on any axis cannot contribute a texel. A corner behind the eye
/// (`w <= 0`, only reachable with a perspective matrix) disables culling for
/// that caster instead of risking a false reject.
fn bounds_miss_clip_volume(bounds: (Vec3, Vec3), view_projection: &Mat4) -> bool {
    let (min, max) = bounds;
    let mut low = Vec3::new(f32::INFINITY, f32::INFINITY, f32::INFINITY);
    let mut high = Vec3::new(f32::NEG_INFINITY, f32::NEG_INFINITY, f32::NEG_INFINITY);
    for corner in 0..8 {
        let point = Vec3::new(
            if corner & 1 == 0 { min.x } else { max.x },
            if corner & 2 == 0 { min.y } else { max.y },
            if corner & 4 == 0 { min.z } else { max.z },
        );
        let clip = *view_projection * Vec4::new(point.x, point.y, point.z, 1.0);
        if clip.w <= 1.0e-6
            || !clip.w.is_finite()
            || !clip.x.is_finite()
            || !clip.y.is_finite()
            || !clip.z.is_finite()
        {
            return false;
        }
        let inverse = 1.0 / clip.w;
        let ndc = Vec3::new(clip.x * inverse, clip.y * inverse, clip.z * inverse);
        low = Vec3::new(low.x.min(ndc.x), low.y.min(ndc.y), low.z.min(ndc.z));
        high = Vec3::new(high.x.max(ndc.x), high.y.max(ndc.y), high.z.max(ndc.z));
    }
    high.x < -1.0 || low.x > 1.0 || high.y < -1.0 || low.y > 1.0 || high.z < -1.0 || low.z > 1.0
}

/// One skinned draw for the software deferred path.
///
/// [`RenderObject`] has no bone palette, so skinned geometry is submitted to
/// the frame directly with [`DeferredFrame::submit_skinned`]. The mesh carries
/// per-vertex [`Vertex::bone_indices`] and [`Vertex::bone_weights`];
/// `bone_palette` holds the current-pose skinning matrices (`bind_model *
/// inverse_bind`), the same palette the GPU uploads for `u_bones`.
///
/// Hostile inputs follow the rule documented in the [module docs](self): an
/// unusable influence is ignored, the rest are renormalised, and a vertex with
/// none keeps its bind pose. `transform` is applied after skinning, exactly
/// like the GPU's `u_model`.
#[derive(Debug, Clone)]
pub struct SkinnedObject {
    pub mesh: Mesh,
    pub material: Option<Material>,
    /// Object-to-world transform applied after skinning.
    pub transform: Mat4,
    /// Current-pose bone matrices indexed by the vertices' bone indices.
    pub bone_palette: Vec<Mat4>,
}

impl SkinnedObject {
    pub fn new(mesh: Mesh, transform: Mat4) -> Self {
        Self {
            mesh,
            material: None,
            transform,
            bone_palette: Vec::new(),
        }
    }

    pub fn with_material(mut self, material: Material) -> Self {
        self.material = Some(material);
        self
    }

    pub fn with_bone_palette(mut self, bone_palette: Vec<Mat4>) -> Self {
        self.bone_palette = bone_palette;
        self
    }

    /// World-space position of one mesh vertex after skinning.
    pub fn world_position(&self, vertex: &Vertex) -> Vec3 {
        self.transform
            .transform_point(skinned_position(vertex, &self.bone_palette))
    }

    /// World-space axis-aligned bounds of the skinned draw, or `None` when it
    /// has no vertices or a non-finite entry.
    ///
    /// Recomputed from the skinned positions: the mesh's own bind-pose bounds
    /// no longer describe the posed geometry. An empty or all-identity palette
    /// bounds the bind pose exactly.
    pub fn world_bounds(&self) -> Option<(Vec3, Vec3)> {
        caster_world_bounds(&self.mesh, &self.transform, Some(&self.bone_palette))
    }
}

/// One row band of the G-buffer: the four targets the geometry pass writes,
/// split together so a band owns the same rows in every attachment.
struct GeometryBand<'a> {
    first_row: usize,
    depth: &'a mut [f32],
    albedo: &'a mut [Vec4],
    normal: &'a mut [Vec4],
    position: &'a mut [Vec4],
}

/// All deferred targets for one renderer, shared by the four passes.
pub struct DeferredFrame {
    pub width: u32,
    pub height: u32,
    /// Directional shadow maps, one per cascade; the first map is the
    /// single-cascade map.
    pub shadow: RwLock<ShadowCascades>,
    /// Spot-light shadow map (single perspective map).
    pub spot_shadow: RwLock<ShadowMap>,
    /// Point-light cube shadow map.
    pub point_shadow: RwLock<CubeShadowMap>,
    pub gbuffer: RwLock<GBuffer>,
    pub lighting: RwLock<RenderTarget>,
    pub post: RwLock<PostTargets>,
    /// Queued transparent particle instances, composited by
    /// [`DeferredFrame::render_particles`] after the lighting pass.
    particles: RwLock<Vec<ParticleInstance>>,
    /// Frame-scoped scratch for the projected shadow triangles of the
    /// directional map: each shadow pass clears and refills it, keeping the
    /// allocation so a steady-state frame does not rebuild the list.
    shadow_triangles: Mutex<Vec<ShadowTriangle>>,
    /// Distance fog applied by [`DeferredFrame::render_lighting`].
    pub fog: RwLock<FogSettings>,
    /// Fitting knobs for the software cascaded shadow path.
    cascade_config: RwLock<CascadeConfig>,
    /// Optional scene AABB used to include off-slice casters in cascade fits.
    cascade_scene_bounds: RwLock<Option<(Vec3, Vec3)>>,
    /// CPU-side texture store for material properties that reference a
    /// texture id (detail, wrinkle and surface maps).
    pub textures: RwLock<HashMap<u32, Texture>>,
    next_texture_id: AtomicU32,
    /// Skinned draws submitted through [`DeferredFrame::submit_skinned`].
    skinned: RwLock<Vec<SkinnedObject>>,
    /// Casters examined by per-cascade bounds culling on the last cascaded
    /// shadow render (diagnostics, see [`DeferredFrame::cascade_cull_stats`]).
    cascade_casters_tested: AtomicUsize,
    /// Casters that per-cascade bounds culling rejected (CSM-16).
    cascade_casters_culled: AtomicUsize,
    /// One-time diagnostic latch for a [`DeferredFrame::render_shadows`] call
    /// that asks for a size other than the frame's.
    shadow_size_mismatch_reported: AtomicBool,
}

impl std::fmt::Debug for DeferredFrame {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DeferredFrame")
            .field("width", &self.width)
            .field("height", &self.height)
            .finish()
    }
}

impl DeferredFrame {
    pub fn new(width: u32, height: u32, shadow_map_size: u32) -> Self {
        let width = width.max(1);
        let height = height.max(1);
        Self {
            width,
            height,
            shadow: RwLock::new(ShadowCascades::new(shadow_map_size, 1)),
            spot_shadow: RwLock::new(ShadowMap::new((shadow_map_size / 2).max(64))),
            point_shadow: RwLock::new(CubeShadowMap::new((shadow_map_size / 2).max(64))),
            gbuffer: RwLock::new(GBuffer::new(width, height)),
            lighting: RwLock::new(RenderTarget::new(width, height, Vec4::ZERO)),
            post: RwLock::new(PostTargets::new(width, height)),
            particles: RwLock::new(Vec::new()),
            shadow_triangles: Mutex::new(Vec::new()),
            fog: RwLock::new(FogSettings::NONE),
            cascade_config: RwLock::new(CascadeConfig {
                cascade_count: 1,
                shadow_map_size,
                ..CascadeConfig::default()
            }),
            cascade_scene_bounds: RwLock::new(None),
            textures: RwLock::new(HashMap::new()),
            next_texture_id: AtomicU32::new(0),
            skinned: RwLock::new(Vec::new()),
            cascade_casters_tested: AtomicUsize::new(0),
            cascade_casters_culled: AtomicUsize::new(0),
            shadow_size_mismatch_reported: AtomicBool::new(false),
        }
    }

    /// Registers a texture for material properties that carry a texture id
    /// (`MaterialProperty::Texture`) and returns its id.
    pub fn register_texture(&self, texture: Texture) -> u32 {
        let id = self.next_texture_id.fetch_add(1, Ordering::Relaxed);
        self.textures.write().insert(id, texture);
        id
    }

    /// Clones a registered texture, if the id is live.
    pub fn get_texture(&self, id: u32) -> Option<Texture> {
        self.textures.read().get(&id).cloned()
    }

    // -- Skinned draws -------------------------------------------------------

    /// Queues a skinned draw for the next geometry and shadow passes and
    /// returns its index.
    ///
    /// The queue lives on the frame, so it is visible to every pass that runs
    /// against this frame; [`DeferredFrame::clear_skinned`] empties it. Draws
    /// are rasterised after the renderer's own objects, in submission order.
    pub fn submit_skinned(&self, object: SkinnedObject) -> usize {
        let mut skinned = self.skinned.write();
        skinned.push(object);
        skinned.len() - 1
    }

    /// Removes every queued skinned draw.
    pub fn clear_skinned(&self) {
        self.skinned.write().clear();
    }

    /// Number of queued skinned draws.
    pub fn skinned_count(&self) -> usize {
        self.skinned.read().len()
    }

    /// Sets the distance fog applied by the lighting pass.
    pub fn set_fog(&self, density: f32, color: Vec3) {
        *self.fog.write() = FogSettings::new(density, color);
    }

    /// Current distance-fog settings.
    pub fn fog(&self) -> FogSettings {
        *self.fog.read()
    }

    /// Disables distance fog.
    pub fn clear_fog(&self) {
        *self.fog.write() = FogSettings::NONE;
    }

    // -- Cascaded shadows --------------------------------------------------

    /// Number of directional shadow cascades; `1` is the legacy single map.
    pub fn cascade_count(&self) -> u32 {
        self.shadow.read().len() as u32
    }

    /// Sets the cascade count, clamped to `1..=MAX_SHADOW_CASCADES`.
    ///
    /// Resizes the per-cascade maps immediately and drops any fitted
    /// cascades; the next [`DeferredFrame::render_shadows`] refits them.
    pub fn set_cascade_count(&self, cascade_count: u32) {
        let count = sanitized_cascade_count(cascade_count);
        self.cascade_config.write().cascade_count = count;
        let mut shadow = self.shadow.write();
        let size = shadow.first().size;
        shadow.resize(size, count);
    }

    /// Current cascade fitting configuration.
    pub fn cascade_config(&self) -> CascadeConfig {
        *self.cascade_config.read()
    }

    /// Replaces the cascade fitting configuration.
    ///
    /// The count is clamped to `1..=MAX_SHADOW_CASCADES` (warning above the
    /// cap) and the per-cascade maps are resized to match; fitted cascades are
    /// dropped until the next shadow update.
    pub fn set_cascade_config(&self, config: CascadeConfig) {
        let count = sanitized_cascade_count(config.cascade_count);
        let stored = CascadeConfig {
            cascade_count: count,
            ..config
        };
        *self.cascade_config.write() = stored;
        let mut shadow = self.shadow.write();
        let size = shadow.first().size;
        shadow.resize(size, count);
    }

    /// Optional world-space scene AABB used by cascade fitting.
    ///
    /// Casters inside these bounds are kept in every cascade they can shadow,
    /// even when they lie outside the receiver slice.
    pub fn cascade_scene_bounds(&self) -> Option<(Vec3, Vec3)> {
        *self.cascade_scene_bounds.read()
    }

    pub fn set_cascade_scene_bounds(&self, bounds: Option<(Vec3, Vec3)>) {
        *self.cascade_scene_bounds.write() = bounds;
    }

    /// Cascades fitted by the last shadow update; empty on the single-map
    /// path.
    pub fn cascades(&self) -> Vec<Cascade> {
        self.shadow.read().cascades().to_vec()
    }

    /// Light view-projection matrices of the fitted cascades.
    pub fn cascade_view_projections(&self) -> Vec<Mat4> {
        self.shadow
            .read()
            .cascades()
            .iter()
            .map(|cascade| cascade.view_projection)
            .collect()
    }

    /// Fits and stores cascades from a camera and sun direction, returning
    /// them.
    ///
    /// This is the software counterpart of
    /// [`crate::pass::ShadowPass::update_from_camera`].
    /// [`DeferredFrame::render_shadows`] performs the same fit every frame
    /// when more than one cascade is configured; this exposes the result
    /// (and lets callers fit without rendering). With fewer than two cascades
    /// the list is cleared and an empty slice is returned.
    pub fn update_cascades(&self, camera: &Camera, light_direction: Vec3) -> Vec<Cascade> {
        let config = self.cascade_config();
        let scene_bounds = self.cascade_scene_bounds();
        let mut shadow = self.shadow.write();
        if shadow.len() <= 1 {
            shadow.clear_cascades();
            return Vec::new();
        }
        let size = shadow.first().size;
        let cascades = fit_cascades_for(camera, light_direction, size, &config, scene_bounds);
        for (map, cascade) in shadow.maps_mut().iter_mut().zip(&cascades) {
            map.light_view_proj = cascade.view_projection;
            map.texel_world = cascade.texel_world;
        }
        shadow.set_cascades(cascades.clone());
        cascades
    }

    // -- Shadow pass -------------------------------------------------------

    /// Renders the first enabled shadow-casting directional light.
    ///
    /// The frame's shadow map size is authoritative: [`Renderer::deferred_frame`]
    /// fixes it from the renderer's `RenderConfig`, and every pass shares these
    /// targets. `requested_size` is therefore only a hint. A call that asks for
    /// a different size is ignored - the maps keep their size and contents -
    /// and prints a one-time diagnostic. Resizing here would wipe every map
    /// already rendered for this frame, while the next `deferred_frame()` call
    /// would replace the whole target set (and drop the skinned queue) anyway.
    /// Configure the renderer before the frame is created to change the size.
    pub fn render_shadows(&self, renderer: &Renderer, requested_size: u32) {
        // Shadow casters are enumerated against the light volumes, never the
        // camera frustum: force view culling off for the whole call and
        // restore the caller's setting afterwards. The implementation below is
        // private and only reachable through this scope, so no shadow
        // enumeration can run against the camera frustum by mistake.
        with_culling(renderer, false, || {
            self.render_shadows_unculled(renderer, requested_size)
        });
    }

    /// Shadow rendering with view culling forced off by
    /// [`DeferredFrame::render_shadows`].
    fn render_shadows_unculled(&self, renderer: &Renderer, requested_size: u32) {
        let map_size = self.shadow.read().size;
        if requested_size != map_size {
            if !self
                .shadow_size_mismatch_reported
                .swap(true, Ordering::Relaxed)
            {
                eprintln!(
                    "ow-render: render_shadows requested shadow map size {requested_size} \
                     differs from the frame's {map_size}; keeping the frame's maps"
                );
            }
            return;
        }
        // Copy out only the fields of the lights that own each shadow map; the
        // light list itself is visited by reference, never cloned. The owner
        // search runs over the same nearest-first capped set the lighting pass
        // shades, so a map always belongs to a light that is actually sampled.
        let eye = finite_camera_eye(renderer.get_camera(0).as_ref());
        let (directional_direction, spot_light, point_light) = renderer.with_lights(|lights| {
            let kept = capped_lights(lights, eye);
            let directional_direction = kept
                .iter()
                .find(|l| l.cast_shadows && l.light_type == LightType::Directional)
                .map(|l| l.direction);
            let spot_light = kept
                .iter()
                .find(|l| l.cast_shadows && l.light_type == LightType::Spot)
                .map(|l| (l.position, l.direction, l.outer_cone_angle, l.range));
            let point_light = kept
                .iter()
                .find(|l| l.cast_shadows && l.light_type == LightType::Point)
                .map(|l| (l.position, l.range));
            (directional_direction, spot_light, point_light)
        });
        let config = self.cascade_config();
        let scene_bounds = self.cascade_scene_bounds();
        let cascades = if config.cascade_count > 1 {
            directional_direction
                .and_then(|direction| {
                    renderer.get_camera(0).map(|camera| {
                        fit_cascades_for(
                            &camera,
                            direction,
                            map_size,
                            &config,
                            scene_bounds,
                        )
                    })
                })
                .unwrap_or_default()
        } else {
            Vec::new()
        };
        if cascades.len() > 1 {
            self.render_cascaded_directional_shadows(renderer, map_size, &cascades);
        } else if let Some(direction) = directional_direction {
        let mut shadow = self.shadow.write();
        shadow.ensure_size(map_size);

        // Fit an orthographic light volume around the submitted geometry.
        let mut min = Vec3::splat(f32::INFINITY);
        let mut max = Vec3::splat(f32::NEG_INFINITY);
        for_each_shadow_object(renderer, |mesh, _, transform| {
            for vertex in &mesh.vertex_buffer.vertices {
                let p = transform.transform_point(vertex.position);
                min = Vec3::new(min.x.min(p.x), min.y.min(p.y), min.z.min(p.z));
                max = Vec3::new(max.x.max(p.x), max.y.max(p.y), max.z.max(p.z));
            }
        });
        // Skinned submits fit and rasterise with the same palette, so a posed
        // caster's light volume follows its posed bounds instead of the
        // bind-pose box the mesh was authored in.
        for object in self.skinned.read().iter() {
            if let Some((object_min, object_max)) = object.world_bounds() {
                min = Vec3::new(
                    min.x.min(object_min.x),
                    min.y.min(object_min.y),
                    min.z.min(object_min.z),
                );
                max = Vec3::new(
                    max.x.max(object_max.x),
                    max.y.max(object_max.y),
                    max.z.max(object_max.z),
                );
            }
        }
        if !min.x.is_finite() || !max.x.is_finite() {
            min = Vec3::splat(-1.0);
            max = Vec3::splat(1.0);
        }
        let center = (min + max) * 0.5;
        let radius = ((max - min).length() * 0.5).max(1.0);
        let direction = direction.normalize();
        let eye = center - direction * radius * 2.5;
        let up = if direction.dot(&Vec3::UP).abs() > 0.99 {
            Vec3::FORWARD
        } else {
            Vec3::UP
        };
        let view = Mat4::look_at(eye, center, up);
        let projection = Mat4::orthographic(-radius, radius, -radius, radius, 0.05, radius * 6.0);
        shadow.light_view_proj = projection * view;
        // One ortho texel, so receivers offset by the map's own resolution.
        shadow.texel_world = 2.0 * radius / shadow.size as f32;
        let light_view_proj = shadow.light_view_proj;
        let size = shadow.size as usize;
        // Enumerate the casters once and project them once, then let every
        // band rasterise the shared list: a band no longer re-traverses the
        // scene or re-projects every triangle. The list is the frame's
        // scratch, cleared here and kept allocated across passes.
        let skinned = self.skinned.read();
        let mut triangles = self.shadow_triangles.lock();
        triangles.clear();
        for_each_shadow_object(renderer, |mesh, _, transform| {
            project_shadow_mesh(
                &mut triangles,
                mesh,
                &transform,
                None,
                &light_view_proj,
                true,
                size,
            );
        });
        for object in skinned.iter() {
            project_shadow_mesh(
                &mut triangles,
                &object.mesh,
                &object.transform,
                Some(&object.bone_palette),
                &light_view_proj,
                true,
                size,
            );
        }
        // The guard itself is not `Sync`; the bands only read the projected
        // slice, which is.
        let projected: &[ShadowTriangle] = &triangles;
        let chunk = size.div_ceil(worker_bands().min(size)) * size;
        parallel_chunks(&mut shadow.depth, chunk, |_, offset, part| {
            rasterize_projected_shadow(part, size, offset / size, projected);
        });
        shadow.clear_cascades();
        } else {
            // No casting directional light: clear the previous frame's map so
            // stale depths cannot leak into direct `is_lit` reads.
            let mut shadow = self.shadow.write();
            shadow.ensure_size(map_size);
            shadow.clear_cascades();
        }

        // Spot-light shadow map: one perspective depth map from the cone apex.
        if let Some((position, direction, outer_cone_angle, range)) = spot_light {
            let mut spot_shadow = self.spot_shadow.write();
            spot_shadow.ensure_size(map_size.clamp(64, 512));
            let direction = direction.normalize();
            let fov = (outer_cone_angle * 2.0).to_radians().clamp(0.1, 3.0);
            let projection = Mat4::perspective(fov, 1.0, 0.1, range.max(1.0));
            let up = if direction.dot(&Vec3::UP).abs() > 0.99 {
                Vec3::FORWARD
            } else {
                Vec3::UP
            };
            let view = Mat4::look_at(position, position + direction, up);
            spot_shadow.light_view_proj = projection * view;
            // Same rasterisation as the cube faces and the direction map
            // (including queued skinned submits, posed by their palette);
            // only the perspective matrix differs.
            self.rasterize_shadow(renderer, &mut spot_shadow, true);
        } else {
            // No casting spot light: clear the previous frame's map.
            self.spot_shadow
                .write()
                .ensure_size(map_size.clamp(64, 512));
        }

        // Point-light cube shadow map: six perspective faces. The faces are
        // the bands of one pass: each band rasterises the faces it owns, so
        // the six maps fill concurrently instead of one after another. A face
        // owns its own depth buffer, so the split cannot change a texel.
        if let Some((position, range)) = point_light {
            let mut cube = self.point_shadow.write();
            cube.ensure_size(map_size.clamp(64, 256));
            cube.set_position(position, 0.1, range.max(1.0));
            let bands = worker_bands().min(cube.faces.len());
            let chunk = cube.faces.len().div_ceil(bands);
            parallel_chunks(&mut cube.faces, chunk, |_, _, part| {
                for face in part.iter_mut() {
                    self.rasterize_shadow(renderer, face, true);
                }
            });
        } else {
            // No casting point light: clear the previous frame's cube.
            self.point_shadow
                .write()
                .ensure_size(map_size.clamp(64, 256));
        }
    }

    /// Rasterises the scene once per fitted cascade.
    ///
    /// Each map gets its cascade's view-projection, so receivers selected by
    /// [`select_cascade`] sample a depth map fitted exactly to their slice.
    /// A caster whose world bounds miss a cascade's light volume is skipped for
    /// that cascade only (CSM-16): four cascades therefore cost four raster
    /// passes over the casters that can actually reach them, not four full
    /// scene replays.
    fn render_cascaded_directional_shadows(
        &self,
        renderer: &Renderer,
        map_size: u32,
        cascades: &[Cascade],
    ) {
        self.render_cascaded_directional_shadows_with(renderer, map_size, cascades, true);
    }

    /// [`DeferredFrame::render_cascaded_directional_shadows`] with per-cascade
    /// bounds culling optionally disabled.
    ///
    /// Culling only ever skips a caster whose world AABB misses the cascade's
    /// light-space volume entirely, so the produced maps must be identical
    /// either way; the test below renders both and compares every depth texel
    /// (CSM-16).
    fn render_cascaded_directional_shadows_with(
        &self,
        renderer: &Renderer,
        map_size: u32,
        cascades: &[Cascade],
        cull: bool,
    ) {
        let mut shadow = self.shadow.write();
        shadow.resize(map_size, cascades.len() as u32);
        self.cascade_casters_tested.store(0, Ordering::Relaxed);
        self.cascade_casters_culled.store(0, Ordering::Relaxed);
        for (position, (map, cascade)) in shadow.maps_mut().iter_mut().zip(cascades).enumerate() {
            // Map `position` is the one fitted for the cascade at `position`;
            // the sampling path relies on that and the fits stamp the same
            // value into `Cascade::index` (CSM-15).
            debug_assert_eq!(
                cascade.index as usize, position,
                "cascade at position {position} carries index {}: the shadow maps are written \
                 positionally",
                cascade.index
            );
            map.light_view_proj = cascade.view_projection;
            map.texel_world = cascade.texel_world;
            // Orthographic: keep straddling triangles and clip per pixel.
            self.rasterize_shadow_inner(renderer, map, false, cull);
        }
        shadow.set_cascades(cascades.to_vec());
    }

    /// Casters examined and rejected by per-cascade bounds culling, over the
    /// last cascaded shadow render (`(tested, rejected)`).
    ///
    /// Purely diagnostic: it exists so a test can prove the culling actually
    /// rejects casters instead of silently never firing (CSM-16).
    pub fn cascade_cull_stats(&self) -> (usize, usize) {
        (
            self.cascade_casters_tested.load(Ordering::Relaxed),
            self.cascade_casters_culled.load(Ordering::Relaxed),
        )
    }

    /// Rasterises every submitted triangle into one shadow map.
    ///
    /// `clip_depth` rejects vertices whose normalized depth falls outside the
    /// map. Perspective cube faces need it (a triangle crossing the light
    /// plane must be clipped, not projected); the orthographic cascade
    /// matrices do not: their screen-space depth is affine, so out-of-range
    /// vertices are left to the per-pixel depth clip instead of dropping the
    /// whole triangle. Dropping would leak light from any large caster whose
    /// vertices straddle a cascade's tight depth range.
    fn rasterize_shadow(&self, renderer: &Renderer, shadow: &mut ShadowMap, clip_depth: bool) {
        self.rasterize_shadow_inner(renderer, shadow, clip_depth, false);
    }

    /// [`DeferredFrame::rasterize_shadow`] with optional per-cascade bounds
    /// culling.
    ///
    /// With `cull` set, a caster whose world AABB misses the map's light-space
    /// volume is skipped before any of its triangles are projected (CSM-16).
    /// Only the orthographic cascade maps pass `cull`: their clip volume is the
    /// exact box the map samples, so the test is conservative by construction.
    fn rasterize_shadow_inner(
        &self,
        renderer: &Renderer,
        shadow: &mut ShadowMap,
        clip_depth: bool,
        cull: bool,
    ) {
        let light_view_proj = shadow.light_view_proj;
        let size = shadow.size as usize;
        // The same queue the geometry pass consumes, posed by the same palette:
        // a skinned caster writes the depth of its current pose.
        let skinned = self.skinned.read();
        let depth = &mut shadow.depth;
        // One projection buffer reused by every caster: projecting a caster
        // never allocates, and the list is drained into the map before the
        // next one.
        let mut triangles = Vec::new();
        let mut raster = |mesh: &Mesh, transform: Mat4, bone_palette: Option<&[Mat4]>| {
            if cull {
                let bounds = caster_world_bounds(mesh, &transform, bone_palette);
                if bounds.is_some() {
                    self.cascade_casters_tested.fetch_add(1, Ordering::Relaxed);
                }
                if let Some(bounds) = bounds {
                    if bounds_miss_clip_volume(bounds, &light_view_proj) {
                        self.cascade_casters_culled.fetch_add(1, Ordering::Relaxed);
                        return;
                    }
                }
            }
            triangles.clear();
            project_shadow_mesh(
                &mut triangles,
                mesh,
                &transform,
                bone_palette,
                &light_view_proj,
                clip_depth,
                size,
            );
            rasterize_projected_shadow(depth, size, 0, &triangles);
        };
        for_each_shadow_object(renderer, |mesh, _, transform| raster(mesh, transform, None));
        for object in skinned.iter() {
            raster(&object.mesh, object.transform, Some(&object.bone_palette));
        }
    }

    // -- Geometry pass -----------------------------------------------------

    /// Rasterises the scene from camera 0 into the G-buffer.
    ///
    /// This is the one submission where the camera frustum is the right
    /// volume, so it is always culled here - unlike every shadow enumeration,
    /// which runs inside [`DeferredFrame::render_shadows`]'s unculled scope.
    /// The renderer's counters follow its culling flag: when the caller
    /// enabled culling, a single culled enumeration resolves (and counts) the
    /// visible set, so every object is counted exactly once instead of once
    /// per raster band; otherwise the bands apply the same conservative
    /// sphere test locally and leave the counters untouched. Skinned draws
    /// keep their post-skin bounds filter, which is not counted.
    pub fn render_geometry(&self, renderer: &Renderer) {
        let Some(camera) = renderer.get_camera(0) else {
            return;
        };
        let view_proj = camera.projection_matrix * camera.view_matrix;
        let frustum = Frustum::from_camera(&camera);
        // One culled enumeration decides (and counts) the visible set. Testing
        // inside every raster band would multiply the counters by the band
        // count for the same object, so the bands below re-enumerate unculled
        // and keep only the keys decided here. Without the caller's opt-in the
        // bands filter against the same frustum locally, so no counter moves.
        let visible = renderer.culling_enabled().then(|| {
            let mut visible = HashSet::new();
            renderer.for_each_object(|mesh, _, transform| {
                visible.insert(ObjectCullKey::new(mesh, &transform));
            });
            visible
        });
        let visible: Option<&HashSet<ObjectCullKey>> = visible.as_ref();
        let mut gbuffer = self.gbuffer.write();
        gbuffer.clear();
        let width = gbuffer.width as usize;
        let height = gbuffer.height as usize;
        let bands = worker_bands().min(height);
        let chunk = height.div_ceil(bands);

        let gb: &mut GBuffer = &mut gbuffer;
        let textures = self.textures.read();
        let textures: &HashMap<u32, Texture> = &textures;
        // Post-skin bounds: a posed mesh no longer fits its bind-pose box, so
        // the frustum test is made against the skinned AABB. A draw whose
        // bounds are unavailable (empty mesh, hostile transform) is kept and
        // left to the per-vertex clip rejection.
        let skinned = self.skinned.read();
        let skinned: Vec<&SkinnedObject> = skinned
            .iter()
            .filter(|object| {
                object
                    .world_bounds()
                    .is_none_or(|bounds| !bounds_miss_clip_volume(bounds, &view_proj))
            })
            .collect();
        let skinned: &[&SkinnedObject] = &skinned;
        // The bands only rasterise the set resolved above (or everything when
        // culling is off), so their own enumeration runs unculled: culling
        // again in every band would multiply the counters by the band count
        // for the same object. The row-aligned split is the one the hand
        // spawned bands used; only the dispatch changed.
        let _unculled = CullingScope::new(renderer, false);
        // The four targets split together: one band owns the same rows in
        // every attachment, and the band list is the unit of pooled work.
        let mut geometry_bands: Vec<GeometryBand<'_>> = gb
            .depth
            .depth
            .chunks_mut(chunk * width)
            .zip(gb.albedo.pixels.chunks_mut(chunk * width))
            .zip(gb.normal.pixels.chunks_mut(chunk * width))
            .zip(gb.position.pixels.chunks_mut(chunk * width))
            .enumerate()
            .map(|(band, (((depth, albedo), normal), position))| GeometryBand {
                first_row: band * chunk,
                depth,
                albedo,
                normal,
                position,
            })
            .collect();
        parallel_chunks(&mut geometry_bands, 1, |_, _, part| {
            for band in part.iter_mut() {
                let first_row = band.first_row;
                let rows = band.depth.len() / width;
                let depth_buf = &mut *band.depth;
                let albedo_buf = &mut *band.albedo;
                let normal_buf = &mut *band.normal;
                let position_buf = &mut *band.position;
                let mut draw = |mesh: &Mesh,
                                material: Option<&Material>,
                                transform: Mat4,
                                bone_palette: Option<&[Mat4]>| {
                    // `base_color` is a public field, so a direct write can
                    // bypass `Material::with_base_color`'s guard; the G-buffer
                    // albedo must stay finite either way (qa-render R11).
                    let base_color =
                        material.map_or(Vec4::ONE, |m| finite_vec4_or(m.base_color, Vec4::ONE));
                    // Resolve the detail/wrinkle/surface inputs once per
                    // object: the per-fragment path must not hash property
                    // names for every covered pixel.
                    let detail = DetailBinding::resolve(material, textures);
                    let surface = SurfaceBinding::resolve(material, textures);
                    let mvp = view_proj * transform;
                    let normal_model = normal_matrix(&transform);
                    let vertices = &mesh.vertex_buffer.vertices;
                    let indices = &mesh.index_buffer.indices;
                    let triangles = if indices.is_empty() {
                        vertices.len() / 3
                    } else {
                        indices.len() / 3
                    };
                    // Skinning happens in local space, before the object
                    // transform, exactly like the GPU vertex shader.
                    let local = |index: usize| -> Vertex {
                        match bone_palette {
                            Some(palette) => skin_vertex(&vertices[index], palette),
                            None => vertices[index],
                        }
                    };

                    for t in 0..triangles {
                        let (i0, i1, i2) = if indices.is_empty() {
                            (t * 3, t * 3 + 1, t * 3 + 2)
                        } else {
                            (
                                indices[t * 3] as usize,
                                indices[t * 3 + 1] as usize,
                                indices[t * 3 + 2] as usize,
                            )
                        };
                        if i0 >= vertices.len() || i1 >= vertices.len() || i2 >= vertices.len()
                        {
                            continue;
                        }
                        let (Some(p0), Some(p1), Some(p2)) = (
                            project_vertex(
                                &local(i0),
                                &mvp,
                                &transform,
                                &normal_model,
                                width as f32,
                                height as f32,
                            ),
                            project_vertex(
                                &local(i1),
                                &mvp,
                                &transform,
                                &normal_model,
                                width as f32,
                                height as f32,
                            ),
                            project_vertex(
                                &local(i2),
                                &mvp,
                                &transform,
                                &normal_model,
                                width as f32,
                                height as f32,
                            ),
                        ) else {
                            continue;
                        };

                        raster_triangle(
                            width,
                            height,
                            first_row..first_row + rows,
                            &p0,
                            &p1,
                            &p2,
                            |frag| {
                                let local = frag.y as usize - first_row;
                                let index = local * width + frag.x as usize;
                                if frag.depth >= depth_buf[index] {
                                    return;
                                }
                                depth_buf[index] = frag.depth;
                                let detail = detail.sample(frag.uv);
                                let (roughness, metallic) = surface.sample(frag.uv);
                                albedo_buf[index] = Vec4::new(
                                    finite_or(base_color.x * frag.color.x * detail.albedo.x, 0.0),
                                    finite_or(base_color.y * frag.color.y * detail.albedo.y, 0.0),
                                    finite_or(base_color.z * frag.color.z * detail.albedo.z, 0.0),
                                    roughness,
                                );
                                let normal = perturb_normal(
                                    frag.normal,
                                    frag.tangent,
                                    frag.bitangent,
                                    detail.wrinkle,
                                    detail.wrinkle_strength,
                                );
                                normal_buf[index] =
                                    Vec4::new(normal.x, normal.y, normal.z, metallic);
                                position_buf[index] =
                                    Vec4::new(frag.world.x, frag.world.y, frag.world.z, 1.0);
                            },
                        );
                    }
                };
                renderer.for_each_object(|mesh, material, transform| {
                    let keep = match visible {
                        Some(visible) => {
                            visible.contains(&ObjectCullKey::new(mesh, &transform))
                        }
                        None => {
                            let (center, radius) = world_bounding_sphere(mesh, &transform);
                            frustum.intersects_sphere(center, radius)
                        }
                    };
                    if keep {
                        draw(mesh, material, transform, None);
                    }
                });
                for object in skinned.iter().copied() {
                    draw(
                        &object.mesh,
                        object.material.as_ref(),
                        object.transform,
                        Some(&object.bone_palette),
                    );
                }
            }
        });
    }

    // -- Lighting pass -----------------------------------------------------

    /// Shades the opaque G-buffer, then composites any queued particle
    /// instances over the result (see [`DeferredFrame::render_particles`]).
    pub fn render_lighting(&self, renderer: &Renderer, use_ssao: bool) {
        let camera = renderer.get_camera(0);
        let eye = finite_camera_eye(camera.as_ref());
        // Read the map sizes without holding the frame locks across the
        // renderer lock: `prepare_lights` only needs the two edge lengths.
        let point_size = self.point_shadow.read().faces[0].size;
        let spot_size = self.spot_shadow.read().size;
        let lights =
            renderer.with_lights(|lights| prepare_lights(lights, eye, point_size, spot_size));
        let gbuffer = self.gbuffer.read();
        let shadow = self.shadow.read();
        let spot_shadow = self.spot_shadow.read();
        let point_shadow = self.point_shadow.read();
        let mut out = self.lighting.write();
        out.clear(Vec4::ZERO);

        let fog = *self.fog.read();

        let width = gbuffer.width as usize;
        let height = gbuffer.height as usize;
        let gb: &GBuffer = &gbuffer;
        let shade = |x: usize, y: usize, index: usize| -> Vec4 {
            let albedo4 = gb.albedo.pixels[index];
            let normal4 = gb.normal.pixels[index];
            let position4 = gb.position.pixels[index];
            let albedo = Vec3::new(
                finite_or(albedo4.x, 0.0),
                finite_or(albedo4.y, 0.0),
                finite_or(albedo4.z, 0.0),
            );
            let roughness = finite_or(albedo4.w, 0.5).clamp(0.05, 1.0);
            let metallic = finite_or(normal4.w, 0.0).clamp(0.0, 1.0);
            let normal = usable_normalize(normal4.xyz()).unwrap_or(Vec3::UP);
            let world = position4.xyz();
            let view = (eye - world).normalize();

            let mut color = Vec3::new(
                albedo.x * 0.04,
                albedo.y * 0.045,
                albedo.z * 0.055,
            );
            for light in &lights {
                let (to_light, attenuation) = match light.light_type {
                    LightType::Directional => (light.direction, 1.0),
                    LightType::Point => {
                        let delta = light.position - world;
                        let distance = delta.length();
                        if distance >= light.range || distance < 1.0e-5 {
                            continue;
                        }
                        let falloff = 1.0 - distance / light.range;
                        let point_factor = if light.cast_shadows && light.shadow_owner {
                            // Offsets the receiver by at least one cube texel at
                            // its own distance, like the GPU point-shadow path.
                            let offset =
                                shadow_normal_offset(light.shadow_texel_per_unit * distance);
                            if point_shadow.is_lit(world + normal * offset, light.shadow_bias) {
                                1.0
                            } else {
                                0.0
                            }
                        } else {
                            1.0
                        };
                        (delta / distance, falloff * falloff * point_factor)
                    }
                    LightType::Spot => {
                        let delta = light.position - world;
                        let distance = delta.length();
                        if distance >= light.range || distance < 1.0e-5 {
                            continue;
                        }
                        let direction = delta / distance;
                        let cos_angle = (-direction).dot(&light.direction);
                        if cos_angle <= light.outer_cosine {
                            continue;
                        }
                        let cone = ((cos_angle - light.outer_cosine)
                            / (light.inner_cosine - light.outer_cosine).max(1.0e-4))
                        .clamp(0.0, 1.0);
                        let falloff = 1.0 - distance / light.range;
                        let spot_factor = if light.cast_shadows && light.shadow_owner {
                            // Same texel-derived offset as the GPU spot path.
                            let offset =
                                shadow_normal_offset(light.shadow_texel_per_unit * distance);
                            if spot_shadow.is_lit(world + normal * offset, light.shadow_bias) {
                                1.0
                            } else {
                                0.0
                            }
                        } else {
                            1.0
                        };
                        (direction, falloff * falloff * cone * spot_factor)
                    }
                    LightType::Area => continue,
                };

                let n_dot_l = normal.dot(&to_light).max(0.0);
                if n_dot_l <= 0.0 {
                    continue;
                }
                let shadow_factor = if light.cast_shadows
                    && light.light_type == LightType::Directional
                    && light.shadow_owner
                {
                    directional_shadow_factor(
                        &shadow,
                        camera.as_ref(),
                        world,
                        normal,
                        light.shadow_bias,
                    )
                } else {
                    1.0
                };
                if shadow_factor <= 0.0 {
                    continue;
                }

                let radiance = light.radiance * attenuation * shadow_factor;
                let contribution =
                    shade_pbr(normal, view, to_light, albedo, roughness, metallic);
                color += Vec3::new(
                    contribution.x * radiance.x,
                    contribution.y * radiance.y,
                    contribution.z * radiance.z,
                );
            }

            {
                // Hemisphere environment term, shared with the GPU path.
                let incident = -view;
                let reflected = incident - normal * (2.0 * incident.dot(&normal));
                let blend = (reflected.y * 0.5 + 0.5).clamp(0.0, 1.0);
                let environment = Vec3::new(0.05, 0.05, 0.06)
                    .lerp(&Vec3::new(0.35, 0.42, 0.55), blend);
                let f0 = Vec3::splat(0.04).lerp(&albedo, metallic);
                let n_dot_v = normal.dot(&view).max(1.0e-4);
                let max_rough = Vec3::new(
                    (1.0 - roughness).max(f0.x),
                    (1.0 - roughness).max(f0.y),
                    (1.0 - roughness).max(f0.z),
                );
                let fresnel = f0 + (max_rough - f0) * pow5(1.0 - n_dot_v);
                color += Vec3::new(
                    environment.x * fresnel.x,
                    environment.y * fresnel.y,
                    environment.z * fresnel.z,
                );
            }
            if use_ssao {
                color *= ssao(gb, x as u32, y as u32, normal, eye);
            }
            if fog.density > 0.0 {
                // Same distance and blend as the GPU lighting shader.
                color = fog.apply(color, (world - eye).length());
            }
            Vec4::new(color.x, color.y, color.z, 1.0)
        };

        parallel_bands(
            &mut out.pixels,
            worker_bands().min(height),
            |_, offset, part| {
                let first_row = offset / width;
                for (local_row, row) in part.chunks_mut(width).enumerate() {
                    let y = first_row + local_row;
                    for (x, slot) in row.iter_mut().enumerate() {
                        let index = y * width + x;
                        let depth = gb.depth.depth[index];
                        if depth >= 1.0 {
                            continue;
                        }
                        *slot = shade(x, y, index);
                    }
                }
            },
        );

        // Transparent particles composite after the opaque shading: the
        // forward step of the deferred pipeline. Release the target guards
        // first so `render_particles` takes its own locks in its own
        // (particles -> G-buffer -> lighting) order.
        drop(gbuffer);
        drop(out);
        self.render_particles(renderer);
    }

    // -- Particle pass -----------------------------------------------------

    /// Replaces the queued particle instances with `instances`.
    ///
    /// The list is copied into the frame's reusable buffer, so a warmed frame
    /// allocates nothing. Submission order does not matter:
    /// [`DeferredFrame::render_particles`] stable-sorts back to front before
    /// blending. This replaces the queue, never appends to it.
    pub fn submit_particles(&self, instances: &[ParticleInstance]) {
        let mut queued = self.particles.write();
        queued.clear();
        queued.extend_from_slice(instances);
    }

    /// Queues the live particles of `system` for the particle pass.
    ///
    /// Builds through [`ParticleSystem::build_instances_into`] straight into
    /// the frame's reusable buffer. Like [`DeferredFrame::submit_particles`]
    /// this replaces the queue.
    pub fn submit_particle_system(&self, system: &ParticleSystem) {
        let mut queued = self.particles.write();
        system.build_instances_into(&mut queued);
    }

    /// Drops every queued particle instance.
    pub fn clear_particles(&self) {
        self.particles.write().clear();
    }

    /// Number of instances waiting for [`DeferredFrame::render_particles`].
    pub fn queued_particles(&self) -> usize {
        self.particles.read().len()
    }

    /// Composites the queued particle instances over the lit image.
    ///
    /// [`DeferredFrame::render_lighting`] calls this automatically at the end
    /// of the lighting pass (the forward transparent step of the deferred
    /// pipeline), so a pipeline that submits before lighting needs no extra
    /// call. This entry point exists for callers that composite without
    /// re-running lighting.
    ///
    /// - instances are stable-sorted back to front by camera distance
    ///   ([`sort_instances_back_to_front`]);
    /// - each instance is expanded into a camera-facing quad
    ///   ([`ParticleInstance::expand`]) using the camera's screen-space
    ///   right/up axes and rasterised as two triangles;
    /// - every fragment is depth-tested against the opaque G-buffer and
    ///   rejected unless it is strictly nearer, so particles hidden behind
    ///   geometry never appear;
    /// - surviving fragments blend source-over into the lighting target. The
    ///   pass never writes depth: particles do not occlude each other, their
    ///   sorted order does that.
    ///
    /// The queue is consumed: a submission draws exactly once, so a repeated
    /// call cannot double-blend it. Returns the number of fragments blended (a
    /// pixel overlapped by two particles counts twice). Without a camera
    /// nothing is drawn and the queue is kept.
    pub fn render_particles(&self, renderer: &Renderer) -> usize {
        let Some(camera) = renderer.get_camera(0) else {
            return 0;
        };
        let eye = finite_camera_eye(Some(&camera));
        let view_proj = camera.projection_matrix * camera.view_matrix;
        let basis = camera_billboard_basis(&camera);

        let mut queued = self.particles.write();
        sort_instances_back_to_front(queued.as_mut_slice(), eye);

        let gbuffer = self.gbuffer.read();
        let mut lighting = self.lighting.write();
        let blended = composite_particle_instances(
            (gbuffer.width as usize, gbuffer.height as usize),
            &view_proj,
            basis,
            queued.as_slice(),
            &gbuffer.depth.depth,
            &mut lighting.pixels,
        );
        drop(lighting);
        drop(gbuffer);
        queued.clear();
        blended
    }

    // -- Post process ------------------------------------------------------

    /// Runs the enabled post effects over the HDR lighting target.
    ///
    /// Bloom, tone mapping and FXAA mirror the GPU chain in `gpu_deferred.rs`:
    /// a half-resolution bright pass, a quarter-resolution downsample, an
    /// additive composite with weight 0.6 per mip, Reinhard + gamma 2.2 tone
    /// mapping, then FXAA with the GPU's neighbour-only edge test. Vignette,
    /// film grain and chromatic aberration are software-only extras.
    ///
    /// HDR is sanitised once before bloom ([`sanitize_hdr`]): NaN and negative
    /// radiance become 0, and infinities saturate to the half-float maximum.
    ///
    /// Remaining known divergences from the GPU:
    /// - Storage precision: the GPU keeps lighting and both bloom mips in
    ///   RGBA16F (`gpu_deferred.rs` `create_target`) and the tone-mapped image
    ///   in RGBA8 before FXAA; the software path keeps f32 until the final
    ///   presentation copy. Half quantization can flip the bright threshold
    ///   near luma = 1, and HDR above 65504 saturates on the GPU.
    /// - Effect gating: the GPU always runs bloom and tone mapping, and FXAA
    ///   unless TAA replaces it. The software gates each stage on `effects`
    ///   (the defaults in `pass.rs` match). With tone mapping removed, FXAA
    ///   thresholds unbounded HDR instead of the tone-mapped range.
    /// - TAA: with TAA on the GPU bloom/post sample a linear-filtered resolved
    ///   texture and FXAA becomes a copy; the software has no TAA path. The
    ///   `GL_NEAREST` point sampling above is the TAA-off parity configuration.
    /// - Negative HDR: the software clamps it to 0; the GPU's `pow` on a
    ///   negative base is undefined (for x = -2 it happens to store white).
    /// - Alpha: the software carries the lighting alpha through post (tone
    ///   mapping and FXAA keep it and `final_target` stores it), like the GPU's
    ///   LDR target. The GPU's final `SRC_ALPHA` draw over the cleared
    ///   framebuffer is left to the presentation; an opaque presentation shows
    ///   bloom halos around silhouettes that the GPU blend would clip.
    pub fn render_post(&self, effects: &[PostProcessEffect]) {
        let has = |effect: PostProcessEffect| effects.contains(&effect);
        let lighting = self.lighting.read();
        let width = lighting.width as usize;
        let height = lighting.height as usize;
        let target_width = lighting.width;
        let target_height = lighting.height;

        let mut post = self.post.write();
        post.resize(target_width, target_height);
        let PostTargets {
            bloom,
            final_target,
            hdr,
            fxaa_out,
            luma,
        } = &mut *post;

        // Work in linear HDR until the tone-mapping stage, reusing scratch.
        hdr.copy_from_slice(&lighting.pixels);
        drop(lighting);

        // One HDR policy for every stage, before bloom. The GPU stores HDR in
        // RGBA16F, so what its shaders see is finite and non-negative; doing
        // this once keeps the bright pass, composite, tone map and FXAA
        // consistent for the same input pixel instead of depending on which
        // effects are enabled.
        parallel_bands(
            hdr.as_mut_slice(),
            worker_bands().min(height),
            |_, _, part| {
                for pixel in part {
                    pixel.x = sanitize_hdr(pixel.x);
                    pixel.y = sanitize_hdr(pixel.y);
                    pixel.z = sanitize_hdr(pixel.z);
                }
            },
        );

        if has(PostProcessEffect::Bloom) {
            build_bloom(hdr, width, height, bloom);
            // GPU composite: hdr + 0.6 * half + 0.6 * quarter. The bloom
            // textures keep GL_NEAREST filtering, so both are sampled with
            // block replication, not bilinear upsampling.
            let half = &bloom[0];
            let quarter = &bloom[1];
            let (half_w, half_h) = (half.width as usize, half.height as usize);
            let (quarter_w, quarter_h) = (quarter.width as usize, quarter.height as usize);
            parallel_bands(
                hdr.as_mut_slice(),
                worker_bands().min(height),
                |_, offset, part| {
                    let first_row = offset / width;
                    for (local_row, row) in part.chunks_mut(width).enumerate() {
                        let y = first_row + local_row;
                        let half_y = nearest_texel(y, height, half_h);
                        let quarter_y = nearest_texel(y, height, quarter_h);
                        for (x, pixel) in row.iter_mut().enumerate() {
                            let half_x = nearest_texel(x, width, half_w);
                            let quarter_x = nearest_texel(x, width, quarter_w);
                            let h = half.pixels[half_y * half_w + half_x];
                            let q = quarter.pixels[quarter_y * quarter_w + quarter_x];
                            // Only rgb is composited; the shader keeps the
                            // source alpha.
                            pixel.x += h.x * 0.6;
                            pixel.y += h.y * 0.6;
                            pixel.z += h.z * 0.6;
                            pixel.x += q.x * 0.6;
                            pixel.y += q.y * 0.6;
                            pixel.z += q.z * 0.6;
                        }
                    }
                },
            );
        }

        if has(PostProcessEffect::ChromaticAberration) {
            fxaa_out.copy_from_slice(hdr);
            let source = &*fxaa_out;
            parallel_bands(
                hdr.as_mut_slice(),
                worker_bands().min(height),
                |_, offset, part| {
                    let first_row = offset / width;
                    for (local_row, row) in part.chunks_mut(width).enumerate() {
                        let y = first_row + local_row;
                        for (x, pixel) in row.iter_mut().enumerate() {
                            let r = source[y * width + x.saturating_sub(1)];
                            let b = source[y * width + (x + 1).min(width - 1)];
                            // Software-only effect: keep the centre alpha.
                            *pixel =
                                Vec4::new(r.x, source[y * width + x].y, b.z, source[y * width + x].w);
                        }
                    }
                },
            );
        }

        if has(PostProcessEffect::ToneMapping) {
            parallel_bands(
                hdr.as_mut_slice(),
                worker_bands().min(height),
                |_, _, part| {
                    for pixel in part {
                        pixel.x = tonemap_gpu(pixel.x);
                        pixel.y = tonemap_gpu(pixel.y);
                        pixel.z = tonemap_gpu(pixel.z);
                        // `POST_FRAGMENT` keeps the source alpha; only rgb is
                        // tone mapped.
                    }
                },
            );
        }

        if has(PostProcessEffect::FXAA) {
            fxaa_into(
                hdr.as_slice(),
                width,
                height,
                fxaa_out.as_mut_slice(),
                luma.as_mut_slice(),
            );
            std::mem::swap(hdr, fxaa_out);
        }

        if has(PostProcessEffect::Vignette) {
            parallel_bands(
                hdr.as_mut_slice(),
                worker_bands().min(height),
                |_, offset, part| {
                    let first_row = offset / width;
                    for (local_row, row) in part.chunks_mut(width).enumerate() {
                        let y = first_row + local_row;
                        let dy = (y as f32 / height as f32 - 0.5) * 2.0;
                        for (x, pixel) in row.iter_mut().enumerate() {
                            let dx = (x as f32 / width as f32 - 0.5) * 2.0;
                            let falloff =
                                (1.0 - 0.35 * (dx * dx + dy * dy).min(1.0)).clamp(0.0, 1.0);
                            // Software-only effect: modulate rgb, keep alpha.
                            pixel.x *= falloff;
                            pixel.y *= falloff;
                            pixel.z *= falloff;
                        }
                    }
                },
            );
        }

        if has(PostProcessEffect::FilmGrain) {
            parallel_bands(
                hdr.as_mut_slice(),
                worker_bands().min(height),
                |_, offset, part| {
                    let first_row = offset / width;
                    for (local_row, row) in part.chunks_mut(width).enumerate() {
                        let y = first_row + local_row;
                        for (x, pixel) in row.iter_mut().enumerate() {
                            let n = hash01(x as u32, y as u32) - 0.5;
                            // Software-only effect: jitter rgb, keep alpha.
                            pixel.x += n * 0.02;
                            pixel.y += n * 0.02;
                            pixel.z += n * 0.02;
                        }
                    }
                },
            );
        }

        // Presentation copy, split into row bands. This is the final LDR
        // conversion: the GPU's RGBA8 LDR target and default framebuffer clamp
        // to [0, 1] (and quantize to 8 bits; the software path keeps f32
        // precision).
        let chunk = height.div_ceil(worker_bands().min(height)) * width;
        parallel_chunks(final_target.pixels.as_mut_slice(), chunk, |_, offset, part| {
            let src = hdr.get(offset..offset + part.len()).unwrap_or(&[]);
            for (d, s) in part.iter_mut().zip(src.iter()) {
                *d = to_ldr(*s);
            }
        });
    }
}

// ---------------------------------------------------------------------------
// Lighting helpers
// ---------------------------------------------------------------------------

/// Per-light constants hoisted out of the per-pixel lighting loop.
#[derive(Clone, Copy, Debug)]
struct PreparedLight {
    light_type: LightType,
    /// Directional: normalized direction towards the light.
    /// Spot: normalized cone axis.
    direction: Vec3,
    position: Vec3,
    /// `color * intensity`.
    radiance: Vec3,
    range: f32,
    /// Cosine of the outer/inner cone half-angles (spot only).
    outer_cosine: f32,
    inner_cosine: f32,
    cast_shadows: bool,
    /// Whether this light owns the single shadow map of its type.
    shadow_owner: bool,
    shadow_bias: f32,
    /// World size of one texel of this light's shadow map per unit of receiver
    /// distance: `2 / size` for a right-angle cube face, `2 tan(fov/2) / size`
    /// for the spot cone. Zero for a directional light, whose cascades carry a
    /// constant texel size instead.
    shadow_texel_per_unit: f32,
}

/// Maximum point lights the lighting pass shades, matching the GPU's
/// `MAX_POINT_LIGHTS` array.
pub const MAX_POINT_LIGHTS: usize = 4;

/// Maximum spot lights the lighting pass shades, matching the GPU's
/// `MAX_SPOT_LIGHTS` array.
pub const MAX_SPOT_LIGHTS: usize = 4;

/// Scale-safe distance from the camera eye to a light position.
///
/// Computed in `f64` from the `f32` fields: a hostile `f32::MAX` coordinate
/// cannot overflow to infinity (which would collapse distinct lights into an
/// `inf` tie) and subnormals keep their precision. The software selection and
/// the GPU light ordering share this function so both paths rank the lights
/// identically.
pub(crate) fn light_distance(position: Vec3, eye: Vec3) -> f64 {
    (position.x as f64 - eye.x as f64)
        .hypot(position.y as f64 - eye.y as f64)
        .hypot(position.z as f64 - eye.z as f64)
}

/// Sorts submission indices nearest first: distance from `eye` to each
/// light's position, then the lower index (the light's stable id) on an exact
/// tie.
///
/// `position` maps a submission index to its light position. Distance is
/// compared with [`f64::total_cmp`], so non-finite positions still order
/// deterministically, and the index tie-break makes the result independent of
/// the sort algorithm.
pub(crate) fn sort_lights_nearest_first(
    order: &mut [usize],
    eye: Vec3,
    position: impl Fn(usize) -> Vec3,
) {
    order.sort_by(|&a, &b| {
        light_distance(position(a), eye)
            .total_cmp(&light_distance(position(b), eye))
            .then(a.cmp(&b))
    });
}

/// The lights the lighting pass can actually shade.
///
/// The GPU shader has one directional light and arrays of four point and four
/// spot lights, so at most one directional and four of each other kind are
/// kept. Candidates are the enabled lights, ordered nearest first by distance
/// from the camera `eye` to the light position, with exact distance ties
/// broken by submission order (the stable id) - [`sort_lights_nearest_first`].
/// Capping that order keeps the lights that can actually illuminate the
/// viewer instead of an arbitrary submission prefix. Shadow ownership and
/// shadow-map rendering resolve over this same kept set: a casting light past
/// the cap is never sampled, so its shadow map is not rendered either.
fn capped_lights(lights: &[Light], eye: Vec3) -> Vec<&Light> {
    let mut candidates: Vec<usize> = (0..lights.len())
        .filter(|&index| lights[index].enabled)
        .collect();
    sort_lights_nearest_first(&mut candidates, eye, |index| lights[index].position);
    let mut kept = Vec::new();
    let (mut directional, mut points, mut spots) = (0usize, 0usize, 0usize);
    for index in candidates {
        let light = &lights[index];
        match light.light_type {
            LightType::Directional if directional == 0 => {
                directional += 1;
                kept.push(light);
            }
            LightType::Point if points < MAX_POINT_LIGHTS => {
                points += 1;
                kept.push(light);
            }
            LightType::Spot if spots < MAX_SPOT_LIGHTS => {
                spots += 1;
                kept.push(light);
            }
            _ => {}
        }
    }
    kept
}

/// Prepares the enabled lights once per frame.
///
/// Candidates are capped nearest first from the camera `eye` (see
/// [`capped_lights`]). There is exactly one shadow map per light type and
/// [`DeferredFrame::render_shadows`] fills it from the nearest enabled
/// shadow-casting light of that type. Only that light is allowed to sample the
/// map (`shadow_owner`); every later casting light is treated as unshadowed,
/// matching the GPU shader's owner-index checks. The list is capped like the
/// GPU's [directional; 4 point; 4 spot] uniforms.
///
/// `point_size`/`spot_size` are the shadow map edge lengths the frame renders,
/// which turn into each light's per-unit-distance texel size (the GPU uploads
/// the same pair as `u_point_shadow_texel_per_unit`/`u_spot_shadow_texel_per_unit`).
/// The camera pose the lighting pass may trust.
///
/// `Camera::position` is public and documented as possibly non-finite; the
/// camera itself sanitizes only its matrices and falls back to the origin
/// (`crates/render/src/camera.rs`, `update_view_matrix`/`finite_position`).
/// Reading the raw field here would poison fog, SSAO and the environment term
/// with NaN while the geometry was projected from a finite view, so the same
/// fallback rule is applied.
fn finite_camera_eye(camera: Option<&Camera>) -> Vec3 {
    let Some(camera) = camera else {
        return Vec3::ZERO;
    };
    let position = camera.position;
    if position.x.is_finite() && position.y.is_finite() && position.z.is_finite() {
        position
    } else {
        Vec3::ZERO
    }
}

fn prepare_lights(
    lights: &[Light],
    eye: Vec3,
    point_size: u32,
    spot_size: u32,
) -> Vec<PreparedLight> {
    let kept = capped_lights(lights, eye);
    let owner = |kind: LightType| {
        kept.iter()
            .position(|l| l.cast_shadows && l.light_type == kind)
    };
    let directional_owner = owner(LightType::Directional);
    let point_owner = owner(LightType::Point);
    let spot_owner = owner(LightType::Spot);

    kept.iter()
        .enumerate()
        .map(|(index, light)| {
            let light_type = light.light_type;
            let direction = match light_type {
                LightType::Directional => (-light.direction).normalize(),
                _ => light.direction.normalize(),
            };
            let shadow_owner = match light_type {
                LightType::Directional => directional_owner == Some(index),
                LightType::Point => point_owner == Some(index),
                LightType::Spot => spot_owner == Some(index),
                LightType::Area => false,
            };
            let radiance = light.color * light.intensity;
            let outer_cosine = light.outer_cone_angle.to_radians().cos();
            let shadow_texel_per_unit = match light_type {
                LightType::Point => perspective_texel_world(
                    std::f32::consts::FRAC_PI_2, // a cube face spans 90 degrees
                    point_size,
                    1.0,
                ),
                LightType::Spot => perspective_texel_world(
                    crate::gpu_deferred::spot_cone_fov(outer_cosine),
                    spot_size,
                    1.0,
                ),
                _ => 0.0,
            };
            PreparedLight {
                light_type,
                direction,
                position: light.position,
                radiance: Vec3::new(
                    finite_or(radiance.x, 0.0),
                    finite_or(radiance.y, 0.0),
                    finite_or(radiance.z, 0.0),
                ),
                range: light.range,
                outer_cosine,
                inner_cosine: light.inner_cone_angle.to_radians().cos(),
                cast_shadows: light.cast_shadows,
                shadow_owner,
                shadow_bias: light.shadow_bias,
                shadow_texel_per_unit,
            }
        })
        .collect()
}

// ---------------------------------------------------------------------------
// Material detail maps
// ---------------------------------------------------------------------------

/// Material property holding the detail-albedo source.
///
/// `Vec4`/`Vec3` is a single texel (a constant multiplier); `Texture(id)` is a
/// texture registered on the frame with [`DeferredFrame::register_texture`],
/// sampled at `uv * detail_scale` with repeat wrapping. Absent leaves the
/// albedo unmodulated.
pub const DETAIL_ALBEDO_PROPERTY: &str = "detail_albedo";

/// Material property holding the detail UV scale: `Vec2` or a uniform `Float`.
///
/// Only observable when the detail source is a texture larger than 1x1; a
/// single-texel source is constant for every UV.
pub const DETAIL_SCALE_PROPERTY: &str = "detail_scale";

/// Material property holding the tangent-space wrinkle normal source:
/// `Vec3`/`Vec4` (components in `-1..=1`, used as authored) or a registered
/// `Texture(id)` whose `0..1` texels decode `*2-1` like a normal map.
pub const WRINKLE_NORMAL_PROPERTY: &str = "wrinkle_normal";

/// Material property holding the wrinkle blend weight: `Float`, clamped to
/// `0..=1`. Absent defaults to `1.0` when a wrinkle normal is present; a
/// present-but-unreadable value means `0.0` (see [`wrinkle_strength`]).
pub const WRINKLE_STRENGTH_PROPERTY: &str = "wrinkle_strength";

/// Material property holding the packed surface map: `r` = roughness,
/// `g` = metallic. `Vec4`/`Vec3` is a constant; `Texture(id)` is sampled at the
/// surface UV, matching the GPU geometry shader's surface map.
///
/// The forward programs read the same texture with other conventions
/// (`shader.rs:449-451` uses `.r` as a specular multiplier,
/// `pbr_pipeline.rs:348-354` uses `.g` as gloss and `.b` as metallic);
/// [`deferred_material_inputs`] tabulates both and records why they stay
/// distinct.
pub const SURFACE_MAP_PROPERTY: &str = "surface_map";

/// One sampled detail-map fetch: the albedo modulation and wrinkle normal.
#[derive(Clone, Copy, Debug)]
struct DetailSample {
    /// Detail albedo multiplier, each channel in `0..=1`.
    albedo: Vec4,
    /// Tangent-space wrinkle normal: byte textures are decoded `*2-1`,
    /// constants keep their authored `-1..=1` value (not yet normalized).
    wrinkle: Vec3,
    /// Blend weight in `0..=1`.
    wrinkle_strength: f32,
}

fn material_vec2(material: &Material, name: &str) -> Option<Vec2> {
    match material.get_property(name)? {
        MaterialProperty::Vec2(value) => Some(*value),
        MaterialProperty::Float(value) => Some(Vec2::new(*value, *value)),
        _ => None,
    }
}

/// Outcome of reading a scalar material property.
///
/// "The author did not set this" and "the author set something this reader
/// cannot use" are different facts: the first keeps the documented default, the
/// second must not be silently upgraded to a strong default (qa-render-final
/// F8a). Both render paths read scalars through [`material_scalar_property`] so
/// they can never disagree about which case they are in.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum MaterialScalar {
    /// The property is not present: the documented default applies.
    Absent,
    /// The property is present and holds a usable finite value.
    Value(f32),
    /// The property is present but unreadable: wrong type, or a non-finite
    /// number. Consumers fall back to the neutral value, never to the default.
    Malformed,
}

/// Reads a `Float`/`Int` material property, keeping absent and unreadable apart.
pub fn material_scalar_property(material: &Material, name: &str) -> MaterialScalar {
    match material.get_property(name) {
        None => MaterialScalar::Absent,
        Some(MaterialProperty::Float(value)) => {
            if value.is_finite() {
                MaterialScalar::Value(*value)
            } else {
                MaterialScalar::Malformed
            }
        }
        Some(MaterialProperty::Int(value)) => MaterialScalar::Value(*value as f32),
        Some(_) => MaterialScalar::Malformed,
    }
}

/// Wrinkle blend weight for a material, shared by the software and GPU paths.
///
/// Absent keeps the documented full strength (`1.0`); an unreadable value
/// settles on the neutral `0.0`, so a mistyped `wrinkle_strength` turns the
/// effect off instead of quietly turning it fully on. The result is always
/// finite and inside `0..=1`.
pub fn wrinkle_strength(material: &Material) -> f32 {
    match material_scalar_property(material, WRINKLE_STRENGTH_PROPERTY) {
        MaterialScalar::Absent => 1.0,
        MaterialScalar::Value(value) => value.clamp(0.0, 1.0),
        MaterialScalar::Malformed => 0.0,
    }
}

#[inline]
fn clamp01(value: f32) -> f32 {
    value.clamp(0.0, 1.0)
}

/// Returns `value` when finite, `fallback` for NaN or infinities.
#[inline]
fn finite_or(value: f32, fallback: f32) -> f32 {
    if value.is_finite() {
        value
    } else {
        fallback
    }
}

/// Returns `value` when every component is finite, `fallback` otherwise.
#[inline]
fn finite_vec4_or(value: Vec4, fallback: Vec4) -> Vec4 {
    if value.x.is_finite() && value.y.is_finite() && value.z.is_finite() && value.w.is_finite() {
        value
    } else {
        fallback
    }
}

/// Normalizes `value` only when it is finite and non-degenerate.
#[inline]
fn usable_normalize(value: Vec3) -> Option<Vec3> {
    let length_squared = value.length_squared();
    if length_squared.is_finite() && length_squared > 1.0e-10 {
        Some(value / length_squared.sqrt())
    } else {
        None
    }
}

/// A material input that is either a constant texel or a registered texture.
#[derive(Clone, Copy)]
enum TexelSource<'a> {
    Constant(Vec4),
    Texture(&'a Texture),
}

impl<'a> TexelSource<'a> {
    /// Resolves a property into a texel source; a texture id missing from the
    /// store resolves to `None` instead of a stale texture.
    fn resolve(
        property: Option<&MaterialProperty>,
        textures: &'a HashMap<u32, Texture>,
    ) -> Option<Self> {
        match property? {
            MaterialProperty::Texture(id) => textures.get(id).map(TexelSource::Texture),
            MaterialProperty::Vec4(value) => Some(TexelSource::Constant(*value)),
            MaterialProperty::Vec3(value) => {
                Some(TexelSource::Constant(Vec4::new(value.x, value.y, value.z, 1.0)))
            }
            _ => None,
        }
    }

    /// Nearest sample with repeat wrapping, the software twin of a
    /// `sampler2D` read.
    fn sample(&self, uv: Vec2) -> Vec4 {
        match self {
            TexelSource::Constant(texel) => *texel,
            TexelSource::Texture(texture) => texture.sample_nearest(uv.x, uv.y),
        }
    }

    /// Nearest sample decoded as a tangent-space normal.
    ///
    /// Texture texels are byte-encoded in `0..1`, so they decode `*2-1`
    /// exactly like both GPU shaders do for a normal map; without the decode a
    /// byte texture can never produce a negative component. A constant
    /// `Vec3`/`Vec4` property is already authored in the documented `-1..=1`
    /// range and is returned unchanged.
    fn sample_normal(&self, uv: Vec2) -> Vec3 {
        match self {
            TexelSource::Constant(texel) => texel.xyz(),
            TexelSource::Texture(texture) => {
                let texel = texture.sample_nearest(uv.x, uv.y);
                Vec3::new(texel.x * 2.0 - 1.0, texel.y * 2.0 - 1.0, texel.z * 2.0 - 1.0)
            }
        }
    }
}

/// Per-object detail/wrinkle inputs.
///
/// Every property-map lookup happens once when the object is bound; the
/// per-fragment work is only texel fetches and arithmetic.
#[derive(Clone, Copy)]
struct DetailBinding<'a> {
    scale: Vec2,
    albedo: Option<TexelSource<'a>>,
    wrinkle: Option<TexelSource<'a>>,
    wrinkle_strength: f32,
}

impl<'a> DetailBinding<'a> {
    fn resolve(material: Option<&Material>, textures: &'a HashMap<u32, Texture>) -> Self {
        let Some(material) = material else {
            return Self {
                scale: Vec2::ONE,
                albedo: None,
                wrinkle: None,
                wrinkle_strength: 0.0,
            };
        };
        let scale = material_vec2(material, DETAIL_SCALE_PROPERTY).unwrap_or(Vec2::ONE);
        let wrinkle_strength = wrinkle_strength(material);
        Self {
            scale: Vec2::new(finite_or(scale.x, 1.0), finite_or(scale.y, 1.0)),
            albedo: TexelSource::resolve(material.get_property(DETAIL_ALBEDO_PROPERTY), textures),
            wrinkle: TexelSource::resolve(material.get_property(WRINKLE_NORMAL_PROPERTY), textures),
            wrinkle_strength,
        }
    }

    fn sample(&self, uv: Vec2) -> DetailSample {
        let uv = Vec2::new(
            finite_or(uv.x, 0.0) * self.scale.x,
            finite_or(uv.y, 0.0) * self.scale.y,
        );
        let albedo = self.albedo.map(|source| source.sample(uv)).unwrap_or(Vec4::ONE);
        let albedo = Vec4::new(
            clamp01(finite_or(albedo.x, 1.0)),
            clamp01(finite_or(albedo.y, 1.0)),
            clamp01(finite_or(albedo.z, 1.0)),
            clamp01(finite_or(albedo.w, 1.0)),
        );
        let wrinkle = self
            .wrinkle
            .map(|source| source.sample_normal(uv))
            .unwrap_or(Vec3::ZERO);
        DetailSample {
            albedo,
            wrinkle,
            wrinkle_strength: self.wrinkle_strength,
        }
    }
}

/// Per-object roughness/metallic inputs, constant or sampled from the packed
/// surface map (`r` = roughness, `g` = metallic) at the surface UV.
#[derive(Clone, Copy)]
struct SurfaceBinding<'a> {
    roughness: f32,
    metallic: f32,
    map: Option<TexelSource<'a>>,
}

impl<'a> SurfaceBinding<'a> {
    fn resolve(material: Option<&Material>, textures: &'a HashMap<u32, Texture>) -> Self {
        let Some(material) = material else {
            return Self {
                roughness: 0.5,
                metallic: 0.0,
                map: None,
            };
        };
        Self {
            roughness: finite_or(material.roughness, 0.5).clamp(0.05, 1.0),
            metallic: finite_or(material.metallic, 0.0).clamp(0.0, 1.0),
            map: TexelSource::resolve(material.get_property(SURFACE_MAP_PROPERTY), textures),
        }
    }

    fn sample(&self, uv: Vec2) -> (f32, f32) {
        match self.map {
            Some(map) => {
                let texel = map.sample(uv);
                (
                    finite_or(texel.x, self.roughness).clamp(0.05, 1.0),
                    finite_or(texel.y, self.metallic).clamp(0.0, 1.0),
                )
            }
            None => (self.roughness, self.metallic),
        }
    }
}

/// One material's shading inputs at one UV, as a render path derives them.
///
/// The comparable half of the forward/deferred material contract: both paths
/// turn a [`Material`] into an albedo colour plus a roughness/metallic pair,
/// but they read the packed `specular`/`surface` texture with different
/// conventions. [`deferred_material_inputs`] documents the full table.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MaterialShadingInputs {
    /// Albedo colour: base colour times the detail multiplier. Both paths also
    /// multiply the interpolated vertex colour, which is per-vertex and so not
    /// part of the material contract.
    pub albedo: Vec3,
    /// Roughness the lighting pass uses (`0.05..=1` on the deferred path).
    pub roughness: f32,
    /// Metallic the lighting pass uses (`0..=1`).
    pub metallic: f32,
}

/// The software deferred G-buffer's shading inputs for `material` at `uv`.
///
/// Resolves the same [`DetailBinding`]/[`SurfaceBinding`] inputs as the
/// geometry pass ([`DeferredFrame::render_geometry`], `deferred.rs:1717-1718`
/// and `:1794-1810`) without rasterising, so the forward/deferred material
/// contract can be compared in a unit test. The forward half is the CPU
/// mirror in `crate::pbr_pipeline`'s tests.
///
/// # The forward/deferred material contract
///
/// | Material input | Forward PBR | Deferred G-buffer |
/// |---|---|---|
/// | albedo | albedo map (sRGB-decoded) x base colour x vertex colour x detail (`shader.rs:383-399`, `pbr_pipeline.rs:300-313`) | software: base colour x vertex colour x detail, no albedo-map property (`deferred.rs:1712-1713`, `:1794-1801`); GPU: `u_albedo_map` x vertex colour x detail (`gpu_deferred.rs:381-393`) |
/// | normal | normal map through the TBN frame, then wrinkle (`shader.rs:401-430`, `pbr_pipeline.rs:315-343`) | software: wrinkle applied to the vertex normal, no normal-map property (`deferred.rs:1802-1808`); GPU: normal map through TBN, then wrinkle (`gpu_deferred.rs:394-416`) |
/// | specular / surface | `shader.rs:449-451`: `.r` multiplies the specular lobe, roughness and metallic stay from the uniforms. `pbr_pipeline.rs:348-354`: `.g` sets `roughness = 1 - g`, `.b` multiplies metallic; `.r` is named as specular intensity only in the comment at `:350` and is never read | `.r` sets roughness, `.g` sets metallic, replacing the material scalars (`deferred.rs:2761-2772`, `gpu_deferred.rs:419-423`) |
/// | detail | `uv * detail_scale`, clamped albedo multiplier (`shader.rs:396-399`, `pbr_pipeline.rs:305-308`) | same (`deferred.rs:2712-2723`, `gpu_deferred.rs:388-393`) |
/// | wrinkle | `uv * detail_scale`, `*2-1` decode, raw TBN, strength blend (`shader.rs:416-430`, `pbr_pipeline.rs:331-343`) | same (`deferred.rs:2724-2732`, `:2856-2895`, `gpu_deferred.rs:400-416`) |
///
/// # Decision: keep the two packed-map conventions
///
/// The packed texture is not the same asset in both paths. Forward reads it as
/// a specular intensity mask (`shader.rs:449-451`) - the modern PBR program as
/// gloss/metallic (`pbr_pipeline.rs:348-354`) - while the deferred surface map
/// is defined as packed roughness/metallic (`deferred.rs:2514-2523`). A
/// greyscale specular map has `r == g == b`, so its gloss channel becomes the
/// deferred metallic channel: the Prologue deliberately leaves the deferred
/// surface slot unset for textured ranges and keeps the shared actor constants
/// instead (`prologue/src/render.rs:4112-4133`, commit `bacf659`). Unifying
/// would either reinterpret every authored surface map or change the forward
/// look for every specular map, and neither is a parity fix, so the paths stay
/// distinct and this table is the contract. The test
/// `material_contract_reports_both_paths_for_a_greyscale_specular_map`
/// (`pbr_pipeline.rs`) prints both resolutions.
pub fn deferred_material_inputs(
    material: &Material,
    textures: &HashMap<u32, Texture>,
    uv: Vec2,
) -> MaterialShadingInputs {
    let detail = DetailBinding::resolve(Some(material), textures).sample(uv);
    let (roughness, metallic) = SurfaceBinding::resolve(Some(material), textures).sample(uv);
    let base = finite_vec4_or(material.base_color, Vec4::ONE);
    // Same product as the geometry-pass write (deferred.rs:1796-1801) without
    // the interpolated vertex colour, which both paths share.
    MaterialShadingInputs {
        albedo: Vec3::new(
            finite_or(base.x * detail.albedo.x, 0.0),
            finite_or(base.y * detail.albedo.y, 0.0),
            finite_or(base.z * detail.albedo.z, 0.0),
        ),
        roughness,
        metallic,
    }
}

/// Applies the wrinkle normal to the interpolated surface normal, mirroring
/// the GPU normal-map path: the tangent frame is the raw normalized vertex
/// tangent/bitangent (no Gram-Schmidt), so mirrored or skewed UV frames keep
/// their authored orientation.
///
/// `strength` is a CPU-side blend extension: the GPU fully replaces the
/// normal, which is exactly `strength == 1.0` (the default when a wrinkle is
/// present). Degenerate frames fall back to an orthonormal basis around the
/// surface normal.
fn perturb_normal(
    base_normal: Vec3,
    tangent: Vec3,
    bitangent: Vec3,
    wrinkle: Vec3,
    strength: f32,
) -> Vec3 {
    let normal = usable_normalize(base_normal).unwrap_or(Vec3::UP);
    let wrinkle = Vec3::new(
        finite_or(wrinkle.x, 0.0).clamp(-1.0, 1.0),
        finite_or(wrinkle.y, 0.0).clamp(-1.0, 1.0),
        finite_or(wrinkle.z, 0.0).clamp(-1.0, 1.0),
    );
    let strength = finite_or(strength, 0.0).clamp(0.0, 1.0);
    if strength <= 0.0 || wrinkle.length_squared() < 1.0e-8 {
        return normal;
    }
    let (tangent, bitangent) = match (usable_normalize(tangent), usable_normalize(bitangent)) {
        (Some(tangent), Some(bitangent)) => (tangent, bitangent),
        _ => {
            // Degenerate frame: orthogonalize a world axis against the normal
            // rather than trusting a skewed tangent.
            let axis = if normal.dot(&Vec3::RIGHT).abs() < 0.99 {
                Vec3::RIGHT
            } else {
                Vec3::FORWARD
            };
            let tangent = (axis - normal * axis.dot(&normal)).normalize();
            let bitangent = normal.cross(tangent).normalize();
            (tangent, bitangent)
        }
    };
    let perturbed = (tangent * wrinkle.x + bitangent * wrinkle.y + normal * wrinkle.z).normalize();
    let blended = normal * (1.0 - strength) + perturbed * strength;
    if blended.length_squared() < 1.0e-8 {
        normal
    } else {
        blended.normalize()
    }
}

// ---------------------------------------------------------------------------
// Rasterisation helpers
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
struct Projected {
    screen: Vec3,
    inv_w: f32,
    world: Vec3,
    normal: Vec3,
    tangent: Vec3,
    bitangent: Vec3,
    uv: Vec2,
    color: Vec4,
}

struct Fragment {
    x: u32,
    y: u32,
    depth: f32,
    world: Vec3,
    normal: Vec3,
    tangent: Vec3,
    bitangent: Vec3,
    uv: Vec2,
    color: Vec4,
}

/// Inverse-transpose of the upper-left 3x3, for transforming normals.
///
/// Mirrors the GPU geometry pass: a normal is a covector, so under
/// non-uniform scale it must be transformed by the inverse transpose of the
/// model matrix rather than by the matrix itself.
fn normal_matrix(model: &Mat4) -> Mat4 {
    let m = &model.m;
    let a = [m[0], m[1], m[2]];
    let b = [m[4], m[5], m[6]];
    let c = [m[8], m[9], m[10]];
    let cross = |u: [f32; 3], v: [f32; 3]| {
        [
            u[1] * v[2] - u[2] * v[1],
            u[2] * v[0] - u[0] * v[2],
            u[0] * v[1] - u[1] * v[0],
        ]
    };
    let bc = cross(b, c);
    let ca = cross(c, a);
    let ab = cross(a, b);
    let determinant = a[0] * bc[0] + a[1] * bc[1] + a[2] * bc[2];
    if determinant.abs() < 1.0e-8 {
        return Mat4::IDENTITY;
    }
    let inverse_columns = [bc, ca, ab];
    let inverse_determinant = 1.0 / determinant;
    let mut out = Mat4::IDENTITY;
    for (column, inverse_column) in inverse_columns.iter().enumerate() {
        for (row, value) in inverse_column.iter().enumerate() {
            out.m[column * 4 + row] = value * inverse_determinant;
        }
    }
    out
}

/// True when every entry of `matrix` is finite.
fn matrix_is_finite(matrix: &Mat4) -> bool {
    matrix.m.iter().all(|entry| entry.is_finite())
}

/// True when `palette` is empty or every entry is exactly the identity.
///
/// Such a palette is a no-op: returning the stored attributes unchanged keeps
/// a static object bit-identical to the unskinned path (a weighted sum of
/// identities is only identity up to rounding).
fn is_identity_palette(palette: &[Mat4]) -> bool {
    palette.iter().all(|matrix| *matrix == Mat4::IDENTITY)
}

/// Weighted palette sum for one vertex, or `None` when no influence is usable.
///
/// This is the single hostile-input rule from the module docs:
/// non-finite or non-positive weights, out-of-range bone indices and
/// non-finite matrices are ignored, the remaining weights are renormalised in
/// `f64`, and an empty remainder is rejected so the caller keeps the bind pose.
fn skin_matrix(bone_palette: &[Mat4], bone_indices: [u32; 4], bone_weights: Vec4) -> Option<Mat4> {
    if bone_palette.is_empty() {
        return None;
    }
    let weights = [
        bone_weights.x,
        bone_weights.y,
        bone_weights.z,
        bone_weights.w,
    ];
    let usable = |slot: usize| -> Option<(&Mat4, f32)> {
        let weight = weights[slot];
        if !weight.is_finite() || weight <= 0.0 {
            return None;
        }
        let matrix = bone_palette.get(bone_indices[slot] as usize)?;
        matrix_is_finite(matrix).then_some((matrix, weight))
    };
    let total: f64 = (0..4)
        .filter_map(usable)
        .map(|(_, weight)| f64::from(weight))
        .sum();
    if total <= 0.0 {
        return None;
    }
    // Accumulate in weight order, like the GPU's
    // `w0 * u_bones[i0] + w1 * u_bones[i1] + ...`: for weights that already
    // sum to one the normalised weights are the originals, so both paths run
    // the same f32 operations.
    let mut out: Option<[f32; 16]> = None;
    for slot in 0..4 {
        let Some((matrix, weight)) = usable(slot) else {
            continue;
        };
        let weight = (f64::from(weight) / total) as f32;
        match &mut out {
            Some(accumulated) => {
                for (dst, src) in accumulated.iter_mut().zip(matrix.m.iter()) {
                    *dst += src * weight;
                }
            }
            None => out = Some(std::array::from_fn(|i| matrix.m[i] * weight)),
        }
    }
    out.map(|m| Mat4 { m })
}

/// Local-space position of one vertex after skinning.
///
/// The position-only half of [`skin_vertex`], shared by the geometry-pass
/// bounds and the shadow rasteriser: an empty or all-identity palette keeps the
/// bind position bit for bit, and a vertex whose influences are all unusable
/// (see [`skin_matrix`]) falls back to it too.
#[inline]
pub(crate) fn skinned_position(vertex: &Vertex, bone_palette: &[Mat4]) -> Vec3 {
    if is_identity_palette(bone_palette) {
        return vertex.position;
    }
    skin_matrix(bone_palette, vertex.bone_indices, vertex.bone_weights)
        .map_or(vertex.position, |skin| skin.transform_point(vertex.position))
}

/// Skins one local-space vertex with `bone_palette`.
///
/// The weighted matrix is applied to position, normal, tangent and bitangent
/// (the GPU shader's `mat3(skin_mat)` rotation-block approximation, which is
/// exact for uniform bone scale and is also what the animation crate
/// documents), and the normal is renormalised like the animation reference.
/// Every other attribute is copied.
///
/// An empty or all-identity palette returns the vertex unchanged, bit for bit;
/// an unusable influence set (see `skin_matrix`) keeps the bind pose too.
pub fn skin_vertex(vertex: &Vertex, bone_palette: &[Mat4]) -> Vertex {
    if is_identity_palette(bone_palette) {
        return *vertex;
    }
    let Some(skin) = skin_matrix(bone_palette, vertex.bone_indices, vertex.bone_weights) else {
        return *vertex;
    };
    Vertex {
        position: skin.transform_point(vertex.position),
        normal: skin.transform_vector(vertex.normal).normalize(),
        tangent: skin.transform_vector(vertex.tangent),
        bitangent: skin.transform_vector(vertex.bitangent),
        ..*vertex
    }
}

/// Transforms one vertex to clip/world space for the geometry pass.
///
/// Skinning is not applied here: the geometry pass calls [`skin_vertex`]
/// first for skinned draws, and objects without a palette render in bind pose
/// (see the module-level skinning section).
fn project_vertex(
    vertex: &Vertex,
    mvp: &Mat4,
    model: &Mat4,
    normal_model: &Mat4,
    width: f32,
    height: f32,
) -> Option<Projected> {
    let world = model.transform_point(vertex.position);
    // Raw normal-matrix results, like the GPU varyings: the fragment stage
    // normalizes after perspective interpolation, so pre-normalizing here
    // would change the interpolated direction under non-uniform scale.
    let normal = normal_model.transform_vector(vertex.normal);
    let tangent = normal_model.transform_vector(vertex.tangent);
    let bitangent = normal_model.transform_vector(vertex.bitangent);
    let clip = *mvp * Vec4::new(vertex.position.x, vertex.position.y, vertex.position.z, 1.0);
    if clip.w <= 1.0e-5 {
        return None;
    }
    let inv_w = 1.0 / clip.w;
    let ndc = Vec3::new(clip.x * inv_w, clip.y * inv_w, clip.z * inv_w);
    if !(-1.0..=1.0).contains(&ndc.z) {
        return None;
    }
    Some(Projected {
        screen: Vec3::new(
            (ndc.x + 1.0) * 0.5 * width,
            (1.0 - ndc.y) * 0.5 * height,
            (ndc.z + 1.0) * 0.5,
        ),
        inv_w,
        world,
        normal,
        tangent,
        bitangent,
        uv: vertex.uv0,
        color: vertex.color,
    })
}

#[inline]
fn edge(ax: f32, ay: f32, bx: f32, by: f32, px: f32, py: f32) -> f32 {
    (bx - ax) * (py - ay) - (by - ay) * (px - ax)
}

/// Edge function at a pixel centre together with its per-edge tolerance.
///
/// The two products that cancel in the subtraction are kept so the tolerance
/// can grow with their magnitudes (see [`edge_epsilon`]).
#[cfg(test)]
#[inline]
fn edge_with_epsilon(ax: f32, ay: f32, bx: f32, by: f32, px: f32, py: f32) -> (f32, f32) {
    let term_a = (bx - ax) * (py - ay);
    let term_b = (by - ay) * (px - ax);
    (term_a - term_b, edge_epsilon(term_a, term_b))
}

/// Absolute floor of the edge-function tolerance, in pixels.
const EDGE_EPSILON: f32 = 1e-5;

/// Multiple of [`f32::EPSILON`] applied to the edge-function product
/// magnitudes. Each product rounds once (half an ulp) and the two cancel in the
/// subtraction, so a few ulps of their sum bound the error.
const EDGE_ROUNDING_SLACK: f32 = 4.0;

/// Tolerance for one edge-function value, derived from the two products that
/// cancel in it (`|term_a| + |term_b|`).
///
/// The absolute floor keeps small-coordinate geometry crack-free; the relative
/// term grows with the products, so the tolerance stays a valid bound at large
/// shadow-map coordinates where f32 cancellation dwarfs an absolute epsilon.
#[inline]
fn edge_epsilon(term_a: f32, term_b: f32) -> f32 {
    EDGE_EPSILON + EDGE_ROUNDING_SLACK * (term_a.abs() + term_b.abs()) * f32::EPSILON
}

/// Pixel coverage of one edge under the pre-canonical OpenGL top-left rule.
///
/// Kept for the mutation control: `w` is this triangle's own edge function, so
/// the two triangles sharing an edge evaluate it from different origins and
/// the values are not exact negations. The production path uses
/// [`canonical_edge_covers`].
#[cfg(test)]
#[inline]
fn edge_covers(w: f32, eps: f32, top_left: bool) -> bool {
    if top_left {
        w >= -eps
    } else {
        w > eps
    }
}

/// One triangle edge prepared for shared-edge-consistent coverage.
///
/// The edge is stored in its canonical (top-left) direction, so the two
/// triangles sharing an edge hold the same origin and direction and evaluate
/// bit-identical edge functions with opposite signs. `owns` records whether
/// this triangle traverses the edge in that canonical direction, i.e. whether
/// it owns a pixel centre exactly on the shared edge under the GL top-left
/// rule.
#[derive(Debug, Clone, Copy)]
struct EdgeSetup {
    ox: f32,
    oy: f32,
    dx: f32,
    dy: f32,
    owns: bool,
}

/// Builds the canonical evaluation of the screen-space edge `from -> to`.
///
/// Reversing an edge negates both deltas exactly in IEEE arithmetic, so the
/// two triangles sharing an edge derive the same canonical direction (the
/// top-left one) and the same origin from either traversal order.
#[inline]
fn canonical_edge(from: Vec3, to: Vec3) -> EdgeSetup {
    let dx = to.x - from.x;
    let dy = to.y - from.y;
    if is_top_left_edge(dx, dy) {
        EdgeSetup {
            ox: from.x,
            oy: from.y,
            dx,
            dy,
            owns: true,
        }
    } else {
        EdgeSetup {
            ox: to.x,
            oy: to.y,
            dx: -dx,
            dy: -dy,
            owns: false,
        }
    }
}

/// Canonical edge function at a pixel centre together with its tolerance.
///
/// Both triangles sharing the edge run this exact computation, so the returned
/// `w` is bit-identical for them (with opposite signs) instead of two
/// differently rounded values.
#[inline]
fn canonical_edge_value(edge: EdgeSetup, px: f32, py: f32) -> (f32, f32) {
    let term_a = edge.dx * (py - edge.oy);
    let term_b = edge.dy * (px - edge.ox);
    (term_a - term_b, edge_epsilon(term_a, term_b))
}

/// Coverage of one edge evaluated in its canonical (top-left) direction.
///
/// `w` is the canonical edge function, positive on the side the owner covers.
/// Both triangles sharing an edge compute the same `w`, so the owner
/// (`owns == true`) takes `w >= -eps` while the other takes `w < -eps`:
/// exactly one of the two covers every pixel, with no crack and no
/// double-coverage. This is the GL top-left fill rule with the tolerance band
/// assigned to the owner.
#[inline]
fn canonical_edge_covers(w: f32, eps: f32, owns: bool) -> bool {
    if owns {
        w >= -eps
    } else {
        w < -eps
    }
}

/// Whether a screen-space edge `(dx, dy) = b - a` is a top or left edge.
///
/// Screen space has y pointing down and the triangle winding is normalised so
/// the signed area is positive before this is evaluated. Under that
/// convention a pixel centre on the edge belongs to this triangle when the
/// edge is horizontal and runs right (`dx > 0`, the triangle lies below it,
/// i.e. a top edge) or when it runs up (`dy < 0`, the triangle lies to its
/// right, i.e. a left edge). OpenGL's window space is y-up, where the same
/// geometric rule reads `dy > 0 || (dy == 0 && dx < 0)` for a clockwise
/// (positive-in-our-space) triangle; flipping y gives the expression here.
#[inline]
fn is_top_left_edge(dx: f32, dy: f32) -> bool {
    dy < 0.0 || (dy == 0.0 && dx > 0.0)
}

fn raster_triangle(
    width: usize,
    height: usize,
    rows: std::ops::Range<usize>,
    v0: &Projected,
    v1: &Projected,
    v2: &Projected,
    mut fragment: impl FnMut(Fragment),
) {
    let rows_end = rows.end.min(height);
    if rows.start >= rows_end {
        return;
    }
    let (a, mut b, mut c) = (*v0, *v1, *v2);
    let mut area = edge(
        a.screen.x, a.screen.y, b.screen.x, b.screen.y, c.screen.x, c.screen.y,
    );
    if area < 0.0 {
        std::mem::swap(&mut b, &mut c);
        area = -area;
    }
    if area < 1.0e-6 {
        return;
    }

    let min_x = a.screen.x.min(b.screen.x).min(c.screen.x).floor().max(0.0) as i32;
    let max_x = a
        .screen
        .x
        .max(b.screen.x)
        .max(c.screen.x)
        .ceil()
        .min(width as f32 - 1.0) as i32;
    let min_y = a
        .screen
        .y
        .min(b.screen.y)
        .min(c.screen.y)
        .floor()
        .max(rows.start as f32) as i32;
    let max_y = a
        .screen
        .y
        .max(b.screen.y)
        .max(c.screen.y)
        .ceil()
        .min(rows_end as f32 - 1.0) as i32;
    if min_x > max_x || min_y > max_y {
        return;
    }

    // Shared-edge ownership. Each edge is evaluated in its canonical
    // (top-left) direction: the two triangles sharing an edge then hold the
    // same origin and direction, so they compute bit-identical edge values
    // with opposite signs instead of two differently rounded numbers. See
    // `canonical_edge` and `canonical_edge_covers`. The edges tested below are
    // b->c (`w0`), c->a (`w1`) and a->b (`w2`).
    let edge0 = canonical_edge(b.screen, c.screen);
    let edge1 = canonical_edge(c.screen, a.screen);
    let edge2 = canonical_edge(a.screen, b.screen);

    for y in min_y..=max_y {
        for x in min_x..=max_x {
            let px = x as f32 + 0.5;
            let py = y as f32 + 0.5;
            // This triangle's own edge functions for the barycentrics below.
            let w0 = edge(b.screen.x, b.screen.y, c.screen.x, c.screen.y, px, py);
            let w1 = edge(c.screen.x, c.screen.y, a.screen.x, a.screen.y, px, py);
            let w2 = edge(a.screen.x, a.screen.y, b.screen.x, b.screen.y, px, py);
            let (wc0, ec0) = canonical_edge_value(edge0, px, py);
            let (wc1, ec1) = canonical_edge_value(edge1, px, py);
            let (wc2, ec2) = canonical_edge_value(edge2, px, py);
            if !canonical_edge_covers(wc0, ec0, edge0.owns)
                || !canonical_edge_covers(wc1, ec1, edge1.owns)
                || !canonical_edge_covers(wc2, ec2, edge2.owns)
            {
                continue;
            }
            let b0 = w0 / area;
            let b1 = w1 / area;
            let b2 = w2 / area;
            let depth = b0 * a.screen.z + b1 * b.screen.z + b2 * c.screen.z;
            if !(0.0..=1.0).contains(&depth) {
                continue;
            }
            let inv_w = b0 * a.inv_w + b1 * b.inv_w + b2 * c.inv_w;
            if inv_w <= 1.0e-8 {
                continue;
            }
            let denom = 1.0 / inv_w;
            let world =
                (a.world * (b0 * a.inv_w) + b.world * (b1 * b.inv_w) + c.world * (b2 * c.inv_w))
                    * denom;
            let normal =
                (a.normal * (b0 * a.inv_w) + b.normal * (b1 * b.inv_w) + c.normal * (b2 * c.inv_w))
                    * denom;
            let tangent = (a.tangent * (b0 * a.inv_w)
                + b.tangent * (b1 * b.inv_w)
                + c.tangent * (b2 * c.inv_w))
                * denom;
            let bitangent = (a.bitangent * (b0 * a.inv_w)
                + b.bitangent * (b1 * b.inv_w)
                + c.bitangent * (b2 * c.inv_w))
                * denom;
            let uv = (a.uv * (b0 * a.inv_w) + b.uv * (b1 * b.inv_w) + c.uv * (b2 * c.inv_w)) * denom;
            let color =
                (a.color * (b0 * a.inv_w) + b.color * (b1 * b.inv_w) + c.color * (b2 * c.inv_w))
                    * denom;
            fragment(Fragment {
                x: x as u32,
                y: y as u32,
                depth,
                world,
                normal,
                tangent,
                bitangent,
                uv,
                color,
            });
        }
    }
}

/// One shadow-caster triangle after projection into a shadow map.
#[derive(Clone, Copy)]
struct ShadowTriangle {
    screen: [Vec3; 3],
    depths: [f32; 3],
}

#[cfg(test)]
thread_local! {
    /// Triangles projected on this thread (test-only pin counter).
    static PROJECTED_TRIANGLES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Projects every triangle of `mesh` for one shadow map, appending to `out`.
///
/// This is the projection half of the shadow rasteriser, run once per map
/// instead of once per band: the banded rasteriser then shares the list. The
/// per-triangle arithmetic is unchanged, so the produced texels are identical.
#[allow(clippy::too_many_arguments)]
fn project_shadow_mesh(
    out: &mut Vec<ShadowTriangle>,
    mesh: &Mesh,
    transform: &Mat4,
    bone_palette: Option<&[Mat4]>,
    light_view_proj: &Mat4,
    clip_depth: bool,
    size: usize,
) {
    let vertices = &mesh.vertex_buffer.vertices;
    let indices = &mesh.index_buffer.indices;
    let triangles = if indices.is_empty() {
        vertices.len() / 3
    } else {
        indices.len() / 3
    };
    for t in 0..triangles {
        let (i0, i1, i2) = if indices.is_empty() {
            (t * 3, t * 3 + 1, t * 3 + 2)
        } else {
            (
                indices[t * 3] as usize,
                indices[t * 3 + 1] as usize,
                indices[t * 3 + 2] as usize,
            )
        };
        if i0 >= vertices.len() || i1 >= vertices.len() || i2 >= vertices.len() {
            continue;
        }
        let world = |v: &Vertex| match bone_palette {
            Some(palette) => transform.transform_point(skinned_position(v, palette)),
            None => transform.transform_point(v.position),
        };
        let project = |p: Vec3| -> Option<(Vec3, f32)> {
            let clip = *light_view_proj * Vec4::new(p.x, p.y, p.z, 1.0);
            if clip.w <= 1.0e-5 {
                return None;
            }
            let inv = 1.0 / clip.w;
            let ndc = Vec3::new(clip.x * inv, clip.y * inv, clip.z * inv);
            let depth = (ndc.z + 1.0) * 0.5;
            if clip_depth && !(0.0..=1.0).contains(&depth) {
                return None;
            }
            Some((
                Vec3::new(
                    (ndc.x + 1.0) * 0.5 * size as f32,
                    (1.0 - ndc.y) * 0.5 * size as f32,
                    depth,
                ),
                depth,
            ))
        };
        let (Some((s0, d0)), Some((s1, d1)), Some((s2, d2))) = (
            project(world(&vertices[i0])),
            project(world(&vertices[i1])),
            project(world(&vertices[i2])),
        ) else {
            continue;
        };
        out.push(ShadowTriangle {
            screen: [s0, s1, s2],
            depths: [d0, d1, d2],
        });
        #[cfg(test)]
        PROJECTED_TRIANGLES.with(|count| count.set(count.get() + 1));
    }
}

/// Rasterises a projected triangle list into one row band of a shadow map.
fn rasterize_projected_shadow(
    depth_buffer: &mut [f32],
    size: usize,
    first_row: usize,
    triangles: &[ShadowTriangle],
) {
    for triangle in triangles {
        raster_depth_triangle(
            depth_buffer,
            size,
            first_row,
            triangle.screen[0],
            triangle.screen[1],
            triangle.screen[2],
            triangle.depths,
        );
    }
}

/// Rasterises every triangle of `mesh` into one row band of a shadow map.
///
/// `bone_palette` applies the geometry pass's linear blend skinning in local
/// space before the object transform, so a skinned caster writes the depth of
/// its current pose exactly where the G-buffer draws it. Without a palette this
/// is the plain `transform * vertex.position` path.
///
/// `depth_buffer` starts at `first_row` and holds `depth_buffer.len() / size`
/// rows; each band owns disjoint rows, so bands can run concurrently.
///
/// Only the GPU parity test in `gpu_deferred` still calls this single-mesh
/// form; the deferred passes rasterise a projected list they share.
#[cfg(test)]
#[allow(clippy::too_many_arguments)]
pub(crate) fn rasterize_shadow_mesh(
    depth_buffer: &mut [f32],
    size: usize,
    first_row: usize,
    mesh: &Mesh,
    transform: &Mat4,
    bone_palette: Option<&[Mat4]>,
    light_view_proj: &Mat4,
    clip_depth: bool,
) {
    let mut triangles = Vec::new();
    project_shadow_mesh(
        &mut triangles,
        mesh,
        transform,
        bone_palette,
        light_view_proj,
        clip_depth,
        size,
    );
    rasterize_projected_shadow(depth_buffer, size, first_row, &triangles);
}

/// Rasterises one triangle into a row band of a shadow map.
///
/// `depth_buffer` starts at `first_row` and holds `depth_buffer.len() / size`
/// rows; each band owns disjoint rows, so bands can run concurrently.
#[allow(clippy::too_many_arguments)]
fn raster_depth_triangle(
    depth_buffer: &mut [f32],
    size: usize,
    first_row: usize,
    s0: Vec3,
    s1: Vec3,
    s2: Vec3,
    depths: [f32; 3],
) {
    if size == 0 {
        return;
    }
    let rows = depth_buffer.len() / size;
    if rows == 0 {
        return;
    }
    let row_start = first_row as i32;
    let row_end = (first_row + rows) as i32 - 1;

    let (a, mut b, mut c) = (s0, s1, s2);
    let (da, mut db, mut dc) = (depths[0], depths[1], depths[2]);
    let mut area = edge(a.x, a.y, b.x, b.y, c.x, c.y);
    if area < 0.0 {
        std::mem::swap(&mut b, &mut c);
        std::mem::swap(&mut db, &mut dc);
        area = -area;
    }
    if area < 1.0e-6 {
        return;
    }
    let size_i = size as i32;
    let min_x = a.x.min(b.x).min(c.x).floor().max(0.0) as i32;
    let max_x = a.x.max(b.x).max(c.x).ceil().min(size_i as f32 - 1.0) as i32;
    let min_y = a.y.min(b.y).min(c.y).floor().max(row_start as f32) as i32;
    let max_y = a.y.max(b.y).max(c.y).ceil().min(row_end as f32) as i32;
    if min_x > max_x || min_y > max_y {
        return;
    }

    // Shared-edge ownership: same canonical (top-left) evaluation as
    // `raster_triangle`, so an exact-edge texel is written by exactly one of
    // the two triangles (the GPU path and the colour rasterizers already
    // behave this way). The edges tested below are b->c (`w0`), c->a (`w1`)
    // and a->b (`w2`).
    let edge0 = canonical_edge(b, c);
    let edge1 = canonical_edge(c, a);
    let edge2 = canonical_edge(a, b);

    for y in min_y..=max_y {
        let base = (y as usize - first_row) * size;
        for x in min_x..=max_x {
            let px = x as f32 + 0.5;
            let py = y as f32 + 0.5;
            // This triangle's own edge functions for the depth interpolation.
            let w0 = edge(b.x, b.y, c.x, c.y, px, py);
            let w1 = edge(c.x, c.y, a.x, a.y, px, py);
            let w2 = edge(a.x, a.y, b.x, b.y, px, py);
            let (wc0, ec0) = canonical_edge_value(edge0, px, py);
            let (wc1, ec1) = canonical_edge_value(edge1, px, py);
            let (wc2, ec2) = canonical_edge_value(edge2, px, py);
            if !canonical_edge_covers(wc0, ec0, edge0.owns)
                || !canonical_edge_covers(wc1, ec1, edge1.owns)
                || !canonical_edge_covers(wc2, ec2, edge2.owns)
            {
                continue;
            }
            let depth = (w0 * da + w1 * db + w2 * dc) / area;
            if !(0.0..=1.0).contains(&depth) {
                continue;
            }
            let index = base + x as usize;
            if depth < depth_buffer[index] {
                depth_buffer[index] = depth;
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Particle rasterisation
// ---------------------------------------------------------------------------

/// World-space right/up axes of the camera's screen plane.
///
/// The first two rows of a view matrix are the camera's right and up in world
/// space, so billboards expanded with them face the viewer. A degenerate
/// matrix is fine: [`ParticleInstance::expand`] falls back to the world XY
/// plane when the basis is unusable.
fn camera_billboard_basis(camera: &Camera) -> (Vec3, Vec3) {
    let m = &camera.view_matrix.m;
    (Vec3::new(m[0], m[4], m[8]), Vec3::new(m[1], m[5], m[9]))
}

/// Projects one expanded billboard corner for the particle pass.
///
/// Same clip-space rules as [`project_vertex`]: a corner behind the eye or
/// outside the depth range drops its triangle. The normal/tangent/bitangent
/// fields are only interpolated by [`raster_triangle`]; an unlit billboard
/// carries neutral axes for them.
fn project_particle(
    vertex: &ParticleQuadVertex,
    view_proj: &Mat4,
    width: usize,
    height: usize,
) -> Option<Projected> {
    let clip = *view_proj * Vec4::new(vertex.position.x, vertex.position.y, vertex.position.z, 1.0);
    if clip.w <= 1.0e-5 {
        return None;
    }
    let inv_w = 1.0 / clip.w;
    let ndc = Vec3::new(clip.x * inv_w, clip.y * inv_w, clip.z * inv_w);
    if !(-1.0..=1.0).contains(&ndc.z) {
        return None;
    }
    Some(Projected {
        screen: Vec3::new(
            (ndc.x + 1.0) * 0.5 * width as f32,
            (1.0 - ndc.y) * 0.5 * height as f32,
            (ndc.z + 1.0) * 0.5,
        ),
        inv_w,
        world: vertex.position,
        normal: Vec3::FORWARD,
        tangent: Vec3::RIGHT,
        bitangent: Vec3::UP,
        uv: vertex.uv,
        color: vertex.color,
    })
}

/// Rasterises `instances` into `lighting`, depth-tested against `depth`.
///
/// `basis` is the camera's screen-space right/up. The instances are expected
/// in back-to-front order (the caller sorts); this function deliberately does
/// no sorting so a test can drive it with an explicit order. Each surviving
/// fragment blends source-over and never writes `depth`. Returns the number of
/// blended fragments.
fn composite_particle_instances(
    (width, height): (usize, usize),
    view_proj: &Mat4,
    basis: (Vec3, Vec3),
    instances: &[ParticleInstance],
    depth: &[f32],
    lighting: &mut [Vec4],
) -> usize {
    if width == 0 || height == 0 || depth.len() < width * height || lighting.len() < width * height
    {
        return 0;
    }
    let (right, up) = basis;
    let mut blended = 0;
    for instance in instances {
        let corners = instance.expand(right, up);
        for triangle in ParticleInstance::QUAD_INDICES.as_chunks::<3>().0 {
            let (Some(v0), Some(v1), Some(v2)) = (
                project_particle(&corners[triangle[0] as usize], view_proj, width, height),
                project_particle(&corners[triangle[1] as usize], view_proj, width, height),
                project_particle(&corners[triangle[2] as usize], view_proj, width, height),
            ) else {
                continue;
            };
            raster_triangle(width, height, 0..height, &v0, &v1, &v2, |frag| {
                let index = frag.y as usize * width + frag.x as usize;
                // Read-only opaque depth: a rejected particle is hidden, and a
                // passing one must not occlude the next (they are sorted).
                if frag.depth >= depth[index] {
                    return;
                }
                let source = frag.color;
                let alpha = if source.w.is_finite() {
                    source.w.clamp(0.0, 1.0)
                } else {
                    0.0
                };
                if alpha <= 0.0
                    || !(source.x.is_finite() && source.y.is_finite() && source.z.is_finite())
                {
                    return;
                }
                let target = &mut lighting[index];
                let inverse = 1.0 - alpha;
                target.x = source.x * alpha + target.x * inverse;
                target.y = source.y * alpha + target.y * inverse;
                target.z = source.z * alpha + target.z * inverse;
                target.w = alpha + target.w * inverse;
                blended += 1;
            });
        }
    }
    blended
}

// ---------------------------------------------------------------------------
// Post helpers
// ---------------------------------------------------------------------------

/// Largest finite value the GPU's RGBA16F HDR targets can store.
const HDR_MAX: f32 = 65504.0;

/// Sanitises one HDR channel into the range the GPU's RGBA16F targets can
/// represent: NaN and negative radiance become 0, and infinities saturate to
/// [`HDR_MAX`] (the half-float maximum).
///
/// Applied once at post entry so every stage sees the same value for the same
/// input pixel; otherwise `+inf` rendered white without bloom but black with
/// it (the bright pass turned `inf / inf` into NaN).
#[inline]
fn sanitize_hdr(x: f32) -> f32 {
    if x.is_nan() {
        0.0
    } else {
        x.clamp(0.0, HDR_MAX)
    }
}

/// GPU tone map, per channel: Reinhard compression followed by gamma 2.2,
/// exactly `color = color / (color + 1.0); color = pow(color, 1.0 / 2.2)` from
/// `POST_FRAGMENT` in `gpu_deferred.rs`.
///
/// Negative HDR radiance is not physical and the GPU's `pow` is undefined for
/// a negative base, so it is clamped to zero here instead of becoming NaN.
#[inline]
fn tonemap_gpu(x: f32) -> f32 {
    if !x.is_finite() {
        // +inf saturates to white, NaN and -inf degrade to black; the GPU's
        // pow() is undefined for these inputs.
        return if x > 0.0 { 1.0 } else { 0.0 };
    }
    let x = x.max(0.0);
    (x / (1.0 + x)).powf(1.0 / 2.2)
}

/// Nearest texel index for destination pixel `x` of `dst` texels sampling a
/// `size`-texel texture, matching GL `NEAREST` sampling with `CLAMP_TO_EDGE`.
///
/// The fragment centre is `u = (x + 0.5) / dst`, so the sample lands on
/// `floor(u * size)`. That fraction is evaluated exactly in integer
/// arithmetic: the f32 divide-then-multiply round trip lands just below the
/// integer boundary at many non-power-of-two sizes (for example
/// `(0.5 / 41) * 82 = 0.9999999`, which `floor`s to texel 0 instead of 1), so
/// real resolutions such as 720p and 1080p would sample the neighbouring
/// texel. Power-of-two sizes are exact in binary floating point, which is why
/// that bug was invisible to the original tests.
///
/// `u64` is wide enough for every render target that can exist: the numerator is
/// `(2x + 1) * size < 2^33 * 2^32 = 2^65` in the abstract, but `size` texels of
/// `Vec4` must fit in an address space, so `size` stays far below `2^16` and the
/// product below `2^33`; the clamp below keeps a hand-built oversized target
/// honest as well.
#[inline]
fn nearest_texel(x: usize, dst: usize, size: usize) -> usize {
    if dst == 0 || size == 0 {
        return 0;
    }
    let numerator = (2 * x as u64 + 1) * size as u64;
    let index = (numerator / (2 * dst as u64)) as usize;
    index.min(size - 1)
}

/// Bright pass plus the bloom mip chain, mirroring the GPU post shaders.
///
/// The GPU draws a full-screen quad into a half-resolution target whose
/// texture keeps `GL_NEAREST` filtering, so the bright pass point-samples the
/// HDR image at the half-resolution fragment centre (it is not a box average)
/// and applies the luma threshold *after* sampling. With TAA off (the parity
/// configuration) the HDR lighting source is `GL_NEAREST` too, so the sample is
/// exactly the odd full-resolution texel.
///
/// The quarter mip is the GPU downsample: four `NEAREST` taps at the
/// destination centre offset by half a `u_texel`, where `u_texel` is derived
/// from the *full* resolution (`2 / full_size`, matching the GPU uniform) and
/// not from the truncated half mip. For even sizes that is exactly the 2x2 box
/// average of the half mip; for odd sizes the taps sit slightly inside half a
/// source texel, matching the GPU.
///
/// When a GPU viewport would be empty (full size < 2 for the bright pass,
/// < 4 for the quarter downsample) the corresponding mip stays cleared, as on
/// the GPU.
///
/// There is no upsample-add chain; the composite adds both mips with weight
/// 0.6 in [`DeferredFrame::render_post`].
fn build_bloom(hdr: &[Vec4], width: usize, height: usize, mips: &mut [RenderTarget]) {
    let Some(first) = mips.first_mut() else {
        return;
    };
    // Bright pass into the half-resolution mip.
    let dst_width = first.width as usize;
    let dst_height = first.height as usize;
    // The GPU bright-pass viewport is `width / 2` by `height / 2`; when either
    // is zero no fragment is drawn.
    if width / 2 == 0 || height / 2 == 0 {
        first.pixels.fill(Vec4::ZERO);
    } else {
        parallel_bands(
            first.pixels.as_mut_slice(),
            worker_bands().min(dst_height),
            |_, offset, part| {
                let first_row = offset / dst_width;
                for (local_row, row) in part.chunks_mut(dst_width).enumerate() {
                    let y = first_row + local_row;
                    let sy = nearest_texel(y, dst_height, height);
                    for (x, pixel) in row.iter_mut().enumerate() {
                        let c = hdr[sy * width + nearest_texel(x, dst_width, width)];
                        let luma = c.x * 0.2126 + c.y * 0.7152 + c.z * 0.0722;
                        let bright = if luma > 1.0 {
                            Vec3::new(c.x, c.y, c.z) * ((luma - 1.0) / luma)
                        } else {
                            Vec3::ZERO
                        };
                        *pixel = Vec4::new(bright.x, bright.y, bright.z, 1.0);
                    }
                }
            },
        );
    }
    // Progressive 2x2 box downsample, matching the GPU's four-tap
    // `DOWNSAMPLE_FRAGMENT` under NEAREST filtering.
    for level in 1..mips.len() {
        let (lower, upper) = mips.split_at_mut(level);
        let src = &lower[level - 1];
        let dst = &mut upper[0];
        let (src_w, src_h) = (src.width as usize, src.height as usize);
        let (dst_w, dst_h) = (dst.width as usize, dst.height as usize);
        // The GPU quarter viewport is `width / 4` by `height / 4`.
        if width / 4 == 0 || height / 4 == 0 {
            dst.pixels.fill(Vec4::ZERO);
            continue;
        }
        // The GPU sets `u_texel` from the full resolution, not from the
        // truncated half texture.
        let texel_x = 2.0 / width as f32;
        let texel_y = 2.0 / height as f32;
        parallel_bands(
            dst.pixels.as_mut_slice(),
            worker_bands().min(dst_h),
            |_, offset, part| {
                let first_row = offset / dst_w;
                for (local_row, row) in part.chunks_mut(dst_w).enumerate() {
                    let y = first_row + local_row;
                    let centre_y = (y as f32 + 0.5) / dst_h as f32;
                    for (x, pixel) in row.iter_mut().enumerate() {
                        let centre_x = (x as f32 + 0.5) / dst_w as f32;
                        let mut acc = Vec4::ZERO;
                        for dy in [-0.5f32, 0.5] {
                            let sy = ((centre_y + dy * texel_y) * src_h as f32)
                                .floor()
                                .clamp(0.0, src_h as f32 - 1.0) as usize;
                            for dx in [-0.5f32, 0.5] {
                                let sx = ((centre_x + dx * texel_x) * src_w as f32)
                                    .floor()
                                    .clamp(0.0, src_w as f32 - 1.0) as usize;
                                acc += src.pixels[sy * src_w + sx];
                            }
                        }
                        *pixel = acc * 0.25;
                    }
                }
            },
        );
    }
}

fn fxaa_into(input: &[Vec4], width: usize, height: usize, out: &mut [Vec4], luma_map: &mut [f32]) {
    let luma = |c: Vec4| c.x * 0.2126 + c.y * 0.7152 + c.z * 0.0722;
    // One luma pass: the edge test otherwise recomputes it five times per pixel.
    for (slot, color) in luma_map.iter_mut().zip(input.iter()) {
        *slot = luma(*color);
    }
    out.copy_from_slice(input);
    parallel_bands(out, worker_bands().min(height), |_, offset, part| {
        let first_row = offset / width;
        for (local_row, row) in part.chunks_mut(width).enumerate() {
            let y = first_row + local_row;
            for (x, pixel) in row.iter_mut().enumerate() {
                let left = luma_map[y * width + x.saturating_sub(1)];
                let right = luma_map[y * width + (x + 1).min(width - 1)];
                let up = luma_map[y.saturating_sub(1) * width + x];
                let down = luma_map[(y + 1).min(height - 1) * width + x];
                // The GPU kernel's edge range spans the four neighbours only;
                // the centre is deliberately excluded from min/max.
                let lo = left.min(right).min(up).min(down);
                let hi = left.max(right).max(up).max(down);
                if hi - lo > 0.12 {
                    let index = y * width + x;
                    let centre = input[index];
                    let average = (input[y * width + x.saturating_sub(1)]
                        + input[y * width + (x + 1).min(width - 1)]
                        + input[y.saturating_sub(1) * width + x]
                        + input[(y + 1).min(height - 1) * width + x]
                        + centre)
                        * 0.2;
                    // The shader smooths rgb and keeps the centre alpha.
                    *pixel = Vec4::new(average.x, average.y, average.z, centre.w);
                }
            }
        }
    });
}

/// Final LDR conversion: clamp into the normalized `[0, 1]` range that the
/// GPU's RGBA8 LDR target and default framebuffer store.
///
/// RGB and alpha are clamped the same way; the GPU's LDR target keeps the
/// post alpha and its final `SRC_ALPHA` draw applies it, so alpha is preserved
/// here for the presentation to blend with (see [`DeferredFrame::render_post`]).
/// Non-finite values degrade to zero (the GPU's float-to-unorm conversion is
/// undefined for them). The GPU additionally quantizes to 8 bits at those
/// targets; the software path keeps f32 precision, differing by at most half
/// an 8-bit step per stored value. With FXAA enabled the GPU quantizes twice
/// (RGBA8 LDR, then the default framebuffer), so against the final byte the
/// bound is a full step.
#[inline]
fn to_ldr(pixel: Vec4) -> Vec4 {
    let channel = |x: f32| if x.is_finite() { x.clamp(0.0, 1.0) } else { 0.0 };
    Vec4::new(channel(pixel.x), channel(pixel.y), channel(pixel.z), channel(pixel.w))
}

fn hash01(x: u32, y: u32) -> f32 {
    let mut h = x.wrapping_mul(0x9E37_79B9) ^ y.wrapping_mul(0x85EB_CA6B);
    h ^= h >> 13;
    h = h.wrapping_mul(0xC2B2_AE35);
    h ^= h >> 16;
    (h & 0xFFFF) as f32 / 65535.0
}

/// Fifth power by a multiply chain; bit-close to `powf(5.0)` but much cheaper.
#[inline(always)]
fn pow5(x: f32) -> f32 {
    let x2 = x * x;
    x2 * x2 * x
}

/// Cook-Torrance GGX direct lighting for one light, returning the
/// diffuse + specular response (before radiance).
fn shade_pbr(
    normal: Vec3,
    view: Vec3,
    light_dir: Vec3,
    albedo: Vec3,
    roughness: f32,
    metallic: f32,
) -> Vec3 {
    let n_dot_l = normal.dot(&light_dir).max(0.0);
    if n_dot_l <= 0.0 {
        return Vec3::ZERO;
    }
    let n_dot_v = normal.dot(&view).max(1.0e-4);
    let half = light_dir + view;
    if half.length_squared() < 1.0e-8 {
        // Light exactly opposite the view (double-sided geometry): the GLSL
        // normalize(0) is undefined, so keep the finite diffuse term only.
        return albedo * ((1.0 - metallic) / std::f32::consts::PI) * n_dot_l;
    }
    let half = half.normalize();
    let n_dot_h = normal.dot(&half).max(0.0);
    let v_dot_h = view.dot(&half).max(0.0);

    let a = (roughness * roughness).max(1.0e-4);
    let a2 = a * a;
    let denom = n_dot_h * n_dot_h * (a2 - 1.0) + 1.0;
    let distribution = a2 / (std::f32::consts::PI * denom * denom);
    let k = (roughness + 1.0) * (roughness + 1.0) / 8.0;
    let geometry =
        (n_dot_l / (n_dot_l * (1.0 - k) + k)) * (n_dot_v / (n_dot_v * (1.0 - k) + k));
    let f0 = Vec3::splat(0.04).lerp(&albedo, metallic);
    let fresnel = f0 + (Vec3::ONE - f0) * pow5(1.0 - v_dot_h);
    let specular = fresnel * (distribution * geometry / (4.0 * n_dot_l * n_dot_v).max(1.0e-4));
    let diffuse = albedo * ((1.0 - metallic) / std::f32::consts::PI);
    (diffuse + specular) * n_dot_l
}

/// Position-based 8-tap ambient occlusion, mirroring the GPU lighting
/// shader's `ambient_occlusion`: sample the world-position buffer on a ring of
/// three-pixel offsets and darken neighbours that sit above the tangent plane.
///
/// Taps are rejected like the GPU's: neighbours on a different surface along
/// the view ray never contribute fake occlusion at silhouettes. The CPU
/// G-buffer marks coverage with depth (uncovered texels keep alpha 1.0), so
/// background taps are rejected by `depth >= 1.0` instead of the GPU's alpha.
fn ssao(gbuffer: &GBuffer, x: u32, y: u32, normal: Vec3, eye: Vec3) -> f32 {
    let width = gbuffer.width as usize;
    let height = gbuffer.height as usize;
    let index = y as usize * width + x as usize;
    let origin = gbuffer.position.pixels[index].xyz();
    let to_eye = eye - origin;
    let centre_depth = to_eye.length();
    // Points from the eye towards the shaded surface, like the shader's view.
    let view = -to_eye / centre_depth.max(1.0e-5);
    let depth_tolerance = (centre_depth * 0.05).max(0.1);
    let mut occlusion = 0.0;
    for i in 0..8 {
        let angle = i as f32 / 8.0 * std::f32::consts::TAU;
        // Matches `vec2(cos(angle), sin(angle)) * u_inv_resolution * 3.0`.
        let sx = (x as f32 + angle.cos() * 3.0)
            .round()
            .clamp(0.0, width as f32 - 1.0) as usize;
        let sy = (y as f32 + angle.sin() * 3.0)
            .round()
            .clamp(0.0, height as f32 - 1.0) as usize;
        let sample_index = sy * width + sx;
        if gbuffer.depth.depth[sample_index] >= 1.0 {
            continue;
        }
        let sample = gbuffer.position.pixels[sample_index].xyz();
        let sample_depth = (sample - eye).dot(&view);
        if (sample_depth - centre_depth).abs() > depth_tolerance {
            continue;
        }
        let diff = sample - origin;
        let distance = diff.length();
        if distance > 0.001 && distance < 0.6 {
            occlusion += ((diff / distance).dot(&normal) - 0.1).max(0.0);
        }
    }
    (1.0 - 0.12 * occlusion).clamp(0.4, 1.0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::camera::{Camera, Viewport};
    use crate::light::Light;
    use crate::material::{Material, TextureFormat};
    use crate::mesh::{Mesh, Vertex};
    use crate::particles::ParticleEmitterConfig;
    use crate::pass::{GeometryPass, LightingPass, PostProcessPass, RenderPass, ShadowPass};
    use crate::renderer::{CullStats, RenderConfig, RenderObject};
    use crate::shadow_map::select_cascade;

    fn quad_mesh(half: f32) -> Mesh {
        let vertex = |x: f32, y: f32| Vertex::new(Vec3::new(x, y, 0.0)).with_normal(Vec3::FORWARD);
        Mesh::new("quad")
            .with_vertices(vec![
                vertex(-half, -half),
                vertex(half, -half),
                vertex(half, half),
                vertex(-half, half),
            ])
            .with_indices(vec![0, 1, 2, 0, 2, 3])
    }

    fn camera() -> Camera {
        let mut camera =
            Camera::new_perspective(Vec3::new(0.0, 0.0, 5.0), 60f32.to_radians(), 0.1, 100.0);
        camera.view_matrix = Mat4::look_at(Vec3::new(0.0, 0.0, 5.0), Vec3::ZERO, Vec3::UP);
        camera.projection_matrix = Mat4::perspective(60f32.to_radians(), 1.0, 0.1, 100.0);
        camera
    }

    fn scene_with_material(material: Material) -> Renderer {
        let renderer = Renderer::new(RenderConfig {
            width: 64,
            height: 64,
            shadow_map_size: 256,
            ..RenderConfig::default()
        });
        renderer.add_camera(camera());
        let mesh = renderer.register_mesh(quad_mesh(1.0));
        let material = renderer.register_material(material);
        renderer.add_object(RenderObject::new(mesh, Mat4::identity()).with_material(material));
        renderer.add_light(
            Light::new("key", LightType::Directional)
                .with_direction(Vec3::new(0.0, 0.0, -1.0))
                .with_color(Vec3::ONE)
                .with_intensity(1.0)
                .with_shadows(true),
        );
        renderer
    }

    fn scene() -> Renderer {
        scene_with_material(
            Material::new("red").with_base_color(Vec4::new(1.0, 0.0, 0.0, 1.0)),
        )
    }

    /// Runs the geometry pass and returns the G-buffer sample at the centre.
    fn gbuffer_centre(renderer: &Renderer) -> (Vec4, Vec4) {
        let frame = renderer.deferred_frame();
        GeometryPass::new().execute(renderer);
        let gbuffer = frame.gbuffer.read();
        (gbuffer.albedo.get(32, 32), gbuffer.normal.get(32, 32))
    }

    #[test]
    fn geometry_pass_fills_the_gbuffer() {
        let renderer = scene();
        let frame = renderer.deferred_frame();
        GeometryPass::new().execute(&renderer);

        let gbuffer = frame.gbuffer.read();
        assert!(gbuffer.occupied() > 100, "occupied {}", gbuffer.occupied());
        let albedo = gbuffer.albedo.get(32, 32);
        assert!(albedo.x > 0.9 && albedo.y < 0.05, "albedo {albedo:?}");
        let normal = gbuffer.normal.get(32, 32);
        assert!(normal.z > 0.9, "normal {normal:?}");
        let depth = gbuffer.depth.get(32, 32);
        assert!(depth > 0.0 && depth < 1.0, "depth {depth}");
        // Outside the quad the depth stays at the far plane.
        assert_eq!(gbuffer.depth.get(1, 1), 1.0);
    }

    /// A non-finite or absurdly scaled object transform must not poison the
    /// G-buffer or the lighting target: a vertex whose clip-space position is
    /// not usable is dropped, and whatever still rasterises stays finite.
    #[test]
    fn non_finite_transforms_do_not_poison_the_deferred_path() {
        let transforms = [
            Mat4 { m: [f32::NAN; 16] },
            Mat4 { m: [f32::INFINITY; 16] },
            Mat4::translation(Vec3::new(f32::INFINITY, 0.0, 0.0)),
            Mat4::translation(Vec3::new(f32::NAN, 1.0, 2.0)),
            Mat4::scaling(Vec3::new(f32::INFINITY, 1.0, 1.0)),
            Mat4::translation(Vec3::splat(f32::MAX)),
        ];
        for transform in transforms {
            let renderer = scene();
            // Keep the finite quad from `scene()` and add the hostile one: the
            // pass must stay finite with both in the same object list.
            let mesh = renderer.register_mesh(quad_mesh(1.0));
            renderer.add_object(RenderObject::new(mesh, transform));
            let frame = renderer.deferred_frame();
            GeometryPass::new().execute(&renderer);
            {
                let gbuffer = frame.gbuffer.read();
                for (name, target) in [
                    ("albedo", &gbuffer.albedo),
                    ("normal", &gbuffer.normal),
                    ("position", &gbuffer.position),
                ] {
                    for (index, pixel) in target.pixels.iter().enumerate() {
                        assert!(
                            pixel.x.is_finite()
                                && pixel.y.is_finite()
                                && pixel.z.is_finite()
                                && pixel.w.is_finite(),
                            "{name}[{index}] poisoned by {transform:?}: {pixel:?}"
                        );
                    }
                }
                for (index, depth) in gbuffer.depth.depth.iter().enumerate() {
                    assert!(
                        depth.is_finite(),
                        "depth[{index}] poisoned by {transform:?}: {depth}"
                    );
                }
            }
            LightingPass::new().execute(&renderer);
            for (index, pixel) in frame.lighting.read().pixels.iter().enumerate() {
                assert!(
                    pixel.x.is_finite() && pixel.y.is_finite() && pixel.z.is_finite(),
                    "lighting[{index}] poisoned by {transform:?}: {pixel:?}"
                );
            }
        }
    }

    /// A non-finite albedo written straight into the public `base_color` field
    /// cannot reach the G-buffer albedo (qa-render R11).
    ///
    /// `Material::with_base_color` rejects non-finite input, but the field is
    /// `pub`, so a direct write bypasses it. The geometry pass therefore guards
    /// the read the same way it guards the roughness/metallic inputs.
    #[test]
    fn gbuffer_albedo_rejects_a_non_finite_base_color() {
        let mut poisoned = Material::new("poisoned");
        poisoned.base_color = Vec4::new(f32::NAN, f32::INFINITY, 0.25, f32::NEG_INFINITY);
        let renderer = scene_with_material(poisoned);
        let frame = renderer.deferred_frame();
        GeometryPass::new().execute(&renderer);
        let albedo = frame.gbuffer.read().albedo.get(32, 32);

        assert!(
            albedo.x.is_finite() && albedo.y.is_finite() && albedo.z.is_finite() && albedo.w.is_finite(),
            "a non-finite albedo must not reach the G-buffer: {albedo:?}"
        );
        // The albedo alpha is the pass's own sentinel, not the material alpha, so
        // the proof is state-equality against a known-good white material.
        let control = scene_with_material(Material::new("white").with_base_color(Vec4::ONE));
        let control_frame = control.deferred_frame();
        GeometryPass::new().execute(&control);
        let white = control_frame.gbuffer.read().albedo.get(32, 32);
        assert_eq!(
            albedo, white,
            "a non-finite albedo must land on the opaque-white default"
        );

        // Discriminating control: a finite albedo still reaches the G-buffer, so
        // this pin cannot pass by flattening every material to white.
        let scene = scene();
        let frame = scene.deferred_frame();
        GeometryPass::new().execute(&scene);
        let red = frame.gbuffer.read().albedo.get(32, 32);
        assert!(red.x > 0.9 && red.y < 0.05, "finite albedo must survive: {red:?}");
    }

    #[test]
    fn shadow_pass_writes_occluder_depth() {        let renderer = scene();
        let frame = renderer.deferred_frame();
        ShadowPass::new(256, 1).execute(&renderer);

        let shadow = frame.shadow.read();
        assert!(shadow.occluded_fraction() > 0.0);
        assert!(
            !shadow.is_lit(Vec3::new(0.0, 0.0, -1.0), 0.002),
            "a point behind the quad must be shadowed"
        );
        assert!(
            shadow.is_lit(Vec3::new(0.0, 0.0, 1.0), 0.002),
            "a point between light and quad must be lit"
        );
    }

    #[test]
    fn spot_shadow_pass_writes_occluder_depth() {        let renderer = scene();
        renderer.remove_light(0);
        renderer.add_light(
            Light::new("spot", LightType::Spot)
                .with_position(Vec3::new(0.0, 0.0, 5.0))
                .with_direction(Vec3::new(0.0, 0.0, -1.0))
                .with_color(Vec3::ONE)
                .with_intensity(1.0)
                .with_range(50.0)
                .with_cone_angles(30.0, 45.0)
                .with_shadows(true),
        );
        let frame = renderer.deferred_frame();
        ShadowPass::new(256, 1).execute(&renderer);

        let spot = frame.spot_shadow.read();
        assert!(
            spot.occluded_fraction() > 0.0,
            "the spot shadow map should contain the quad"
        );
        assert!(
            !spot.is_lit(Vec3::new(0.0, 0.0, -1.0), 0.002),
            "a point behind the quad must be shadowed by the spot"
        );
        assert!(
            spot.is_lit(Vec3::new(0.0, 0.0, 1.0), 0.002),
            "a point between the spot and the quad must be lit"
        );
    }

    #[test]
    fn point_shadow_pass_writes_occluder_depth() {
        let renderer = scene();
        renderer.remove_light(0);
        renderer.add_light(
            Light::new("point", LightType::Point)
                .with_position(Vec3::new(0.0, 0.0, 5.0))
                .with_color(Vec3::ONE)
                .with_intensity(1.0)
                .with_range(50.0)
                .with_shadows(true),
        );
        let frame = renderer.deferred_frame();
        ShadowPass::new(256, 1).execute(&renderer);

        let cube = frame.point_shadow.read();
        // The quad at z=0 sits 5 m in front of the light, on the -Z face.
        assert!(
            cube.faces[5].occluded_fraction() > 0.0,
            "the -Z face should contain the quad"
        );
        assert!(
            !cube.is_lit(Vec3::new(0.0, 0.0, -1.0), 0.002),
            "a point behind the quad must be shadowed"
        );
        assert!(
            cube.is_lit(Vec3::new(0.0, 0.0, 1.0), 0.002),
            "a point between the light and the quad must be lit"
        );
    }

    #[test]
    fn cube_shadow_selects_the_face_and_shadows_behind_an_occluder() {
        let mut cube = CubeShadowMap::new(64);
        cube.set_position(Vec3::ZERO, 0.1, 50.0);
        // An occluder plane at 5 m on the +X face.
        let (_, _, occluder_depth) = cube.faces[0]
            .project(Vec3::new(5.0, 0.0, 0.0))
            .expect("projects into the +X face");
        cube.faces[0].depth.fill(occluder_depth);

        assert!(
            !cube.is_lit(Vec3::new(10.0, 0.0, 0.0), 0.001),
            "a point behind the occluder on +X is shadowed"
        );
        assert!(
            cube.is_lit(Vec3::new(1.0, 0.0, 0.0), 0.001),
            "a point in front of the occluder is lit"
        );
        assert!(
            cube.is_lit(Vec3::new(-10.0, 0.0, 0.0), 0.001),
            "the untouched -X face stays lit"
        );

        // Projection used to cross-check the GPU cube readback.
        let (face, u, v, depth) = cube
            .project(Vec3::new(5.0, 0.0, 0.0))
            .expect("projects");
        assert_eq!(face, 0);
        assert!((u - 0.5).abs() < 0.01 && (v - 0.5).abs() < 0.01);
        assert!(depth > 0.0 && depth < 1.0);
        assert_eq!(cube.project(Vec3::new(0.0, 0.0, -5.0)).unwrap().0, 5);
    }

    #[test]
    fn shadow_map_tolerates_a_hand_built_zero_size() {
        // `ShadowMap::size` is public, so callers can bypass the `max(1)`
        // invariant of `ShadowMap::new` (the same hazard the cube face test
        // pins). Both samplers must degrade to the bounds-guarded "lit" value
        // instead of panicking in `clamp(0, size - 1)`.
        let mut map = ShadowMap::new(1);
        map.size = 0;
        map.depth.clear();
        assert!(map.is_lit(Vec3::ZERO, 0.0));
        assert_eq!(map.directional_factor(Vec3::ZERO, 0.0), 1.0);
    }

    #[test]
    fn cube_shadow_tolerates_a_hand_built_zero_size_face() {
        // `ShadowMap::size` is public, so callers can bypass the `max(1)`
        // invariant of `ShadowMap::new`. Sampling must then degrade to the
        // bounds-guarded "lit" path instead of underflowing `size - 1`.
        let mut cube = CubeShadowMap::new(1);
        cube.set_position(Vec3::ZERO, 0.1, 50.0);
        for face in &mut cube.faces {
            face.size = 0;
            face.depth.clear();
        }
        assert!(cube.is_lit(Vec3::new(5.0, 0.0, 0.0), 0.001));
    }

    #[test]
    fn non_finite_camera_position_does_not_poison_lighting() {
        // `Camera::position` is public and documented as possibly non-finite:
        // the camera sanitizes its own matrices, but keeps the field raw. The
        // lighting pass must shade with the same finite pose, not the raw one.
        let renderer = Renderer::new(RenderConfig {
            width: 64,
            height: 64,
            shadow_map_size: 256,
            ..RenderConfig::default()
        });
        let mut camera = camera();
        // Keep the helper's finite view of the quad; poison only the pose.
        camera.position = Vec3::new(f32::NAN, f32::INFINITY, 0.0);
        renderer.add_camera(camera);
        let mesh = renderer.register_mesh(quad_mesh(1.0));
        renderer.add_object(RenderObject::new(mesh, Mat4::identity()));
        renderer.add_light(
            Light::new("key", LightType::Directional)
                .with_direction(Vec3::new(0.0, 0.0, -1.0))
                .with_color(Vec3::ONE)
                .with_intensity(1.0),
        );
        let frame = renderer.deferred_frame();
        GeometryPass::new().execute(&renderer);
        LightingPass::new().execute(&renderer);
        let lit = frame.lighting.read().get(32, 32);
        assert!(
            lit.x.is_finite() && lit.y.is_finite() && lit.z.is_finite(),
            "a non-finite camera pose poisoned the lighting target: {lit:?}"
        );
    }

    #[test]
    fn lighting_pass_shades_a_facing_surface() {
        let renderer = scene();
        let frame = renderer.deferred_frame();
        ShadowPass::new(256, 1).execute(&renderer);
        GeometryPass::new().execute(&renderer);
        LightingPass::new().execute(&renderer);
        let lit = frame.lighting.read().get(32, 32);
        assert!(lit.x > 0.2, "lit pixel {lit:?}");

        // Same scene with the light pointing the other way: only ambient remains.
        let dark_renderer = scene();
        dark_renderer.remove_light(0);
        dark_renderer.add_light(
            Light::new("back", LightType::Directional)
                .with_direction(Vec3::new(0.0, 0.0, 1.0))
                .with_color(Vec3::ONE)
                .with_intensity(1.0),
        );
        let dark_frame = dark_renderer.deferred_frame();
        GeometryPass::new().execute(&dark_renderer);
        LightingPass::new().execute(&dark_renderer);
        let dark = dark_frame.lighting.read().get(32, 32);
        assert!(dark.x < lit.x * 0.5, "dark {dark:?} vs lit {lit:?}");
    }

    #[test]
    fn post_process_tonemaps_hdr_into_range() {
        let renderer = scene();
        let frame = renderer.deferred_frame();
        frame.lighting.write().clear(Vec4::new(8.0, 4.0, 2.0, 1.0));

        let mut post = PostProcessPass::new();
        post.remove_effect(PostProcessEffect::Bloom);
        post.remove_effect(PostProcessEffect::FXAA);
        post.execute(&renderer);

        let pixel = frame.post.read().final_target.get(10, 10);
        assert!(pixel.x <= 1.0 && pixel.y <= 1.0 && pixel.z <= 1.0);
        assert!(
            pixel.x > pixel.y && pixel.y > pixel.z,
            "ordering lost: {pixel:?}"
        );
        assert!(
            pixel.x > 0.5,
            "HDR 8 should survive tone mapping: {pixel:?}"
        );
    }

    #[test]
    fn bloom_replicates_a_bright_pixel_like_the_gpu_chain() {
        let renderer = scene();
        let frame = renderer.deferred_frame();
        {
            let mut lighting = frame.lighting.write();
            lighting.clear(Vec4::ZERO);
            // Odd texel: the GPU bright pass point-samples (2x+1, 2y+1).
            lighting.set(33, 33, Vec4::new(16.0, 16.0, 16.0, 1.0));
        }
        let mut post = PostProcessPass::new();
        post.remove_effect(PostProcessEffect::FXAA);
        post.execute(&renderer);

        let post = frame.post.read();
        let centre = post.final_target.get(33, 33).x;
        let neighbour = post.final_target.get(34, 33).x;
        let far = post.final_target.get(0, 0).x;
        assert!(centre > neighbour, "centre {centre} neighbour {neighbour}");
        assert!(
            neighbour > far,
            "bloom must bleed: neighbour {neighbour} far {far}"
        );
        assert!(post.bloom[0].pixels.iter().any(|p| p.x > 0.0));
    }

    // -- Post-processing parity with the GPU chain -------------------------

    /// Independent transcription of the GPU post chain (`BRIGHT_FRAGMENT`,
    /// `DOWNSAMPLE_FRAGMENT`, `POST_FRAGMENT`, `FXAA_FRAGMENT` in
    /// `gpu_deferred.rs`) with `GL_NEAREST` + `CLAMP_TO_EDGE` sampling. This is
    /// the parity oracle for the tests below.
    ///
    /// The fixtures must be finite and non-negative: the shader's `pow` is
    /// undefined outside that range, and [`sanitize_hdr`] (F4 policy) handles
    /// it in the implementation, not here.
    fn gpu_post_reference(
        hdr: &[Vec4],
        width: usize,
        height: usize,
        bloom: bool,
        tonemap: bool,
        fxaa: bool,
    ) -> Vec<Vec4> {
        // GL NEAREST at the fragment centre: floor((x + 0.5) / dst * size),
        // evaluated exactly in integer arithmetic (see `nearest_texel`).
        let nearest = |x: usize, dst: usize, size: usize| -> usize {
            (((2 * x as u64 + 1) * size as u64) / (2 * dst as u64)) as usize
        };
        let luma = |c: Vec4| c.x * 0.2126 + c.y * 0.7152 + c.z * 0.0722;
        let half_w = (width / 2).max(1);
        let half_h = (height / 2).max(1);
        let quarter_w = (half_w / 2).max(1);
        let quarter_h = (half_h / 2).max(1);

        // BRIGHT_FRAGMENT into the half target (viewport width/2 x height/2).
        let mut half = vec![Vec4::ZERO; half_w * half_h];
        if width / 2 > 0 && height / 2 > 0 {
            for y in 0..half_h {
                for x in 0..half_w {
                    let c = hdr[nearest(y, half_h, height) * width + nearest(x, half_w, width)];
                    let l = luma(c);
                    half[y * half_w + x] = if l > 1.0 {
                        Vec4::new(
                            c.x * (l - 1.0) / l,
                            c.y * (l - 1.0) / l,
                            c.z * (l - 1.0) / l,
                            1.0,
                        )
                    } else {
                        Vec4::new(0.0, 0.0, 0.0, 1.0)
                    };
                }
            }
        }

        // DOWNSAMPLE_FRAGMENT into the quarter target: taps at the fragment
        // centre offset by half a `u_texel`, and the GPU sets `u_texel` from
        // the full resolution (2 / width), not from the half texture.
        let mut quarter = vec![Vec4::ZERO; quarter_w * quarter_h];
        if width / 4 > 0 && height / 4 > 0 {
            let texel_x = 2.0 / width as f32;
            let texel_y = 2.0 / height as f32;
            for y in 0..quarter_h {
                for x in 0..quarter_w {
                    let u = (x as f32 + 0.5) / quarter_w as f32;
                    let v = (y as f32 + 0.5) / quarter_h as f32;
                    let mut acc = Vec4::ZERO;
                    for dy in [-0.5f32, 0.5] {
                        let sy = ((v + dy * texel_y) * half_h as f32)
                            .floor()
                            .clamp(0.0, half_h as f32 - 1.0) as usize;
                        for dx in [-0.5f32, 0.5] {
                            let sx = ((u + dx * texel_x) * half_w as f32)
                                .floor()
                                .clamp(0.0, half_w as f32 - 1.0) as usize;
                            acc += half[sy * half_w + sx];
                        }
                    }
                    quarter[y * quarter_w + x] = acc * 0.25;
                }
            }
        }

        // POST_FRAGMENT: composite, Reinhard, gamma. Alpha is carried through.
        let mut image = hdr.to_vec();
        if bloom {
            for y in 0..height {
                for x in 0..width {
                    let h = half[nearest(y, height, half_h) * half_w + nearest(x, width, half_w)];
                    let q =
                        quarter[nearest(y, height, quarter_h) * quarter_w + nearest(x, width, quarter_w)];
                    let pixel = &mut image[y * width + x];
                    pixel.x = pixel.x + h.x * 0.6 + q.x * 0.6;
                    pixel.y = pixel.y + h.y * 0.6 + q.y * 0.6;
                    pixel.z = pixel.z + h.z * 0.6 + q.z * 0.6;
                }
            }
        }
        if tonemap {
            for pixel in &mut image {
                for c in [&mut pixel.x, &mut pixel.y, &mut pixel.z] {
                    let x = *c;
                    *c = (x / (1.0 + x)).powf(1.0 / 2.2);
                }
            }
        }

        // FXAA_FRAGMENT over the tone-mapped image.
        if fxaa {
            let source = image.clone();
            let at = |x: isize, y: isize| -> Vec4 {
                let x = x.clamp(0, width as isize - 1) as usize;
                let y = y.clamp(0, height as isize - 1) as usize;
                source[y * width + x]
            };
            for y in 0..height as isize {
                for x in 0..width as isize {
                    let centre = at(x, y);
                    let left = at(x - 1, y);
                    let right = at(x + 1, y);
                    let up = at(x, y - 1);
                    let down = at(x, y + 1);
                    let lo = luma(left).min(luma(right)).min(luma(up)).min(luma(down));
                    let hi = luma(left).max(luma(right)).max(luma(up)).max(luma(down));
                    image[y as usize * width + x as usize] = if hi - lo > 0.12 {
                        let smooth = (left + right + up + down + centre) * 0.2;
                        Vec4::new(smooth.x, smooth.y, smooth.z, centre.w)
                    } else {
                        centre
                    };
                }
            }
        }

        for pixel in &mut image {
            *pixel = to_ldr(*pixel);
        }
        image
    }

    #[test]
    fn bloom_bright_pass_point_samples_like_the_gpu() {
        // Only the odd texels carry light. The GPU bright pass samples the HDR
        // source with GL_NEAREST at the half-resolution centres, i.e. exactly
        // those odd texels; a 2x2 box average would see a quarter of the
        // energy and fall under the luma threshold.
        let (width, height) = (8usize, 8usize);
        let mut hdr = vec![Vec4::ZERO; width * height];
        for y in 0..height {
            for x in 0..width {
                if x % 2 == 1 && y % 2 == 1 {
                    hdr[y * width + x] = Vec4::new(8.0, 8.0, 8.0, 1.0);
                }
            }
        }
        let mut mips = [
            RenderTarget::new(4, 4, Vec4::ZERO),
            RenderTarget::new(2, 2, Vec4::ZERO),
        ];
        build_bloom(&hdr, width, height, &mut mips);
        let luma = 8.0;
        let expected = 8.0 * ((luma - 1.0) / luma);
        assert!(
            mips[0].pixels.iter().all(|p| (p.x - expected).abs() < 1.0e-6),
            "bright pass must sample the odd texels: {:?}",
            mips[0].pixels[0]
        );
    }

    #[test]
    fn bloom_bright_pass_keeps_the_gpu_texel_mapping() {
        // A ramp makes the sampled texel observable: half(x, y) must be the
        // bright pass of hdr(2x+1, 2y+1), not of hdr(2x, 2y) or a block mean.
        let (width, height) = (8usize, 8usize);
        let hdr: Vec<Vec4> = (0..width * height)
            .map(|i| {
                let value = (i + 1) as f32;
                Vec4::new(value, value, value, 1.0)
            })
            .collect();
        let mut mips = [
            RenderTarget::new(4, 4, Vec4::ZERO),
            RenderTarget::new(2, 2, Vec4::ZERO),
        ];
        build_bloom(&hdr, width, height, &mut mips);
        for y in 0..4 {
            for x in 0..4 {
                let source = hdr[(2 * y + 1) * width + 2 * x + 1].x;
                let expected = source * ((source - 1.0) / source);
                let got = mips[0].pixels[y * 4 + x].x;
                assert!((got - expected).abs() < 1.0e-5, "({x},{y}): {got} vs {expected}");
            }
        }
    }

    #[test]
    fn nearest_texel_maps_exactly_at_non_power_of_two_sizes() {
        // The bright pass at even sizes samples the odd texels: that is the
        // GPU's half-resolution fragment centre under GL_NEAREST.
        for (dst, size) in [(41usize, 82usize), (360, 720), (683, 1366), (960, 1920)] {
            for x in 0..dst {
                assert_eq!(nearest_texel(x, dst, size), 2 * x + 1, "{dst}->{size} x {x}");
            }
        }
        // The composite samples a half-resolution mip in 2x2 blocks.
        for size in [82usize, 720, 1366, 1920] {
            for x in 0..size {
                assert_eq!(nearest_texel(x, size, size / 2), x / 2, "{size} x {x}");
            }
        }
        // The old f32 divide-then-multiply formula flipped the first column
        // of an 82-wide bright pass to texel 0; the exact mapping keeps 1.
        let old =
            |x: usize, dst: usize, size: usize| ((x as f32 + 0.5) / dst as f32 * size as f32) as usize;
        assert_eq!(old(0, 41, 82), 0);
        assert_eq!(nearest_texel(0, 41, 82), 1);
    }

    #[test]
    fn bloom_bright_pass_maps_exactly_at_non_power_of_two_sizes() {
        // 82x720 is the review counterexample: (0.5 / 41) * 82 rounds to
        // 0.9999999 in f32, so the old mapping sampled texel 0 instead of the
        // intended odd texel 1. Power-of-two fixtures cannot see this.
        let (width, height) = (82usize, 720usize);
        let hdr: Vec<Vec4> = (0..width * height)
            .map(|i| Vec4::new((i % 1000) as f32 + 2.0, 0.0, 0.0, 1.0))
            .collect();
        let mut mips = [
            RenderTarget::new(41, 360, Vec4::ZERO),
            RenderTarget::new(20, 180, Vec4::ZERO),
        ];
        build_bloom(&hdr, width, height, &mut mips);
        let bright = |c: Vec4| {
            let luma = c.x * 0.2126 + c.y * 0.7152 + c.z * 0.0722;
            if luma > 1.0 {
                c.x * ((luma - 1.0) / luma)
            } else {
                0.0
            }
        };
        for y in 0..360 {
            for x in 0..41 {
                let source = hdr[(2 * y + 1) * width + 2 * x + 1];
                assert_eq!(mips[0].pixels[y * 41 + x].x, bright(source), "({x},{y})");
            }
        }
    }

    #[test]
    fn bloom_quarter_mip_matches_the_gpu_texel_uniform_at_odd_sizes() {
        // The GPU derives u_texel from the full resolution (2 / width), not
        // from the truncated half mip, so at odd sizes the four taps sit
        // slightly inside half a source texel. The old software centred them
        // at exactly +/-0.5 source texels and sampled different texels.
        for (width, height) in [(7usize, 7usize), (15, 15), (9, 13)] {
            let half_w = (width / 2).max(1);
            let half_h = (height / 2).max(1);
            let quarter_w = (half_w / 2).max(1);
            let quarter_h = (half_h / 2).max(1);
            let hdr: Vec<Vec4> = (0..width * height)
                .map(|i| Vec4::new((i % 97) as f32, ((i * 7) % 89) as f32, (i % 13) as f32, 1.0))
                .collect();
            let mut mips = [
                RenderTarget::new(half_w as u32, half_h as u32, Vec4::ZERO),
                RenderTarget::new(quarter_w as u32, quarter_h as u32, Vec4::ZERO),
            ];
            build_bloom(&hdr, width, height, &mut mips);
            let half = mips[0].clone();
            let texel_x = 2.0 / width as f32;
            let texel_y = 2.0 / height as f32;
            for y in 0..quarter_h {
                for x in 0..quarter_w {
                    let u = (x as f32 + 0.5) / quarter_w as f32;
                    let v = (y as f32 + 0.5) / quarter_h as f32;
                    let mut expected = Vec4::ZERO;
                    for dy in [-0.5f32, 0.5] {
                        let sy = ((v + dy * texel_y) * half_h as f32)
                            .floor()
                            .clamp(0.0, half_h as f32 - 1.0) as usize;
                        for dx in [-0.5f32, 0.5] {
                            let sx = ((u + dx * texel_x) * half_w as f32)
                                .floor()
                                .clamp(0.0, half_w as f32 - 1.0) as usize;
                            expected += half.pixels[sy * half_w + sx];
                        }
                    }
                    let expected = expected * 0.25;
                    let got = mips[1].pixels[y * quarter_w + x];
                    assert!(
                        (got.x - expected.x).abs() < 1.0e-6
                            && (got.y - expected.y).abs() < 1.0e-6
                            && (got.z - expected.z).abs() < 1.0e-6,
                        "{width}x{height} ({x},{y}): {got:?} vs {expected:?}"
                    );
                }
            }
            if width == 7 || width == 15 {
                // The two formulas really do disagree here, so the test above
                // is a regression test and not a tautology.
                let gpu = ((0.5f32 + 0.5 * texel_x) * half_w as f32).floor() as usize;
                let old = (0.5f32 * half_w as f32 + 0.5).floor() as usize;
                assert_ne!(gpu, old, "{width}: tap formulas must differ");
            }
        }
    }

    #[test]
    fn bloom_mips_stay_clear_when_the_gpu_viewport_is_empty() {
        // Quarter viewport is width/4: empty below 4.
        let hdr = vec![Vec4::new(8.0, 8.0, 8.0, 1.0); 3 * 3];
        let mut mips = [
            RenderTarget::new(1, 1, Vec4::ZERO),
            RenderTarget::new(1, 1, Vec4::ZERO),
        ];
        build_bloom(&hdr, 3, 3, &mut mips);
        assert!(mips[0].pixels[0].x > 0.0, "the bright pass drew at 3x3");
        assert_eq!(mips[1].pixels[0], Vec4::ZERO, "quarter viewport is empty");

        // Half viewport is width/2: empty below 2.
        let hdr = vec![Vec4::new(8.0, 8.0, 8.0, 1.0)];
        let mut mips = [
            RenderTarget::new(1, 1, Vec4::ZERO),
            RenderTarget::new(1, 1, Vec4::ZERO),
        ];
        build_bloom(&hdr, 1, 1, &mut mips);
        assert_eq!(mips[0].pixels[0], Vec4::ZERO, "half viewport is empty");
    }

    #[test]
    fn bloom_quarter_mip_is_the_gpu_two_by_two_downsample() {
        let (width, height) = (8usize, 8usize);
        let hdr: Vec<Vec4> = (0..width * height)
            .map(|i| Vec4::new((i % 11) as f32, ((i * 3) % 7) as f32, (i % 5) as f32, 1.0))
            .collect();
        let mut mips = [
            RenderTarget::new(4, 4, Vec4::ZERO),
            RenderTarget::new(2, 2, Vec4::ZERO),
        ];
        build_bloom(&hdr, width, height, &mut mips);
        let half = mips[0].clone();
        let quarter = &mips[1];
        for y in 0..2 {
            for x in 0..2 {
                let mut expected = Vec4::ZERO;
                for dy in 0..2 {
                    for dx in 0..2 {
                        expected += half.pixels[(2 * y + dy) * 4 + 2 * x + dx];
                    }
                }
                expected = expected * 0.25;
                let got = quarter.pixels[y * 2 + x];
                assert!(
                    (got.x - expected.x).abs() < 1.0e-6
                        && (got.y - expected.y).abs() < 1.0e-6
                        && (got.z - expected.z).abs() < 1.0e-6,
                    "({x},{y}): {got:?} vs {expected:?}"
                );
            }
        }
    }

    #[test]
    fn bloom_composite_adds_both_mips_with_gpu_weights() {
        let renderer = scene();
        let frame = renderer.deferred_frame();
        let (width, height) = (64usize, 64usize);
        let mut input = vec![Vec4::new(0.25, 0.5, 0.75, 1.0); width * height];
        input[33 * width + 33] = Vec4::new(16.0, 16.0, 16.0, 1.0);
        frame.lighting.write().pixels.copy_from_slice(&input);
        frame.render_post(&[PostProcessEffect::Bloom]);

        let post = frame.post.read();
        let half = &post.bloom[0];
        let quarter = &post.bloom[1];
        let (half_w, half_h) = (half.width as usize, half.height as usize);
        let (quarter_w, quarter_h) = (quarter.width as usize, quarter.height as usize);
        let nearest = |x: usize, dst: usize, size: usize| -> usize {
            (((2 * x as u64 + 1) * size as u64) / (2 * dst as u64)) as usize
        };
        for y in 0..height {
            for x in 0..width {
                let h = half.pixels[nearest(y, height, half_h) * half_w + nearest(x, width, half_w)];
                let q = quarter
                    .pixels[nearest(y, height, quarter_h) * quarter_w + nearest(x, width, quarter_w)];
                let source = input[y * width + x];
                let expected = Vec4::new(source.x + h.x * 0.6 + q.x * 0.6, source.y + h.y * 0.6 + q.y * 0.6, source.z + h.z * 0.6 + q.z * 0.6, source.w);
                let got = post.hdr[y * width + x];
                assert!(
                    (got.x - expected.x).abs() < 1.0e-6
                        && (got.y - expected.y).abs() < 1.0e-6
                        && (got.z - expected.z).abs() < 1.0e-6,
                    "({x},{y}): {got:?} vs {expected:?}"
                );
            }
        }
        // The quarter mip really contributes: at (34, 33) the half mip is
        // out of range but the quarter mip still covers the bright texel.
        assert!(post.hdr[33 * width + 34].x > input[33 * width + 34].x);
    }

    #[test]
    fn tonemap_matches_the_gpu_reinhard_gamma_curve() {
        for x in [0.0f32, 0.01, 0.1, 0.25, 0.5, 1.0, 2.0, 4.0, 8.0, 16.0, 50.0, 255.0] {
            let gpu = (x / (1.0 + x)).powf(1.0 / 2.2);
            let soft = tonemap_gpu(x);
            assert!((soft - gpu).abs() < 1.0e-7, "x {x}: {soft} vs {gpu}");
        }
        // Out-of-range input degrades to black instead of NaN.
        assert_eq!(tonemap_gpu(-2.0), 0.0);
        assert_eq!(tonemap_gpu(f32::NAN), 0.0);
        assert_eq!(tonemap_gpu(f32::INFINITY), 1.0);
    }

    #[test]
    fn fxaa_matches_the_gpu_kernel() {
        let (width, height) = (5usize, 3usize);
        let mut input = vec![Vec4::new(0.1, 0.2, 0.3, 1.0); width * height];
        for y in 0..height {
            for x in 3..width {
                input[y * width + x] = Vec4::new(0.9, 0.8, 0.7, 1.0);
            }
        }
        let mut out = vec![Vec4::ZERO; input.len()];
        let mut luma_map = vec![0.0; input.len()];
        fxaa_into(&input, width, height, &mut out, &mut luma_map);

        let luma = |c: Vec4| c.x * 0.2126 + c.y * 0.7152 + c.z * 0.0722;
        let at = |x: isize, y: isize| -> Vec4 {
            let x = x.clamp(0, width as isize - 1) as usize;
            let y = y.clamp(0, height as isize - 1) as usize;
            input[y * width + x]
        };
        for y in 0..height as isize {
            for x in 0..width as isize {
                let centre = at(x, y);
                let left = at(x - 1, y);
                let right = at(x + 1, y);
                let up = at(x, y - 1);
                let down = at(x, y + 1);
                let lo = luma(left).min(luma(right)).min(luma(up)).min(luma(down));
                let hi = luma(left).max(luma(right)).max(luma(up)).max(luma(down));
                let expected = if hi - lo > 0.12 {
                    let smooth = (left + right + up + down + centre) * 0.2;
                    Vec4::new(smooth.x, smooth.y, smooth.z, centre.w)
                } else {
                    centre
                };
                let got = out[y as usize * width + x as usize];
                assert!(
                    (got.x - expected.x).abs() < 1.0e-6
                        && (got.y - expected.y).abs() < 1.0e-6
                        && (got.z - expected.z).abs() < 1.0e-6
                        && (got.w - expected.w).abs() < 1.0e-6,
                    "({x},{y}): {got:?} vs {expected:?}"
                );
            }
        }
    }

    #[test]
    fn fxaa_edge_test_ignores_the_centre_luma() {
        // Flat neighbourhood with a lone bright centre: the GPU edge range is
        // built from the four neighbours only, so the centre must pass
        // through untouched even though including it would trigger a blur.
        let (width, height) = (3usize, 3usize);
        let mut input = vec![Vec4::new(0.5, 0.5, 0.5, 1.0); width * height];
        input[4] = Vec4::new(0.9, 0.9, 0.9, 1.0);
        let mut out = vec![Vec4::ZERO; input.len()];
        let mut luma_map = vec![0.0; input.len()];
        fxaa_into(&input, width, height, &mut out, &mut luma_map);
        assert_eq!(out[4], input[4]);
    }

    #[test]
    fn post_chain_matches_the_gpu_formula() {
        let renderer = scene();
        let frame = renderer.deferred_frame();
        let (width, height) = (64usize, 64usize);
        let mut hdr = vec![Vec4::ZERO; width * height];
        for y in 0..height {
            for x in 0..width {
                let fx = x as f32 / width as f32;
                let fy = y as f32 / height as f32;
                hdr[y * width + x] = Vec4::new(
                    0.05 + 3.0 * fx * fx,
                    0.05 + 2.0 * fy,
                    0.05 + 1.5 * (fx + fy),
                    1.0,
                );
            }
        }
        // Bright spots, at least one on an odd texel so the bright pass sees it.
        hdr[33 * width + 33] = Vec4::new(24.0, 18.0, 12.0, 1.0);
        hdr[20 * width + 21] = Vec4::new(9.0, 9.0, 9.0, 1.0);
        frame.lighting.write().pixels.copy_from_slice(&hdr);
        frame.render_post(&[
            PostProcessEffect::Bloom,
            PostProcessEffect::ToneMapping,
            PostProcessEffect::FXAA,
        ]);

        let expected = gpu_post_reference(&hdr, width, height, true, true, true);
        let post = frame.post.read();
        for y in 0..height {
            for x in 0..width {
                let got = post.final_target.get(x as u32, y as u32);
                let want = expected[y * width + x];
                assert!(
                    (got.x - want.x).abs() < 1.0e-5
                        && (got.y - want.y).abs() < 1.0e-5
                        && (got.z - want.z).abs() < 1.0e-5
                        && (got.w - want.w).abs() < 1.0e-5,
                    "({x},{y}): {got:?} vs {want:?}"
                );
            }
        }
    }

    #[test]
    fn post_chain_preserves_alpha_and_masks_bloom_halos() {
        let renderer = scene();
        let frame = renderer.deferred_frame();
        let (width, height) = (64usize, 64usize);
        // Alpha 0 everywhere (background), one bright geometry texel with
        // alpha 1 on an odd texel so the bright pass sees it.
        let mut hdr = vec![Vec4::new(0.0, 0.0, 0.0, 0.0); width * height];
        hdr[33 * width + 33] = Vec4::new(16.0, 16.0, 16.0, 1.0);
        frame.lighting.write().pixels.copy_from_slice(&hdr);
        frame.render_post(&[
            PostProcessEffect::Bloom,
            PostProcessEffect::ToneMapping,
            PostProcessEffect::FXAA,
        ]);

        let post = frame.post.read();
        let bright = post.final_target.get(33, 33);
        assert!((bright.w - 1.0).abs() < 1.0e-6, "geometry keeps alpha 1: {bright:?}");
        let halo = post.final_target.get(34, 33);
        assert!(halo.x > 0.0, "bloom energy still bleeds into rgb: {halo:?}");
        assert_eq!(halo.w, 0.0, "background alpha must mask the halo: {halo:?}");
        assert_eq!(post.final_target.get(0, 0).w, 0.0);
    }

    #[test]
    fn post_chain_applies_one_hdr_policy_to_non_finite_inputs() {
        let (width, height) = (64usize, 64usize);
        let run = |value: Vec4, bloom: bool| -> Vec4 {
            let renderer = scene();
            let frame = renderer.deferred_frame();
            let mut hdr = vec![Vec4::new(0.0, 0.0, 0.0, 0.0); width * height];
            hdr[33 * width + 33] = value;
            frame.lighting.write().pixels.copy_from_slice(&hdr);
            let mut effects = vec![PostProcessEffect::ToneMapping];
            if bloom {
                effects.push(PostProcessEffect::Bloom);
            }
            frame.render_post(&effects);
            let post = frame.post.read();
            post.final_target.get(33, 33)
        };
        // +inf saturates to white whether or not bloom runs (it used to be
        // white without bloom and black with it, through inf/inf = NaN).
        for bloom in [false, true] {
            let pixel = run(Vec4::new(f32::INFINITY, f32::INFINITY, f32::INFINITY, 1.0), bloom);
            assert!(pixel.x > 0.99, "bloom {bloom}: {pixel:?}");
        }
        // NaN and negative radiance degrade to black.
        for bloom in [false, true] {
            let pixel = run(Vec4::new(f32::NAN, f32::NAN, f32::NAN, 1.0), bloom);
            assert_eq!(pixel.x, 0.0, "bloom {bloom}: {pixel:?}");
            let pixel = run(Vec4::new(-2.0, -2.0, -2.0, 1.0), bloom);
            assert_eq!(pixel.x, 0.0, "bloom {bloom}: {pixel:?}");
        }
    }

    #[test]
    fn post_chain_matches_the_gpu_formula_at_an_odd_size() {
        // 37x23: odd, non-power-of-two, so the bright pass, the quarter
        // downsample and the composite all hit the non-exact ratios.
        let (width, height) = (37usize, 23usize);
        let renderer = Renderer::new(RenderConfig {
            width: width as u32,
            height: height as u32,
            shadow_map_size: 256,
            ..RenderConfig::default()
        });
        renderer.add_camera(camera());
        let frame = renderer.deferred_frame();
        let mut hdr = vec![Vec4::ZERO; width * height];
        for y in 0..height {
            for x in 0..width {
                let fx = x as f32 / width as f32;
                let fy = y as f32 / height as f32;
                hdr[y * width + x] = Vec4::new(
                    0.05 + 3.0 * fx * fx,
                    0.05 + 2.0 * fy,
                    0.05 + 1.5 * (fx + fy),
                    1.0,
                );
            }
        }
        hdr[11 * width + 11] = Vec4::new(24.0, 18.0, 12.0, 1.0);
        frame.lighting.write().pixels.copy_from_slice(&hdr);
        frame.render_post(&[
            PostProcessEffect::Bloom,
            PostProcessEffect::ToneMapping,
            PostProcessEffect::FXAA,
        ]);

        let expected = gpu_post_reference(&hdr, width, height, true, true, true);
        let post = frame.post.read();
        for y in 0..height {
            for x in 0..width {
                let got = post.final_target.get(x as u32, y as u32);
                let want = expected[y * width + x];
                assert!(
                    (got.x - want.x).abs() < 1.0e-5
                        && (got.y - want.y).abs() < 1.0e-5
                        && (got.z - want.z).abs() < 1.0e-5
                        && (got.w - want.w).abs() < 1.0e-5,
                    "({x},{y}): {got:?} vs {want:?}"
                );
            }
        }
    }

    #[test]
    fn full_deferred_pipeline_produces_an_image() {
        let renderer = scene();
        renderer.add_render_pass(Box::new(ShadowPass::new(256, 1)));
        renderer.add_render_pass(Box::new(GeometryPass::new()));
        renderer.add_render_pass(Box::new(LightingPass::new()));
        renderer.add_render_pass(Box::new(PostProcessPass::new()));
        renderer.render();

        let frame = renderer.deferred_frame();
        let post = frame.post.read();
        assert_eq!(post.final_target.width, 64);
        assert_eq!(post.final_target.height, 64);
        let non_black = post
            .final_target
            .pixels
            .iter()
            .filter(|p| p.x > 0.0 || p.y > 0.0 || p.z > 0.0)
            .count();
        assert!(non_black > 100, "non-black pixels {non_black}");
    }

    #[test]
    fn disabled_passes_do_not_touch_targets() {
        let renderer = scene();
        let frame = renderer.deferred_frame();
        let mut geometry = GeometryPass::new();
        geometry.set_enabled(false);
        geometry.execute(&renderer);
        assert_eq!(frame.gbuffer.read().occupied(), 0);
    }

    // -- Detail / wrinkle maps --------------------------------------------

    #[test]
    fn detail_albedo_modulates_the_gbuffer() {
        let mut material = Material::new("detail").with_base_color(Vec4::new(1.0, 0.5, 0.25, 1.0));
        material.set_property(
            DETAIL_ALBEDO_PROPERTY,
            MaterialProperty::Vec4(Vec4::new(0.5, 0.5, 0.5, 1.0)),
        );
        let (albedo, _) = gbuffer_centre(&scene_with_material(material));
        assert!((albedo.x - 0.5).abs() < 1.0e-5, "{albedo:?}");
        assert!((albedo.y - 0.25).abs() < 1.0e-5, "{albedo:?}");
        assert!((albedo.z - 0.125).abs() < 1.0e-5, "{albedo:?}");
    }

    #[test]
    fn detail_albedo_is_clamped_to_the_unit_range() {
        let mut material = Material::new("detail");
        material.set_property(
            DETAIL_ALBEDO_PROPERTY,
            MaterialProperty::Vec4(Vec4::new(2.0, -1.0, 0.5, 8.0)),
        );
        let (albedo, _) = gbuffer_centre(&scene_with_material(material));
        assert_eq!(albedo, Vec4::new(1.0, 0.0, 0.5, 0.5), "roughness stays in w");
    }

    #[test]
    fn wrinkle_normal_perturbs_and_renormalizes() {
        let (_, plain) = gbuffer_centre(&scene());
        assert!((plain.z - 1.0).abs() < 1.0e-3, "plain normal {plain:?}");

        let mut material = Material::new("wrinkle");
        material.set_property(
            WRINKLE_NORMAL_PROPERTY,
            MaterialProperty::Vec3(Vec3::new(1.0, 0.0, 0.0)),
        );
        let (_, normal) = gbuffer_centre(&scene_with_material(material));
        assert!((normal.xyz().length() - 1.0).abs() < 1.0e-4, "{normal:?}");
        assert!((normal.x - 1.0).abs() < 1.0e-3, "{normal:?}");
        assert!(normal.z.abs() < 1.0e-3, "{normal:?}");
    }

    #[test]
    fn wrinkle_strength_zero_keeps_the_normal() {
        let mut material = Material::new("wrinkle");
        material.set_property(
            WRINKLE_NORMAL_PROPERTY,
            MaterialProperty::Vec3(Vec3::new(0.0, 1.0, 0.0)),
        );
        material.set_property(WRINKLE_STRENGTH_PROPERTY, MaterialProperty::Float(0.0));
        let (_, normal) = gbuffer_centre(&scene_with_material(material));
        assert!((normal.z - 1.0).abs() < 1.0e-3, "{normal:?}");
    }

    /// A byte wrinkle map is a tangent-space normal map: texels decode `*2-1`
    /// like both GPU shaders. A constant `Vec3`/`Vec4` property is already
    /// authored in `-1..=1` and must pass through undecoded.
    #[test]
    fn wrinkle_texture_decodes_as_a_normal_map_but_constants_do_not() {
        let sample = |property: MaterialProperty, texture: Option<Texture>| {
            let mut material = Material::new("wrinkle");
            material.set_property(WRINKLE_NORMAL_PROPERTY, property);
            let mut textures = std::collections::HashMap::new();
            if let Some(texture) = texture {
                textures.insert(7, texture);
            }
            DetailBinding::resolve(Some(&material), &textures)
                .sample(Vec2::ZERO)
                .wrinkle
        };
        let byte = |value: u8| {
            Texture::new("wrinkle", 1, 1, TextureFormat::RGBA8)
                .with_data(vec![value, value, value, 255])
        };

        // Mid-grey is the normal map's zero: 128/255 decodes to ~0.0, not the
        // raw 0.5 the software path used to clamp to.
        let raw = byte(128).sample_nearest(0.5, 0.5);
        assert!((raw.x - 0.5).abs() < 0.01, "the raw texel is mid-scale: {raw:?}");
        let mid = sample(MaterialProperty::Texture(7), Some(byte(128)));
        assert!(mid.length() < 0.02, "mid-grey must decode to ~zero: {mid:?}");

        // Full-scale bytes reach both ends of the documented -1..=1 range.
        let full = sample(MaterialProperty::Texture(7), Some(byte(255)));
        assert!((full - Vec3::ONE).length() < 1.0e-6, "{full:?}");
        let zero = sample(MaterialProperty::Texture(7), Some(byte(0)));
        assert!((zero - Vec3::new(-1.0, -1.0, -1.0)).length() < 1.0e-6, "{zero:?}");

        // Constants keep their authored value: no decode, no range change.
        let constant = sample(MaterialProperty::Vec3(Vec3::new(0.5, -0.25, 0.75)), None);
        assert_eq!(constant, Vec3::new(0.5, -0.25, 0.75));
        let constant4 = sample(
            MaterialProperty::Vec4(Vec4::new(0.5, -0.25, 0.75, 0.125)),
            None,
        );
        assert_eq!(constant4, Vec3::new(0.5, -0.25, 0.75));
    }

    /// Quad with 0..1 UVs so texture sampling is observable.
    fn uv_quad_mesh(half: f32) -> Mesh {
        let vertex = |x: f32, y: f32, u: f32, v: f32| {
            Vertex::new(Vec3::new(x, y, 0.0))
                .with_normal(Vec3::FORWARD)
                .with_uv(Vec2::new(u, v))
        };
        Mesh::new("uv_quad")
            .with_vertices(vec![
                vertex(-half, -half, 0.0, 0.0),
                vertex(half, -half, 1.0, 0.0),
                vertex(half, half, 1.0, 1.0),
                vertex(-half, half, 0.0, 1.0),
            ])
            .with_indices(vec![0, 1, 2, 0, 2, 3])
    }

    /// Renderer with a UV-mapped quad; callers register materials and objects.
    fn uv_quad_renderer() -> Renderer {
        let renderer = Renderer::new(RenderConfig {
            width: 64,
            height: 64,
            shadow_map_size: 256,
            ..RenderConfig::default()
        });
        renderer.add_camera(camera());
        renderer
    }

    #[test]
    fn detail_scale_selects_texels_from_a_registered_texture() {
        // 2x2 grid: red, green / blue, white.
        let texture = Texture::new("detail", 2, 2, TextureFormat::RGBA8).with_data(vec![
            255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, 255, 255, 255, 255,
        ]);
        let render_with = |scale: Option<Vec2>| {
            let renderer = uv_quad_renderer();
            let frame = renderer.deferred_frame();
            let texture_id = frame.register_texture(texture.clone());
            let mut material = Material::new("detail");
            material.set_property(DETAIL_ALBEDO_PROPERTY, MaterialProperty::Texture(texture_id));
            if let Some(scale) = scale {
                material.set_property(DETAIL_SCALE_PROPERTY, MaterialProperty::Vec2(scale));
            }
            let material_id = renderer.register_material(material);
            let mesh_id = renderer.register_mesh(uv_quad_mesh(1.0));
            renderer
                .add_object(RenderObject::new(mesh_id, Mat4::identity()).with_material(material_id));
            GeometryPass::new().execute(&renderer);
            let gbuffer = frame.gbuffer.read();
            let albedo = gbuffer.albedo.get(32, 32);
            let world = gbuffer.position.get(32, 32).xyz();
            (albedo, Vec2::new((world.x + 1.0) * 0.5, (world.y + 1.0) * 0.5))
        };

        let (unscaled, uv) = render_with(None);
        let expected = texture.sample_nearest(uv.x, uv.y);
        assert_eq!(unscaled.xyz(), expected.xyz(), "uv {uv:?}");
        // Doubling the scale wraps the centre UV into a different texel.
        let (scaled, _) = render_with(Some(Vec2::new(2.0, 2.0)));
        let expected = texture.sample_nearest(uv.x * 2.0, uv.y * 2.0);
        assert_eq!(scaled.xyz(), expected.xyz());
        assert_ne!(scaled, unscaled, "detail_scale must be observable");
    }

    /// The decoded wrinkle normal reaches the software G-buffer: a byte texel
    /// below mid-scale produces a negative normal component, which the raw
    /// 0..1 texel could never do.
    #[test]
    fn wrinkle_texture_decode_is_visible_in_the_software_gbuffer() {
        let render_with = |bytes: [u8; 4]| {
            let renderer = uv_quad_renderer();
            let frame = renderer.deferred_frame();
            let texture = Texture::new("wrinkle", 1, 1, TextureFormat::RGBA8)
                .with_data(bytes.to_vec());
            let texture_id = frame.register_texture(texture);
            let mut material = Material::new("wrinkle");
            material.set_property(WRINKLE_NORMAL_PROPERTY, MaterialProperty::Texture(texture_id));
            let material_id = renderer.register_material(material);
            let mesh_id = renderer.register_mesh(uv_quad_mesh(1.0));
            renderer
                .add_object(RenderObject::new(mesh_id, Mat4::identity()).with_material(material_id));
            GeometryPass::new().execute(&renderer);
            let gbuffer = frame.gbuffer.read();
            gbuffer.normal.get(32, 32).xyz()
        };

        // (128, 128, 255) decodes to ~(0, 0, 1): the surface normal survives.
        let flat = render_with([128, 128, 255, 255]);
        assert!((flat - Vec3::FORWARD).length() < 0.02, "flat map perturbed: {flat:?}");
        // A full red byte is +X, a zero byte is -X in the tangent frame.
        let positive = render_with([255, 128, 255, 255]);
        let negative = render_with([0, 128, 255, 255]);
        assert!(positive.x > 0.5, "{positive:?}");
        assert!(negative.x < -0.5, "a byte texture must reach the negative side: {negative:?}");
    }

    #[test]
    fn surface_map_overrides_roughness_and_metallic() {
        let render_with = |surface: MaterialProperty| {
            let renderer = uv_quad_renderer();
            let frame = renderer.deferred_frame();
            let property = match surface {
                MaterialProperty::Texture(_) => {
                    // r = 0.2 roughness, g = 0.8 metallic.
                    let texture = Texture::new("surface", 1, 1, TextureFormat::RGBA8)
                        .with_data(vec![51, 204, 0, 255]);
                    let texture_id = frame.register_texture(texture);
                    MaterialProperty::Texture(texture_id)
                }
                other => other,
            };
            let mut material = Material::new("surface").with_roughness(0.9).with_metallic(0.1);
            material.set_property(SURFACE_MAP_PROPERTY, property);
            let material_id = renderer.register_material(material);
            let mesh_id = renderer.register_mesh(uv_quad_mesh(1.0));
            renderer
                .add_object(RenderObject::new(mesh_id, Mat4::identity()).with_material(material_id));
            GeometryPass::new().execute(&renderer);
            let gbuffer = frame.gbuffer.read();
            (gbuffer.albedo.get(32, 32).w, gbuffer.normal.get(32, 32).w)
        };

        let (roughness, metallic) = render_with(MaterialProperty::Vec4(Vec4::new(0.3, 0.6, 0.0, 0.0)));
        assert!((roughness - 0.3).abs() < 1.0e-6, "{roughness}");
        assert!((metallic - 0.6).abs() < 1.0e-6, "{metallic}");

        let (roughness, metallic) = render_with(MaterialProperty::Texture(0));
        assert!((roughness - 51.0 / 255.0).abs() < 1.0e-6, "{roughness}");
        assert!((metallic - 204.0 / 255.0).abs() < 1.0e-6, "{metallic}");
    }

    // -- Normal transform --------------------------------------------------

    #[test]
    fn normals_use_the_inverse_transpose_under_non_uniform_scale() {
        let vertex = Vertex::new(Vec3::ZERO).with_normal(Vec3::new(1.0, 1.0, 0.0).normalize());
        let model = Mat4::scaling(Vec3::new(4.0, 1.0, 1.0));
        let projected =
            project_vertex(&vertex, &Mat4::identity(), &model, &normal_matrix(&model), 64.0, 64.0)
                .expect("projects");
        // Raw normal-matrix result: the fragment stage normalizes after
        // interpolation, like the GPU varyings, so no per-vertex normalize.
        let expected_raw = normal_matrix(&model).transform_vector(vertex.normal);
        assert!(
            (projected.normal - expected_raw).length() < 1.0e-6,
            "got {:?} expected raw {expected_raw:?}",
            projected.normal
        );
        assert!(
            (projected.normal.length() - 1.0).abs() > 0.1,
            "the normal must not be pre-normalized: {:?}",
            projected.normal
        );
        let expected = Vec3::new(0.25, 1.0, 0.0).normalize();
        assert!(
            (projected.normal.normalize() - expected).length() < 1.0e-5,
            "got {:?} expected {expected:?}",
            projected.normal
        );
        let naive = model.transform_vector(vertex.normal).normalize();
        assert!(
            (projected.normal.normalize() - naive).length() > 0.1,
            "the naive transform must differ; got {naive:?}"
        );
    }

    #[test]
    fn wrinkle_uses_the_vertex_bitangent_frame() {
        let normal = Vec3::FORWARD;
        let tangent = Vec3::RIGHT;
        let wrinkle = Vec3::new(0.0, 1.0, 0.0);
        // A mirrored UV frame flips the authored bitangent; the GPU reads it
        // directly instead of synthesizing normal x tangent.
        let regular = perturb_normal(normal, tangent, Vec3::UP, wrinkle, 1.0);
        let mirrored = perturb_normal(normal, tangent, Vec3::DOWN, wrinkle, 1.0);
        assert!((regular - Vec3::UP).length() < 1.0e-5, "{regular:?}");
        assert!((mirrored - Vec3::DOWN).length() < 1.0e-5, "{mirrored:?}");

        // Skewed authored tangents are kept (normalized only), not
        // Gram-Schmidt re-orthogonalized.
        let skewed = perturb_normal(normal, Vec3::new(1.0, 0.0, 1.0), Vec3::UP, Vec3::new(1.0, 0.0, 0.0), 1.0);
        assert!((skewed.x - 0.5f32.sqrt()).abs() < 1.0e-5, "skew lost: {skewed:?}");
        assert!((skewed.z - 0.5f32.sqrt()).abs() < 1.0e-5, "skew lost: {skewed:?}");
    }

    // -- Shadow selection --------------------------------------------------

    #[test]
    fn prepared_lights_hoist_constants_and_assign_shadow_owners() {
        let lights = vec![
            Light::new("disabled", LightType::Point)
                .with_enabled(false)
                .with_shadows(true),
            Light::new("sun", LightType::Directional)
                .with_direction(Vec3::new(0.0, 0.0, -2.0))
                .with_color(Vec3::new(0.5, 0.25, 0.125))
                .with_intensity(2.0)
                .with_shadows(true),
            Light::new("fill", LightType::Directional).with_shadows(true),
            Light::new("spot", LightType::Spot)
                .with_direction(Vec3::new(0.0, 0.0, -1.0))
                .with_cone_angles(30.0, 45.0)
                .with_shadows(true),
            Light::new("spot2", LightType::Spot).with_shadows(true),
        ];
        let prepared = prepare_lights(&lights, Vec3::ZERO, 256, 512);
        assert_eq!(
            prepared.len(),
            3,
            "disabled lights are dropped and only one directional is shaded"
        );
        assert!((prepared[0].direction - Vec3::new(0.0, 0.0, 1.0)).length() < 1.0e-6);
        assert_eq!(prepared[0].radiance, Vec3::new(1.0, 0.5, 0.25));
        assert!(prepared[0].shadow_owner);
        assert!(prepared[1].shadow_owner, "the first casting spot owns the map");
        assert!(!prepared[2].shadow_owner);
        assert!((prepared[1].outer_cosine - 45f32.to_radians().cos()).abs() < 1.0e-6);
    }

    /// qa-render-final F5: one canonical, per-light-type normal offset shared by
    /// both paths. The GPU is the source of truth, so these are the exact
    /// numbers its uniforms receive.
    #[test]
    fn receiver_offsets_are_the_canonical_formula_for_every_light_type() {
        // Directional: one texel of the fitted ortho map, floored at the legacy
        // offset (a test map with no fit reports 0.0 texels).
        assert_eq!(shadow_normal_offset(0.0), MIN_SHADOW_NORMAL_OFFSET);
        assert_eq!(shadow_normal_offset(0.01), MIN_SHADOW_NORMAL_OFFSET);
        assert_eq!(shadow_normal_offset(0.25), 0.25);
        assert_eq!(shadow_normal_offset(f32::NAN), MIN_SHADOW_NORMAL_OFFSET);
        let map = ShadowMap::new(1024);
        assert_eq!(map.texel_world, 0.0, "an unfitted map reports no texel size");

        // Point: a cube face spans 90 degrees, so one texel is 2 * d / size.
        assert!((cube_face_texel_world(256, 4.0) - 8.0 / 256.0).abs() < 1.0e-9);
        assert_eq!(cube_face_texel_world(256, 0.0), 0.0);
        assert_eq!(cube_face_texel_world(256, f32::NAN), 0.0);

        // Spot/perspective: one texel is 2 * d * tan(fov/2) / size.
        let fov = crate::gpu_deferred::spot_cone_fov(0.5);
        let expected = 2.0 * (fov * 0.5).tan() / 512.0;
        assert!((perspective_texel_world(fov, 512, 1.0) - expected).abs() < 1.0e-6);

        // The prepared lights carry exactly the per-unit texel the GPU uploads
        // for `u_point_shadow_texel_per_unit` / `u_spot_shadow_texel_per_unit`.
        let spot = Light::new("spot", LightType::Spot)
            .with_position(Vec3::new(1.0, 2.0, 3.0))
            .with_direction(Vec3::new(0.0, 0.0, -1.0))
            .with_cone_angles(30.0, 45.0)
            .with_shadows(true);
        let lights = vec![
            Light::new("point", LightType::Point)
                .with_position(Vec3::new(0.0, 1.0, 0.0))
                .with_shadows(true),
            spot,
        ];
        let prepared = prepare_lights(&lights, Vec3::ZERO, 256, 512);
        let point = &prepared[0];
        let spot = &prepared[1];
        assert!((point.shadow_texel_per_unit - 2.0 / 256.0).abs() < 1.0e-7);
        let spot_fov = crate::gpu_deferred::spot_cone_fov(spot.outer_cosine);
        let per_unit = 2.0 * (spot_fov * 0.5).tan() / 512.0;
        assert!((spot.shadow_texel_per_unit - per_unit).abs() < 1.0e-7);
        // At the light's surface the offset is the legacy floor, and it grows
        // with receiver distance until the texel exceeds it.
        assert_eq!(
            shadow_normal_offset(point.shadow_texel_per_unit * 0.5),
            MIN_SHADOW_NORMAL_OFFSET
        );
        assert!(shadow_normal_offset(spot.shadow_texel_per_unit * 100.0) > MIN_SHADOW_NORMAL_OFFSET);
    }

    /// qa-render-final F8(a): "not authored" and "authored but unreadable" must
    /// not collapse into the same value, on either path.
    #[test]
    fn absent_wrinkle_strength_is_neutral_but_malformed_is_off() {
        let plain = Material::new("plain");
        assert_eq!(
            material_scalar_property(&plain, WRINKLE_STRENGTH_PROPERTY),
            MaterialScalar::Absent
        );
        assert_eq!(wrinkle_strength(&plain), 1.0, "absent keeps the documented default");

        // A value of the wrong type is what a typo/authoring mistake produces.
        let mut mistyped = Material::new("mistyped");
        mistyped.set_property(
            WRINKLE_STRENGTH_PROPERTY,
            MaterialProperty::Vec2(Vec2::new(0.5, 0.0)),
        );
        assert_eq!(
            material_scalar_property(&mistyped, WRINKLE_STRENGTH_PROPERTY),
            MaterialScalar::Malformed
        );
        assert_eq!(
            wrinkle_strength(&mistyped),
            0.0,
            "a malformed strength turns the effect off, never fully on"
        );
        // The visible consequence: the normal is left unperturbed.
        let textures = std::collections::HashMap::new();
        let binding = DetailBinding::resolve(Some(&mistyped), &textures);
        assert_eq!(binding.wrinkle_strength, 0.0);

        // Integers are legible scalars, not malformed ones.
        let mut integer = Material::new("integer");
        integer.set_property(WRINKLE_STRENGTH_PROPERTY, MaterialProperty::Int(1));
        assert_eq!(
            material_scalar_property(&integer, WRINKLE_STRENGTH_PROPERTY),
            MaterialScalar::Value(1.0)
        );
        assert_eq!(wrinkle_strength(&integer), 1.0);

        // Both paths go through the same reader, so they agree by construction.
        assert_eq!(crate::gpu_deferred::GpuMaterial::from_material(&plain).wrinkle_strength, 1.0);
        assert_eq!(
            crate::gpu_deferred::GpuMaterial::from_material(&mistyped).wrinkle_strength,
            0.0
        );
    }

    #[test]
    fn prepare_lights_matches_the_gpu_light_caps() {        let mut lights = Vec::new();
        for index in 0..6 {
            lights.push(
                Light::new(format!("point{index}"), LightType::Point)
                    .with_position(Vec3::new(index as f32, 0.0, 0.0))
                    .with_shadows(index == 4),
            );
        }
        for index in 0..5 {
            lights.push(
                Light::new(format!("spot{index}"), LightType::Spot)
                    .with_direction(Vec3::new(0.0, 0.0, -1.0))
                    .with_shadows(index == 4),
            );
        }
        lights.push(Light::new("sun0", LightType::Directional).with_shadows(true));
        lights.push(Light::new("sun1", LightType::Directional).with_shadows(true));

        // The eye sits past the point lights, so nearest-first reverses their
        // submission order: the four kept point lights are 5, 4, 3, 2.
        let eye = Vec3::new(5.0, 0.0, 0.0);
        let prepared = prepare_lights(&lights, eye, 256, 512);
        let count = |kind: LightType| prepared.iter().filter(|l| l.light_type == kind).count();
        assert_eq!(count(LightType::Directional), 1, "one directional like the GPU");
        assert_eq!(count(LightType::Point), MAX_POINT_LIGHTS);
        assert_eq!(count(LightType::Spot), MAX_SPOT_LIGHTS);
        // The kept point lights are the nearest four, nearest first.
        let points: Vec<f32> = prepared
            .iter()
            .filter(|l| l.light_type == LightType::Point)
            .map(|l| l.position.x)
            .collect();
        assert_eq!(points, vec![5.0, 4.0, 3.0, 2.0]);
        // The casting point light (submission 4) is kept at nearest position 1
        // and owns the cube map; the casting spot light (submission 4) is past
        // the spot cap, so no map is sampled by it (the GPU shader never
        // reaches that index).
        let point_owners: Vec<usize> = prepared
            .iter()
            .enumerate()
            .filter(|(_, l)| l.light_type == LightType::Point && l.shadow_owner)
            .map(|(position, _)| position)
            .collect();
        assert_eq!(point_owners, vec![1], "the kept caster owns the cube map");
        assert_eq!(prepared[1].position.x, 4.0);
        let spot_owners = prepared
            .iter()
            .filter(|l| l.light_type == LightType::Spot && l.shadow_owner)
            .count();
        assert_eq!(spot_owners, 0, "a spot caster past the cap owns nothing");
        assert!(
            prepared
                .iter()
                .find(|l| l.light_type == LightType::Directional)
                .expect("one directional")
                .shadow_owner,
            "the first directional owns its map"
        );
    }

    #[test]
    fn later_casting_lights_do_not_sample_the_first_lights_shadow_map() {
        let build = |lights: &[Light]| {
            let renderer = Renderer::new(RenderConfig {
                width: 64,
                height: 64,
                shadow_map_size: 256,
                ..RenderConfig::default()
            });
            renderer.add_camera(camera());
            let mesh = renderer.register_mesh(quad_mesh(1.0));
            let material = renderer.register_material(Material::new("m"));
            renderer
                .add_object(RenderObject::new(mesh, Mat4::identity()).with_material(material));
            for light in lights {
                renderer.add_light(light.clone());
            }
            renderer
        };
        let key = Light::new("key", LightType::Point)
            .with_position(Vec3::new(0.0, 0.0, 5.0))
            .with_range(50.0)
            .with_shadows(true);
        let fill = key.clone();

        let both = build(&[key, fill.clone()]);
        let both_frame = both.deferred_frame();
        GeometryPass::new().execute(&both);
        // Force the first light's single cube map to shadow everything.
        both_frame
            .point_shadow
            .write()
            .faces
            .iter_mut()
            .for_each(|face| face.depth.fill(0.0));
        LightingPass::new().execute(&both);
        let both_lit = both_frame.lighting.read().get(32, 32);

        let fill_only = build(&[fill]);
        let fill_frame = fill_only.deferred_frame();
        GeometryPass::new().execute(&fill_only);
        LightingPass::new().execute(&fill_only);
        let fill_lit = fill_frame.lighting.read().get(32, 32);

        assert!(
            (both_lit.x - fill_lit.x).abs() < 1.0e-5,
            "the second casting light must not sample the first one's map: \
             both {both_lit:?} fill-only {fill_lit:?}"
        );
        assert!(both_lit.x > 0.0);
    }

    // -- Light selection model ---------------------------------------------

    /// Deterministic xorshift32 used by the light-selection model check.
    struct SelectionRng(u32);

    impl SelectionRng {
        fn new(seed: u32) -> Self {
            Self(if seed == 0 { 0x9E37_79B9 } else { seed })
        }

        fn next_u32(&mut self) -> u32 {
            let mut x = self.0;
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            self.0 = x;
            x
        }

        /// Uniform in `[0, 1)`.
        fn unit(&mut self) -> f32 {
            (self.next_u32() >> 8) as f32 * (1.0 / (1u32 << 24) as f32)
        }

        fn range(&mut self, lo: f32, hi: f32) -> f32 {
            lo + (hi - lo) * self.unit()
        }

        fn pick<T: Copy>(&mut self, values: &[T]) -> T {
            values[(self.next_u32() as usize) % values.len()]
        }

        /// Fisher-Yates shuffle: the same light set in another insertion order.
        fn shuffle<T>(&mut self, values: &mut [T]) {
            for i in (1..values.len()).rev() {
                let j = (self.next_u32() as usize) % (i + 1);
                values.swap(i, j);
            }
        }
    }

    /// Values a hostile caller can feed a light parameter: both signed zeros,
    /// subnormals, huge and tiny magnitudes, the cone boundaries, both
    /// infinities and NaN.
    const HOSTILE_LIGHT_F32: &[f32] = &[
        0.0,
        -0.0,
        1.0,
        -1.0,
        0.5,
        2.0,
        10.0,
        f32::MIN_POSITIVE,
        -f32::MIN_POSITIVE,
        f32::from_bits(1),
        -f32::from_bits(1),
        f32::EPSILON,
        1.0e-30,
        -1.0e-30,
        1.0e30,
        -1.0e30,
        1.0e38,
        -1.0e38,
        f32::MAX,
        -f32::MAX,
        f32::INFINITY,
        f32::NEG_INFINITY,
        f32::NAN,
        30.0,
        45.0,
        90.0,
        180.0,
        -180.0,
        360.0,
    ];

    /// Tied values: a few magnitudes so random lights collide often (equal
    /// positions, ranges, angles and therefore equal distances).
    const TIED_LIGHT_F32: &[f32] = &[0.0, 1.0, 2.0, 10.0];

    /// One hostile `f32`: a curated edge value, a tied value, a log-uniform
    /// magnitude spanning subnormals to `f32::MAX`, or an ordinary number.
    fn hostile_light_f32(rng: &mut SelectionRng) -> f32 {
        match rng.next_u32() % 4 {
            0 => rng.pick(HOSTILE_LIGHT_F32),
            1 => rng.pick(TIED_LIGHT_F32),
            2 => {
                let magnitude = 10.0f32.powf(rng.range(-38.0, 38.0));
                if (rng.next_u32() & 1) == 0 {
                    magnitude
                } else {
                    -magnitude
                }
            }
            _ => rng.range(-4.0, 4.0),
        }
    }

    fn hostile_light_vec3(rng: &mut SelectionRng) -> Vec3 {
        Vec3::new(
            hostile_light_f32(rng),
            hostile_light_f32(rng),
            hostile_light_f32(rng),
        )
    }

    /// Random light: mixed type, toggled enabled/caster flags and hostile
    /// parameters. The builders repair the values, so the selection sees the
    /// same sanitized fields a real caller would submit.
    fn random_model_light(rng: &mut SelectionRng, index: usize) -> Light {
        let light_type = match rng.next_u32() % 10 {
            0 => LightType::Directional,
            1..=5 => LightType::Point,
            6..=8 => LightType::Spot,
            _ => LightType::Area,
        };
        Light::new(format!("model {index}"), light_type)
            .with_position(hostile_light_vec3(rng))
            .with_direction(hostile_light_vec3(rng))
            .with_color(hostile_light_vec3(rng))
            .with_intensity(hostile_light_f32(rng))
            .with_range(hostile_light_f32(rng))
            .with_cone_angles(hostile_light_f32(rng), hostile_light_f32(rng))
            .with_shadows((rng.next_u32() & 1) == 1)
            .with_shadow_map_size(rng.next_u32() % 4096)
            .with_shadow_bias(hostile_light_f32(rng))
            .with_enabled(!rng.next_u32().is_multiple_of(5))
    }

    /// Selection policy the brute-force reference applies.
    ///
    /// Only [`Self::NearestFirst`] is the shipped contract; every other
    /// variant is a deliberately wrong model fed to the same checker by the
    /// mutation test.
    #[derive(Clone, Copy, PartialEq, Eq, Debug)]
    enum SelectionPolicy {
        /// Plausible but wrong: keep the first lights in submission order -
        /// the first enabled directional and the first four enabled
        /// point/spot lights - ignoring distance. This was the old contract;
        /// it is now the rejected mutant, because with more lights than the
        /// cap it can keep an arbitrary far light and drop a near one that
        /// actually illuminates the viewer.
        SubmissionOrder,
        /// The documented contract: `capped_lights` orders the enabled
        /// lights nearest first by distance from the camera eye to the light
        /// position, exact ties broken by the earlier submission (the stable
        /// id), and then keeps the first directional and the first four
        /// point/spot lights of that order. Each type's shadow map belongs to
        /// the first kept caster of that type. The GPU orders its uploaded
        /// arrays with the identical rule
        /// (`gpu_deferred::sort_lights_nearest_first`).
        NearestFirst,
        /// Wrong tie rule: nearest first, but exact distance ties prefer the
        /// later submission.
        NearestFirstLatestTie,
        /// Right selection, wrong owner index: the last kept caster of a type
        /// owns its map instead of the first.
        LastCasterOwner,
    }

    /// Brute-force reference selection, written from the documented contract
    /// without calling `capped_lights`/`prepare_lights`.
    #[derive(Clone, Debug, PartialEq, Eq)]
    struct ReferenceSelection {
        /// Indices into the submitted list, in shaded order.
        kept: Vec<usize>,
        directional_owner: Option<usize>,
        point_owner: Option<usize>,
        spot_owner: Option<usize>,
    }

    impl ReferenceSelection {
        /// Position in `kept` of the owner; `None` is the documented -1.
        fn owner(&self, kind: LightType) -> Option<usize> {
            match kind {
                LightType::Directional => self.directional_owner,
                LightType::Point => self.point_owner,
                LightType::Spot => self.spot_owner,
                LightType::Area => None,
            }
        }
    }

    /// Scale-safe distance in f64: the reference never overflows on huge or
    /// subnormal coordinates, and measures from the camera eye exactly like
    /// the production selection.
    fn reference_distance(position: Vec3, eye: Vec3) -> f64 {
        (position.x as f64 - eye.x as f64)
            .hypot(position.y as f64 - eye.y as f64)
            .hypot(position.z as f64 - eye.z as f64)
    }

    fn reference_selection(
        lights: &[Light],
        policy: SelectionPolicy,
        eye: Vec3,
    ) -> ReferenceSelection {
        let mut candidates: Vec<usize> = (0..lights.len())
            .filter(|&index| lights[index].enabled)
            .collect();
        match policy {
            SelectionPolicy::SubmissionOrder | SelectionPolicy::LastCasterOwner => {}
            SelectionPolicy::NearestFirst | SelectionPolicy::NearestFirstLatestTie => {
                candidates.sort_by(|&a, &b| {
                    let order = reference_distance(lights[a].position, eye)
                        .total_cmp(&reference_distance(lights[b].position, eye));
                    if policy == SelectionPolicy::NearestFirstLatestTie {
                        order.then(b.cmp(&a))
                    } else {
                        order.then(a.cmp(&b))
                    }
                });
            }
        }
        let mut kept = Vec::new();
        let (mut directional, mut points, mut spots) = (0usize, 0usize, 0usize);
        for index in candidates {
            match lights[index].light_type {
                LightType::Directional if directional == 0 => {
                    directional = 1;
                    kept.push(index);
                }
                LightType::Point if points < MAX_POINT_LIGHTS => {
                    points += 1;
                    kept.push(index);
                }
                LightType::Spot if spots < MAX_SPOT_LIGHTS => {
                    spots += 1;
                    kept.push(index);
                }
                _ => {}
            }
        }
        let mut reference = ReferenceSelection {
            kept,
            directional_owner: None,
            point_owner: None,
            spot_owner: None,
        };
        for kind in [LightType::Directional, LightType::Point, LightType::Spot] {
            let casters: Vec<usize> = reference
                .kept
                .iter()
                .enumerate()
                .filter(|(_, &index)| {
                    lights[index].cast_shadows && lights[index].light_type == kind
                })
                .map(|(position, _)| position)
                .collect();
            let owner = match policy {
                SelectionPolicy::LastCasterOwner => casters.last().copied(),
                _ => casters.first().copied(),
            };
            match kind {
                LightType::Directional => reference.directional_owner = owner,
                LightType::Point => reference.point_owner = owner,
                LightType::Spot => reference.spot_owner = owner,
                LightType::Area => {}
            }
        }
        reference
    }

    /// Bit image of one prepared light, comparable across runs.
    #[derive(Clone, Debug, PartialEq)]
    struct PreparedSnapshot {
        light_type: LightType,
        direction: [u32; 3],
        position: [u32; 3],
        radiance: [u32; 3],
        range: u32,
        outer_cosine: u32,
        inner_cosine: u32,
        cast_shadows: bool,
        shadow_owner: bool,
        shadow_bias: u32,
        shadow_texel_per_unit: u32,
    }

    fn prepared_snapshot(light: &PreparedLight) -> PreparedSnapshot {
        let bits = |v: Vec3| [v.x, v.y, v.z].map(f32::to_bits);
        PreparedSnapshot {
            light_type: light.light_type,
            direction: bits(light.direction),
            position: bits(light.position),
            radiance: bits(light.radiance),
            range: light.range.to_bits(),
            outer_cosine: light.outer_cosine.to_bits(),
            inner_cosine: light.inner_cosine.to_bits(),
            cast_shadows: light.cast_shadows,
            shadow_owner: light.shadow_owner,
            shadow_bias: light.shadow_bias.to_bits(),
            shadow_texel_per_unit: light.shadow_texel_per_unit.to_bits(),
        }
    }

    /// Independent recomputation of a prepared light's axis.
    fn reference_direction(light: &Light) -> Vec3 {
        let axis = if light.light_type == LightType::Directional {
            -light.direction
        } else {
            light.direction
        };
        // `Vec3::normalize` is documented scale-safe (zero and non-finite
        // vectors come back unchanged); mirror it in f64.
        let (x, y, z) = (axis.x as f64, axis.y as f64, axis.z as f64);
        let largest = x.abs().max(y.abs()).max(z.abs());
        if largest == 0.0 || !largest.is_finite() {
            return axis;
        }
        let (x, y, z) = (x / largest, y / largest, z / largest);
        let length = x.hypot(y).hypot(z);
        if length > 0.0 {
            Vec3::new(
                (x / length) as f32,
                (y / length) as f32,
                (z / length) as f32,
            )
        } else {
            axis
        }
    }

    /// Degrees to cosine in f64, independent of the production f32 helpers.
    fn reference_cosine(degrees: f32) -> f32 {
        ((degrees as f64) * std::f64::consts::PI / 180.0).cos() as f32
    }

    /// `color * intensity` with the documented non-finite product repair.
    fn reference_radiance(light: &Light) -> Vec3 {
        let channel = |color: f32, intensity: f32| {
            let product = (color as f64 * intensity as f64) as f32;
            if product.is_finite() {
                product
            } else {
                0.0
            }
        };
        Vec3::new(
            channel(light.color.x, light.intensity),
            channel(light.color.y, light.intensity),
            channel(light.color.z, light.intensity),
        )
    }

    /// One shadow texel per unit of receiver distance, re-derived from the
    /// light and the map edge lengths.
    fn reference_texel_per_unit(light: &Light, point_size: u32, spot_size: u32) -> f32 {
        match light.light_type {
            // A cube face spans 90 degrees: 2 * tan(45°) / size.
            LightType::Point => 2.0 / point_size.max(1) as f32,
            LightType::Spot => {
                let cosine = reference_cosine(light.outer_cone_angle).clamp(-1.0, 1.0) as f64;
                let fov = (2.0 * cosine.acos()).clamp(0.1, 3.0);
                (2.0 * (fov * 0.5).tan() / spot_size.max(1) as f64) as f32
            }
            _ => 0.0,
        }
    }

    fn close(actual: f32, expected: f32, tolerance: f32) -> bool {
        let scale = actual.abs().max(expected.abs()).max(1.0);
        (actual - expected).abs() <= tolerance * scale
    }

    /// Compares one prepared light with its source: every hoisted constant is
    /// recomputed independently.
    fn check_prepared_light(
        source: &Light,
        prepared: &PreparedLight,
        point_size: u32,
        spot_size: u32,
        context: &str,
    ) -> Result<(), String> {
        if prepared.light_type != source.light_type {
            return Err(format!(
                "{context}: type {:?} != {:?}",
                prepared.light_type, source.light_type
            ));
        }
        if prepared.position != source.position {
            return Err(format!(
                "{context}: position {:?} != {:?}",
                prepared.position, source.position
            ));
        }
        let direction = reference_direction(source);
        if !close(prepared.direction.x, direction.x, 1.0e-5)
            || !close(prepared.direction.y, direction.y, 1.0e-5)
            || !close(prepared.direction.z, direction.z, 1.0e-5)
        {
            return Err(format!(
                "{context}: direction {:?} != reference {direction:?}",
                prepared.direction
            ));
        }
        let radiance = reference_radiance(source);
        if !close(prepared.radiance.x, radiance.x, 1.0e-6)
            || !close(prepared.radiance.y, radiance.y, 1.0e-6)
            || !close(prepared.radiance.z, radiance.z, 1.0e-6)
        {
            return Err(format!(
                "{context}: radiance {:?} != reference {radiance:?}",
                prepared.radiance
            ));
        }
        if prepared.range != source.range {
            return Err(format!(
                "{context}: range {} != {}",
                prepared.range, source.range
            ));
        }
        let outer = reference_cosine(source.outer_cone_angle);
        if !close(prepared.outer_cosine, outer, 1.0e-5) {
            return Err(format!(
                "{context}: outer cosine {} != reference {outer}",
                prepared.outer_cosine
            ));
        }
        let inner = reference_cosine(source.inner_cone_angle);
        if !close(prepared.inner_cosine, inner, 1.0e-5) {
            return Err(format!(
                "{context}: inner cosine {} != reference {inner}",
                prepared.inner_cosine
            ));
        }
        if prepared.cast_shadows != source.cast_shadows {
            return Err(format!("{context}: cast_shadows"));
        }
        if prepared.shadow_bias != source.shadow_bias {
            return Err(format!("{context}: shadow bias"));
        }
        let texel = reference_texel_per_unit(source, point_size, spot_size);
        if !close(prepared.shadow_texel_per_unit, texel, 1.0e-5) {
            return Err(format!(
                "{context}: texel per unit {} != reference {texel}",
                prepared.shadow_texel_per_unit
            ));
        }
        Ok(())
    }

    /// Compares the real selection with the reference under `policy`.
    ///
    /// `Err` carries the first mismatch; the mutation test asserts that wrong
    /// policies are rejected here while the documented one is accepted.
    fn check_light_selection(
        lights: &[Light],
        policy: SelectionPolicy,
        eye: Vec3,
        point_size: u32,
        spot_size: u32,
    ) -> Result<(), String> {
        let reference = reference_selection(lights, policy, eye);
        let kept_ids: Vec<usize> = capped_lights(lights, eye)
            .iter()
            .map(|light| {
                lights
                    .iter()
                    .position(|submitted| std::ptr::eq(submitted, *light))
                    .expect("capped_lights must return submitted lights")
            })
            .collect();
        if kept_ids != reference.kept {
            return Err(format!(
                "kept ids {kept_ids:?} != reference {:?}",
                reference.kept
            ));
        }
        let prepared = prepare_lights(lights, eye, point_size, spot_size);
        if prepared.len() != reference.kept.len() {
            return Err(format!(
                "prepared {} lights != reference {}",
                prepared.len(),
                reference.kept.len()
            ));
        }
        for (position, prepared) in prepared.iter().enumerate() {
            let source = &lights[reference.kept[position]];
            let expected_owner = reference.owner(prepared.light_type) == Some(position);
            if prepared.shadow_owner != expected_owner {
                return Err(format!(
                    "prepared[{position}] ({:?}) owner {} != reference {expected_owner}",
                    prepared.light_type, prepared.shadow_owner
                ));
            }
            check_prepared_light(
                source,
                prepared,
                point_size,
                spot_size,
                &format!("prepared[{position}]"),
            )?;
        }
        // At most one owner per type, it is a selected caster, and a type with
        // no selected caster has none (-1) even when casters exist past the cap.
        for kind in [LightType::Directional, LightType::Point, LightType::Spot] {
            let owners: Vec<usize> = prepared
                .iter()
                .enumerate()
                .filter(|(_, light)| light.light_type == kind && light.shadow_owner)
                .map(|(position, _)| position)
                .collect();
            match reference.owner(kind) {
                Some(expected) => {
                    if owners.len() != 1 || owners[0] != expected {
                        return Err(format!(
                            "{kind:?} owners {owners:?} != [{expected}]"
                        ));
                    }
                    if !prepared[expected].cast_shadows {
                        return Err(format!("{kind:?} owner at {expected} is not a caster"));
                    }
                }
                None => {
                    if !owners.is_empty() {
                        return Err(format!(
                            "{kind:?} owners {owners:?} but the reference has none (-1)"
                        ));
                    }
                }
            }
        }
        Ok(())
    }

    /// selection-model: deterministic model check of light capping and shadow
    /// ownership.
    ///
    /// Random light sets (0..=20 lights, mixed point/spot/directional/area,
    /// enabled and caster flags toggled, hostile/tied/huge/tiny/non-finite
    /// parameters) are compared against the independent brute-force reference
    /// after every set: kept ids and their order, each type's shadow owner,
    /// every hoisted per-light constant, and no panic. The eye is random too,
    /// so distance ordering is exercised at hostile scales. The same set is
    /// checked again in a shuffled insertion order - identities may change,
    /// because the tie rule falls back to submission order, but the per-type
    /// capacity is invariant and the reference must agree again - and a
    /// repeated run must be bit-identical.
    #[test]
    fn selection_model_check_matches_the_reference_over_random_light_sets() {
        const CASES: u32 = 256;
        const MAX_LIGHTS: usize = 20;
        let sizes: &[u32] = &[0, 1, 64, 256, 512, 4096];

        let mut rng = SelectionRng::new(0x5E1E_C7A2);
        let (mut lights_seen, mut entries, mut owners) = (0usize, 0usize, 0usize);
        let (mut empty, mut full) = (0usize, 0usize);

        let kept_counts = |lights: &[Light], eye: Vec3| {
            let kept = capped_lights(lights, eye);
            let count = |kind| kept.iter().filter(|light| light.light_type == kind).count();
            [
                count(LightType::Directional),
                count(LightType::Point),
                count(LightType::Spot),
            ]
        };
        let capacity = |lights: &[Light]| {
            let enabled = |kind| {
                lights
                    .iter()
                    .filter(|light| light.enabled && light.light_type == kind)
                    .count()
            };
            [
                enabled(LightType::Directional).min(1),
                enabled(LightType::Point).min(MAX_POINT_LIGHTS),
                enabled(LightType::Spot).min(MAX_SPOT_LIGHTS),
            ]
        };
        let check = |lights: &[Light], eye: Vec3, point_size: u32, spot_size: u32, context: &str| {
            let outcome = std::panic::catch_unwind(|| {
                check_light_selection(
                    lights,
                    SelectionPolicy::NearestFirst,
                    eye,
                    point_size,
                    spot_size,
                )
            });
            match outcome {
                Ok(Ok(())) => {}
                Ok(Err(message)) => panic!("{context}: {message}"),
                Err(_) => panic!("{context}: selection panicked"),
            }
        };

        for case in 0..CASES {
            let count = (rng.next_u32() as usize) % (MAX_LIGHTS + 1);
            empty += usize::from(count == 0);
            full += usize::from(count == MAX_LIGHTS);
            let point_size = rng.pick(sizes);
            let spot_size = rng.pick(sizes);
            let eye = hostile_light_vec3(&mut rng);
            let lights: Vec<Light> = (0..count)
                .map(|index| random_model_light(&mut rng, index))
                .collect();
            lights_seen += lights.len();
            let context = format!("case {case} ({} lights)", lights.len());

            check(&lights, eye, point_size, spot_size, &context);

            let first: Vec<PreparedSnapshot> = prepare_lights(&lights, eye, point_size, spot_size)
                .iter()
                .map(prepared_snapshot)
                .collect();
            let second: Vec<PreparedSnapshot> = prepare_lights(&lights, eye, point_size, spot_size)
                .iter()
                .map(prepared_snapshot)
                .collect();
            assert_eq!(first, second, "{context}: repeated preparation differs");
            entries += first.len();
            owners += first.iter().filter(|light| light.shadow_owner).count();
            assert_eq!(
                kept_counts(&lights, eye),
                capacity(&lights),
                "{context}: capacity"
            );

            let mut shuffled = lights.clone();
            rng.shuffle(&mut shuffled);
            let shuffled_context = format!("{context} shuffled");
            check(&shuffled, eye, point_size, spot_size, &shuffled_context);
            assert_eq!(
                kept_counts(&shuffled, eye),
                capacity(&shuffled),
                "{shuffled_context}: capacity"
            );
            assert_eq!(
                kept_counts(&shuffled, eye),
                kept_counts(&lights, eye),
                "{context}: per-type capacity must not depend on insertion order"
            );
        }
        println!(
            "selection model check: {CASES} cases ({empty} empty, {full} at the 20-light max), \
             {lights_seen} lights, {entries} capped entries, {owners} shadow owners"
        );
    }

    /// selection-model: nearest-first capping is the contract and submission
    /// order is the rejected mutant.
    ///
    /// With cap+1 lights whose farthest one is submitted first, the nearest
    /// lights are kept (in nearest-first order), the shadow owner index refers
    /// to that kept set, and exact distance ties stay in submission order.
    #[test]
    fn nearest_first_capping_keeps_the_nearest_lights_and_their_owner() {
        const POINT_SIZE: u32 = 256;
        const SPOT_SIZE: u32 = 512;
        let eye = Vec3::new(0.0, 6.0, 10.0);
        let point_at = |x: f32, shadows: bool| {
            Light::new("point", LightType::Point)
                .with_position(Vec3::new(x, 0.0, 0.0))
                .with_shadows(shadows)
        };
        // Farthest first, nearest last; the only caster is submitted second
        // (the second farthest) and is still inside the cap of four.
        let lights: Vec<Light> = (0..5)
            .map(|index| point_at(40.0 - index as f32 * 10.0, index == 1))
            .collect();
        let kept: Vec<usize> = capped_lights(&lights, eye)
            .iter()
            .map(|light| {
                lights
                    .iter()
                    .position(|submitted| std::ptr::eq(submitted, *light))
                    .expect("capped lights are submitted lights")
            })
            .collect();
        assert_eq!(
            kept,
            vec![4, 3, 2, 1],
            "the cap must keep the nearest four, not the first four submitted"
        );
        let prepared = prepare_lights(&lights, eye, POINT_SIZE, SPOT_SIZE);
        assert_eq!(prepared.len(), MAX_POINT_LIGHTS);
        let owner = prepared
            .iter()
            .position(|light| light.shadow_owner)
            .expect("the kept caster owns the cube map");
        assert_eq!(owner, 3, "submission 1 is the fourth nearest");
        assert_eq!(prepared[owner].position, lights[1].position);

        // A caster outside the kept set owns nothing.
        let far_caster: Vec<Light> = (0..5)
            .map(|index| point_at(40.0 - index as f32 * 10.0, index == 0))
            .collect();
        assert!(
            prepare_lights(&far_caster, eye, POINT_SIZE, SPOT_SIZE)
                .iter()
                .all(|light| !light.shadow_owner),
            "the farthest caster is dropped by the cap and must not own the map"
        );

        // Exact distance ties keep submission order, so the cap is stable.
        let tied: Vec<Light> = (0..5).map(|_| point_at(5.0, false)).collect();
        let tied_kept: Vec<usize> = capped_lights(&tied, eye)
            .iter()
            .map(|light| {
                tied.iter()
                    .position(|submitted| std::ptr::eq(submitted, *light))
                    .expect("capped lights are submitted lights")
            })
            .collect();
        assert_eq!(tied_kept, vec![0, 1, 2, 3], "ties keep the stable id order");
    }

    /// selection-model: the checker rejects a wrong tie rule or owner index.
    ///
    /// The existing pins are hand-picked spot checks; each mutant below is a
    /// policy they do not distinguish (no >cap set with distinct distances, no
    /// all-tied set, no two in-cap casters of one type), so the model itself
    /// must reject it.
    #[test]
    fn selection_model_rejects_wrong_tie_rules_and_owner_indices() {
        const POINT_SIZE: u32 = 256;
        const SPOT_SIZE: u32 = 512;
        let eye = Vec3::ZERO;
        let point_at = |x: f32| {
            Light::new("point", LightType::Point).with_position(Vec3::new(x, 0.0, 0.0))
        };

        // Distance ordering: the nearest light is submitted last, so the
        // nearest-first cap keeps it while the rejected submission-order
        // model drops it.
        let distance_case: Vec<Light> = (0..5)
            .map(|index| point_at(40.0 - index as f32 * 10.0))
            .collect();
        assert_eq!(
            check_light_selection(
                &distance_case,
                SelectionPolicy::NearestFirst,
                eye,
                POINT_SIZE,
                SPOT_SIZE
            ),
            Ok(())
        );
        assert!(
            check_light_selection(
                &distance_case,
                SelectionPolicy::SubmissionOrder,
                eye,
                POINT_SIZE,
                SPOT_SIZE
            )
            .is_err(),
            "a submission-order cap must be rejected"
        );

        // Tie rule: five lights at the same distance. Stable nearest-first
        // agrees with submission order, so only the reversed-tie mutant is
        // rejected here - this case isolates the tie rule, not the ordering.
        let tie_case: Vec<Light> = (0..5).map(|_| point_at(0.0)).collect();
        assert_eq!(
            check_light_selection(
                &tie_case,
                SelectionPolicy::NearestFirst,
                eye,
                POINT_SIZE,
                SPOT_SIZE
            ),
            Ok(())
        );
        assert_eq!(
            check_light_selection(
                &tie_case,
                SelectionPolicy::SubmissionOrder,
                eye,
                POINT_SIZE,
                SPOT_SIZE
            ),
            Ok(()),
            "on a full tie stable nearest-first is indistinguishable from submission order"
        );
        assert!(
            check_light_selection(
                &tie_case,
                SelectionPolicy::NearestFirstLatestTie,
                eye,
                POINT_SIZE,
                SPOT_SIZE
            )
            .is_err(),
            "a later-wins tie rule must be rejected"
        );

        // Owner index: the first casting point inside the kept set owns the
        // cube map; a non-caster before it is skipped. A last-caster rule is
        // rejected even though both casters are valid lights.
        let owner_case: Vec<Light> = vec![
            point_at(1.0),
            point_at(2.0).with_shadows(true),
            point_at(3.0).with_shadows(true),
        ];
        assert_eq!(
            check_light_selection(
                &owner_case,
                SelectionPolicy::NearestFirst,
                eye,
                POINT_SIZE,
                SPOT_SIZE
            ),
            Ok(())
        );
        assert!(
            check_light_selection(
                &owner_case,
                SelectionPolicy::LastCasterOwner,
                eye,
                POINT_SIZE,
                SPOT_SIZE
            )
            .is_err(),
            "a last-caster owner index must be rejected"
        );

        // A caster past the cube cap owns nothing: the documented -1.
        let mut beyond_cap: Vec<Light> = (0..MAX_POINT_LIGHTS)
            .map(|index| point_at(index as f32))
            .collect();
        beyond_cap.push(point_at(99.0).with_shadows(true));
        let reference = reference_selection(&beyond_cap, SelectionPolicy::NearestFirst, eye);
        assert_eq!(reference.point_owner, None, "a caster past the cap is -1");
        assert_eq!(
            check_light_selection(
                &beyond_cap,
                SelectionPolicy::NearestFirst,
                eye,
                POINT_SIZE,
                SPOT_SIZE
            ),
            Ok(())
        );
    }

    // -- SSAO --------------------------------------------------------------

    #[test]
    fn ssao_darkens_concave_corners() {
        let (width, height) = (32u32, 32u32);
        let mut gbuffer = GBuffer::new(width, height);
        // Floor at y = 0; a wall at x < 6 rises away from it.
        for y in 0..height {
            for x in 0..width {
                let index = (y * width + x) as usize;
                let position = if x < 6 {
                    Vec3::new(x as f32 * 0.1, (6 - x) as f32 * 0.1, y as f32 * 0.1)
                } else {
                    Vec3::new(x as f32 * 0.1, 0.0, y as f32 * 0.1)
                };
                gbuffer.position.pixels[index] =
                    Vec4::new(position.x, position.y, position.z, 1.0);
                gbuffer.depth.depth[index] = 0.5;
            }
        }
        // Far away along +Z: every tap stays within the view-depth tolerance.
        let eye = Vec3::new(0.0, 0.0, 110.0);
        let corner = ssao(&gbuffer, 6, 16, Vec3::UP, eye);
        let open = ssao(&gbuffer, 20, 16, Vec3::UP, eye);
        assert!(open > 0.999, "open floor stays unoccluded: {open}");
        assert!(corner < 0.99, "the concave corner is darkened: {corner}");
        assert!(corner < open);
        assert!(corner >= 0.4, "matches the GPU clamp floor: {corner}");
    }

    #[test]
    fn ssao_rejects_silhouette_and_empty_taps() {
        let size = 16u32;
        let mut gbuffer = GBuffer::new(size, size);
        for y in 0..size {
            for x in 0..size {
                let index = (y * size + x) as usize;
                let (position, depth) = match x {
                    // A slightly sloped floor: same surface as the centre.
                    0..=9 => (Vec3::new(x as f32 * 0.1, x as f32 * 0.02, 0.0), 0.5),
                    // An overhang inside the 0.6 AO radius but on a surface
                    // far closer to the eye: a silhouette tap.
                    10 => (Vec3::new(0.8, 0.45, 0.35), 0.5),
                    // Uncovered texels: depth 1.0 while alpha stays 1.0.
                    _ => (Vec3::ZERO, 1.0),
                };
                gbuffer.position.pixels[index] =
                    Vec4::new(position.x, position.y, position.z, 1.0);
                gbuffer.depth.depth[index] = depth;
            }
        }
        let eye = Vec3::new(2.0, 3.0, 6.0);
        let (cx, cy) = (8u32, 8u32);
        let origin = gbuffer.position.pixels[(cy * size + cx) as usize].xyz();
        let normal = Vec3::UP;
        let actual = ssao(&gbuffer, cx, cy, normal, eye);

        // Independent expectation: the GPU's public tap mirror, fed the CPU
        // coverage channel (depth) as alpha.
        let mut expected_occlusion = 0.0;
        let mut naive_occlusion = 0.0;
        for i in 0..8 {
            let angle = i as f32 / 8.0 * std::f32::consts::TAU;
            let x = (cx as f32 + angle.cos() * 3.0)
                .round()
                .clamp(0.0, size as f32 - 1.0) as u32;
            let y = (cy as f32 + angle.sin() * 3.0)
                .round()
                .clamp(0.0, size as f32 - 1.0) as u32;
            let sample_index = (y * size + x) as usize;
            let sample = gbuffer.position.pixels[sample_index].xyz();
            let covered = gbuffer.depth.depth[sample_index] < 1.0;
            expected_occlusion += crate::gpu_deferred::ao_tap_contribution(
                origin,
                normal,
                eye,
                sample,
                if covered { 1.0 } else { 0.0 },
            )
            .unwrap_or(0.0);
            // What an unguarded ring sum would have added.
            let diff = sample - origin;
            let distance = diff.length();
            if distance > 0.001 && distance < 0.6 {
                naive_occlusion += ((diff / distance).dot(&normal) - 0.1).max(0.0);
            }
        }
        let expected = (1.0 - 0.12 * expected_occlusion).clamp(0.4, 1.0);
        assert!(
            (actual - expected).abs() < 1.0e-5,
            "edge-aware AO {actual} vs GPU mirror {expected}"
        );
        assert!(
            naive_occlusion > expected_occlusion + 1.0e-4,
            "the scene must exercise rejection: naive {naive_occlusion} rejected {expected_occlusion}"
        );
    }

    /// The coverage half of the SSAO tap rejection.
    ///
    /// `GBuffer::new` leaves every uncovered texel at world position
    /// `(0, 0, 0)` with depth `1.0` and alpha `1.0`, matching the GPU's
    /// cleared buffer. A surface near the world origin therefore sees
    /// uncovered taps that sit inside the 0.6 AO radius *and* inside the depth
    /// tolerance, so only the `depth >= 1.0` coverage test rejects them. The
    /// GPU's equivalent is `sampled.a < 0.5`; without it, empty space next to
    /// near-origin geometry darkens that geometry on the CPU path only.
    #[test]
    fn ssao_rejects_uncovered_taps_near_the_world_origin() {
        let size = 16u32;
        let mut gbuffer = GBuffer::new(size, size);
        // One covered texel, a hand's width above the world origin, facing up.
        let centre_index = (8 * size + 8) as usize;
        gbuffer.position.pixels[centre_index] = Vec4::new(0.0, -0.12, 0.0, 1.0);
        gbuffer.depth.depth[centre_index] = 0.5;
        // Every ring tap keeps the uncovered default: position (0, 0, 0) and
        // depth 1.0, which is 0.12 world units from the shaded point.
        let eye = Vec3::new(0.0, 5.0, 0.0);
        let factor = ssao(&gbuffer, 8, 8, Vec3::UP, eye);
        assert_eq!(factor, 1.0, "uncovered taps must not occlude");

        // Discriminating control: without the coverage test every ring tap is
        // inside the radius and contributes `dot(up, up) - 0.1`, which would
        // saturate the clamp floor instead of leaving the surface lit.
        let centre = gbuffer.position.pixels[centre_index].xyz();
        let mut unguarded = 0.0;
        for i in 0..8 {
            let angle = i as f32 / 8.0 * std::f32::consts::TAU;
            let x = (8.0 + angle.cos() * 3.0)
                .round()
                .clamp(0.0, size as f32 - 1.0) as u32;
            let y = (8.0 + angle.sin() * 3.0)
                .round()
                .clamp(0.0, size as f32 - 1.0) as u32;
            let diff = gbuffer.position.pixels[(y * size + x) as usize].xyz() - centre;
            let distance = diff.length();
            if distance > 0.001 && distance < 0.6 {
                unguarded += ((diff / distance).dot(&Vec3::UP) - 0.1).max(0.0);
            }
        }
        assert!(
            unguarded > 0.5,
            "the fixture must put uncovered taps inside the AO radius: {unguarded}"
        );
        // The depth tolerance alone cannot reject these taps: they sit on the
        // same view ray as the centre.
        let centre_depth = (eye - centre).length();
        let view = (centre - eye) / centre_depth;
        let tap_depth = (Vec3::ZERO - eye).dot(&view);
        assert!(
            (tap_depth - centre_depth).abs() <= (centre_depth * 0.05).max(0.1),
            "coverage, not the depth tolerance, must reject the tap"
        );
    }

    // -- Fog ---------------------------------------------------------------

    #[test]
    fn fog_matches_the_gpu_formula() {
        let settings = FogSettings::new(0.05, Vec3::new(0.76, 0.80, 0.88));
        let color = Vec3::new(0.2, 0.4, 0.6);
        let distance = 12.0;
        let fog = 1.0 - (-0.05f32 * distance).exp();
        assert!((settings.amount(distance) - fog).abs() < 1.0e-6);
        let blended = settings.apply(color, distance);
        assert!((blended.x - (color.x + (settings.color.x - color.x) * fog)).abs() < 1.0e-6);
        assert!((blended.y - (color.y + (settings.color.y - color.y) * fog)).abs() < 1.0e-6);
        assert!((blended.z - (color.z + (settings.color.z - color.z) * fog)).abs() < 1.0e-6);
        // Zero density is a no-op.
        assert_eq!(FogSettings::NONE.apply(color, distance), color);
    }

    #[test]
    fn lighting_pass_applies_distance_fog() {
        let renderer = scene();
        let frame = renderer.deferred_frame();
        ShadowPass::new(256, 1).execute(&renderer);
        GeometryPass::new().execute(&renderer);
        LightingPass::new().execute(&renderer);
        let clear = frame.lighting.read().get(32, 32);

        let fog_color = Vec3::new(0.76, 0.80, 0.88);
        let density = 0.1f32;
        frame.set_fog(density, fog_color);
        assert_eq!(frame.fog(), FogSettings::new(density, fog_color));
        LightingPass::new().execute(&renderer);
        let fogged = frame.lighting.read().get(32, 32);

        // The centre pixel's distance comes from the G-buffer world position.
        let world = frame.gbuffer.read().position.get(32, 32).xyz();
        let distance = (world - Vec3::new(0.0, 0.0, 5.0)).length();
        let amount = 1.0 - (-density * distance).exp();
        let expected = Vec3::new(
            clear.x + (fog_color.x - clear.x) * amount,
            clear.y + (fog_color.y - clear.y) * amount,
            clear.z + (fog_color.z - clear.z) * amount,
        );
        assert!((fogged.x - expected.x).abs() < 1.0e-4, "{fogged:?} vs {expected:?}");
        assert!((fogged.y - expected.y).abs() < 1.0e-4, "{fogged:?} vs {expected:?}");
        assert!((fogged.z - expected.z).abs() < 1.0e-4, "{fogged:?} vs {expected:?}");

        // Uncovered pixels stay empty: fog only touches shaded fragments.
        assert_eq!(frame.lighting.read().get(0, 0).w, 0.0);

        frame.clear_fog();
        LightingPass::new().execute(&renderer);
        assert_eq!(frame.lighting.read().get(32, 32), clear);
    }

    // -- Shadow filtering --------------------------------------------------

    #[test]
    fn directional_pcf_is_fractional_with_a_1_5_texel_step() {
        let mut shadow = ShadowMap::new(9);
        shadow.light_view_proj = Mat4::identity();
        shadow.depth.fill(1.0);
        // Identity light matrix: world origin -> u = v = 0.5, depth 0.5.
        // 1.5-texel taps from 4.5 land on texels 3, 4 and 6.
        shadow.depth[4 * 9 + 3] = 0.0;
        let factor = shadow.directional_factor(Vec3::ZERO, 0.0);
        assert!((factor - 8.0 / 9.0).abs() < 1.0e-6, "fractional PCF {factor}");
        // Majority voting would have called this fully lit.
        assert!(shadow.is_lit(Vec3::ZERO, 0.0));

        // A texel the taps never visit has no effect.
        shadow.depth[4 * 9 + 3] = 1.0;
        shadow.depth[4 * 9 + 5] = 0.0;
        assert_eq!(shadow.directional_factor(Vec3::ZERO, 0.0), 1.0);
    }

    #[test]
    fn spot_and_point_pcf_require_five_of_nine_samples() {
        let mut shadow = ShadowMap::new(3);
        shadow.light_view_proj = Mat4::identity();
        // u * 3 = 1.5 at the centre, so the taps cover the whole 3x3 map.
        shadow.depth.fill(1.0);
        shadow.depth[..4].fill(0.0);
        assert!(shadow.is_lit(Vec3::ZERO, 0.0), "5 lit samples pass");

        shadow.depth.fill(0.0);
        shadow.depth[..4].fill(1.0);
        assert!(!shadow.is_lit(Vec3::ZERO, 0.0), "4 lit samples fail");
    }

    #[test]
    fn shadow_bias_is_applied_per_tap() {
        let mut shadow = ShadowMap::new(3);
        shadow.light_view_proj = Mat4::identity();
        shadow.depth.fill(0.4);
        // Centre depth is 0.5: without bias every tap is occluded...
        assert!(!shadow.is_lit(Vec3::ZERO, 0.0));
        // ...with 0.2 bias 0.3 <= 0.4 passes everywhere.
        assert!(shadow.is_lit(Vec3::ZERO, 0.2));
        assert_eq!(shadow.directional_factor(Vec3::ZERO, 0.0), 0.0);
        assert_eq!(shadow.directional_factor(Vec3::ZERO, 0.2), 1.0);
    }

    #[test]
    fn cube_pcf_samples_gl_direction_space_without_a_probe() {
        let mut cube = CubeShadowMap::new(16);
        cube.set_position(Vec3::ZERO, 0.1, 0.3);
        for face in &mut cube.faces {
            face.depth.fill(0.2);
        }
        // Diagonal taps put the old far*0.5 probe inside the near plane, so
        // project() returned None and every tap counted as lit.
        let world = Vec3::new(0.15, 0.15, 0.15);
        assert_eq!(cube_face_uv(world).0, 0, "the probe direction is +X");
        assert!(
            !cube.is_lit(world, 0.001),
            "all nine taps are occluded by the mapped depth"
        );
    }

    #[test]
    fn non_finite_material_inputs_degrade_to_neutral() {
        let mut material = Material::new("nan");
        material.set_property(
            DETAIL_ALBEDO_PROPERTY,
            MaterialProperty::Vec4(Vec4::new(f32::NAN, f32::INFINITY, 0.5, f32::NAN)),
        );
        material.set_property(
            WRINKLE_NORMAL_PROPERTY,
            MaterialProperty::Vec3(Vec3::new(f32::NAN, f32::INFINITY, 0.0)),
        );
        material.set_property(WRINKLE_STRENGTH_PROPERTY, MaterialProperty::Float(f32::NAN));
        material.roughness = f32::NAN;
        material.metallic = f32::INFINITY;
        let (albedo, normal) = gbuffer_centre(&scene_with_material(material));

        assert!(
            albedo.x.is_finite() && albedo.y.is_finite() && albedo.z.is_finite() && albedo.w.is_finite(),
            "{albedo:?}"
        );
        assert!(
            normal.x.is_finite() && normal.y.is_finite() && normal.z.is_finite() && normal.w.is_finite(),
            "{normal:?}"
        );
        // Non-finite detail channels fall back to the neutral 1, finite ones keep.
        assert!((albedo.x - 1.0).abs() < 1.0e-6, "{albedo:?}");
        assert!((albedo.z - 0.5).abs() < 1.0e-6, "{albedo:?}");
        // Non-finite roughness/metallic fall back to 0.5 / 0.0.
        assert!((albedo.w - 0.5).abs() < 1.0e-6, "{albedo:?}");
        assert!(normal.w.abs() < 1.0e-6, "{normal:?}");
        // A non-finite wrinkle (and strength) leaves the surface normal alone.
        assert!((normal.z - 1.0).abs() < 1.0e-5, "{normal:?}");
    }

    #[test]
    fn shade_pbr_handles_a_degenerate_half_vector() {
        // A back-facing normal makes the half vector (light + view) zero.
        let normal = Vec3::new(0.0, 0.0, -1.0);
        let view = Vec3::new(0.0, 0.0, 1.0);
        let light = Vec3::new(0.0, 0.0, -1.0);
        let albedo = Vec3::new(0.5, 0.4, 0.3);
        let shaded = shade_pbr(normal, view, light, albedo, 0.5, 0.0);
        assert!(
            shaded.x.is_finite() && shaded.y.is_finite() && shaded.z.is_finite(),
            "{shaded:?}"
        );
        let expected = albedo * (1.0 / std::f32::consts::PI);
        assert!((shaded - expected).length() < 1.0e-6, "{shaded:?} vs {expected:?}");
    }

    #[test]
    fn fog_settings_sanitize_non_finite_inputs() {
        assert_eq!(FogSettings::new(f32::NAN, Vec3::ONE), FogSettings::NONE);
        assert_eq!(FogSettings::new(-1.0, Vec3::ONE), FogSettings::NONE);
        assert_eq!(FogSettings::new(f32::INFINITY, Vec3::ONE).density, 0.0);

        let finite = FogSettings::new(0.5, Vec3::new(f32::NAN, 1.0, 0.0));
        assert_eq!(finite.color.x, 0.0, "non-finite color channels fall back");
        assert_eq!(finite.amount(f32::NAN), 0.0, "NaN distance is no fog");
        assert_eq!(finite.amount(f32::INFINITY), 1.0, "infinite distance saturates");

        // Public fields can still be poisoned after construction.
        let poisoned = FogSettings {
            density: f32::NAN,
            color: Vec3::new(f32::NAN, f32::NAN, f32::NAN),
        };
        assert_eq!(poisoned.amount(3.0), 0.0);
        let blended = poisoned.apply(Vec3::new(0.2, 0.4, 0.6), 3.0);
        assert!(blended.x.is_finite() && blended.y.is_finite() && blended.z.is_finite());

        let saturated = FogSettings {
            density: f32::INFINITY,
            color: Vec3::ONE,
        };
        assert_eq!(saturated.amount(0.0), 0.0, "infinite density stays neutral");
    }

    #[test]
    fn shadow_maps_clear_when_no_casting_light_owns_them() {
        let renderer = Renderer::new(RenderConfig {
            width: 64,
            height: 64,
            shadow_map_size: 256,
            ..RenderConfig::default()
        });
        renderer.add_camera(camera());
        let mesh = renderer.register_mesh(quad_mesh(1.0));
        renderer.add_object(RenderObject::new(mesh, Mat4::identity()));
        let frame = renderer.deferred_frame();
        let sun = |cast_shadows| {
            Light::new("sun", LightType::Directional)
                .with_direction(Vec3::new(0.0, 0.0, -1.0))
                .with_shadows(cast_shadows)
        };

        // A non-casting light must not trigger a full shadow render.
        renderer.add_light(sun(false));
        ShadowPass::new(256, 1).execute(&renderer);
        assert_eq!(frame.shadow.read().occluded_fraction(), 0.0);

        // Render with a caster, then turn it off: the stale map clears.
        renderer.remove_light(0);
        renderer.add_light(sun(true));
        ShadowPass::new(256, 1).execute(&renderer);
        assert!(frame.shadow.read().occluded_fraction() > 0.0);
        renderer.remove_light(0);
        renderer.add_light(sun(false));
        ShadowPass::new(256, 1).execute(&renderer);
        assert_eq!(
            frame.shadow.read().occluded_fraction(),
            0.0,
            "stale shadow depths must not survive a frame without a caster"
        );
    }

    #[test]
    fn skinned_vertices_render_in_bind_pose() {
        let mut vertex = Vertex::new(Vec3::new(1.0, 2.0, 0.5)).with_normal(Vec3::FORWARD);
        vertex.bone_weights = Vec4::new(1.0, 0.0, 0.0, 0.0);
        vertex.bone_indices = [7, 0, 0, 0];
        let projected = project_vertex(
            &vertex,
            &Mat4::identity(),
            &Mat4::identity(),
            &Mat4::identity(),
            64.0,
            64.0,
        )
        .expect("projects");
        // No bone palette is carried, so the bind-pose position is used.
        assert_eq!(projected.world, Vec3::new(1.0, 2.0, 0.5));
    }

    // -- Software skinning --------------------------------------------------

    fn exact_vec3(a: Vec3) -> [u32; 3] {
        [a.x.to_bits(), a.y.to_bits(), a.z.to_bits()]
    }

    /// The weighted palette sum is the linear blend of the per-bone results:
    /// for affine `M_i`, `Σ w_i * (M_i * v) == (Σ w_i * M_i) * v`.
    #[test]
    fn skin_vertex_matches_the_weighted_palette_sum() {
        let mut vertex = Vertex::new(Vec3::new(1.0, -2.0, 3.0)).with_normal(Vec3::UP);
        vertex.bone_weights = Vec4::new(0.5, 0.25, 0.25, 0.0);
        vertex.bone_indices = [0, 2, 1, 0];
        let palette = [
            Mat4::translation(Vec3::new(1.0, 0.0, 0.0)),
            Mat4::rotation_z(0.5),
            Mat4::translation(Vec3::new(0.0, 2.0, 0.0)) * Mat4::rotation_y(0.25),
        ];

        let skinned = skin_vertex(&vertex, &palette);

        let expected_position = palette[0].transform_point(vertex.position) * 0.5
            + palette[2].transform_point(vertex.position) * 0.25
            + palette[1].transform_point(vertex.position) * 0.25;
        let expected_normal = palette[0].transform_vector(vertex.normal) * 0.5
            + palette[2].transform_vector(vertex.normal) * 0.25
            + palette[1].transform_vector(vertex.normal) * 0.25;
        assert!(
            (skinned.position - expected_position).length() < 1.0e-5,
            "{:?} vs {expected_position:?}",
            skinned.position
        );
        assert!(
            (skinned.normal - expected_normal.normalize()).length() < 1.0e-5,
            "{:?} vs {expected_normal:?}",
            skinned.normal
        );
    }

    /// An empty or all-identity palette must return the stored attributes
    /// unchanged, including signed zeros: static objects submitted through the
    /// skinned path stay bit-identical to the unskinned one.
    #[test]
    fn identity_palette_is_bit_identical_to_the_unskinned_vertex() {
        let mut vertex = Vertex::new(Vec3::new(-0.0, 2.5, -1.25));
        vertex.normal = Vec3::new(-0.0, 1.0, 0.0);
        vertex.bone_weights = Vec4::new(0.3, 0.7, 0.0, 0.0);
        vertex.bone_indices = [3, 1, 0, 0];

        for palette in [Vec::new(), vec![Mat4::IDENTITY; 4]] {
            let skinned = skin_vertex(&vertex, &palette);
            assert_eq!(exact_vec3(skinned.position), exact_vec3(vertex.position));
            assert_eq!(exact_vec3(skinned.normal), exact_vec3(vertex.normal));
            assert_eq!(skinned, vertex);
        }
    }

    /// The documented hostile-input rule, case by case: unusable influences are
    /// ignored, and a vertex with none left keeps its bind pose.
    #[test]
    fn skin_vertex_hostile_influences_fall_back_to_the_bind_pose() {
        // `Vertex`'s `PartialEq` makes NaN weights unequal to themselves, so
        // compare the attributes bitwise.
        let assert_bind_pose = |skinned: Vertex, vertex: &Vertex| {
            assert_eq!(exact_vec3(skinned.position), exact_vec3(vertex.position));
            assert_eq!(exact_vec3(skinned.normal), exact_vec3(vertex.normal));
            assert_eq!(exact_vec3(skinned.tangent), exact_vec3(vertex.tangent));
            assert_eq!(exact_vec3(skinned.bitangent), exact_vec3(vertex.bitangent));
        };
        let mut vertex = Vertex::new(Vec3::new(1.0, 2.0, 3.0)).with_normal(Vec3::UP);
        vertex.bone_weights = Vec4::new(1.0, 0.0, 0.0, 0.0);
        vertex.bone_indices = [0, 0, 0, 0];
        let translation = Mat4::translation(Vec3::new(5.0, 0.0, 0.0));

        // Empty palette.
        assert_bind_pose(skin_vertex(&vertex, &[]), &vertex);
        // Index past the palette.
        vertex.bone_indices = [7, 0, 0, 0];
        assert_bind_pose(skin_vertex(&vertex, &[translation]), &vertex);
        // Zero, negative and non-finite weights.
        vertex.bone_indices = [0, 0, 0, 0];
        for weights in [
            Vec4::new(0.0, 0.0, 0.0, 0.0),
            Vec4::new(-1.0, -2.0, 0.0, 0.0),
            Vec4::new(f32::NAN, f32::INFINITY, f32::NEG_INFINITY, 0.0),
        ] {
            vertex.bone_weights = weights;
            assert_bind_pose(skin_vertex(&vertex, &[translation]), &vertex);
        }
        // Non-finite palette matrix: treated as missing.
        vertex.bone_weights = Vec4::new(1.0, 0.0, 0.0, 0.0);
        assert_bind_pose(
            skin_vertex(&vertex, &[Mat4 { m: [f32::NAN; 16] }]),
            &vertex,
        );
    }

    /// Unusable influences next to a valid one are dropped and the valid weight
    /// renormalises to one: the result equals the single-bone transform.
    #[test]
    fn skin_vertex_renormalises_the_usable_influences() {
        let mut vertex = Vertex::new(Vec3::new(1.0, 2.0, 3.0)).with_normal(Vec3::UP);
        vertex.bone_weights = Vec4::new(0.25, f32::NAN, 0.75, 0.0);
        vertex.bone_indices = [0, 1, 7, 0];
        let palette = [Mat4::translation(Vec3::new(2.0, 0.0, 0.0))];

        let skinned = skin_vertex(&vertex, &palette);

        let expected = palette[0].transform_point(vertex.position);
        assert!((skinned.position - expected).length() < 1.0e-6);
        assert!(skinned.normal.x.is_finite() && skinned.normal.y.is_finite());
    }

    #[test]
    fn skinned_object_world_bounds_follow_the_pose() {
        let bind = SkinnedObject::new(quad_mesh(1.0), Mat4::identity());
        assert_eq!(
            bind.world_bounds(),
            Some((Vec3::new(-1.0, -1.0, 0.0), Vec3::new(1.0, 1.0, 0.0)))
        );

        let posed = SkinnedObject::new(quad_mesh(1.0), Mat4::identity())
            .with_bone_palette(vec![Mat4::translation(Vec3::new(5.0, 0.0, 0.0))]);
        assert_eq!(
            posed.world_bounds(),
            Some((Vec3::new(4.0, -1.0, 0.0), Vec3::new(6.0, 1.0, 0.0))),
            "bounds must be recomputed from the skinned positions"
        );
    }

    /// A skinned submit reaches the G-buffer through the ordinary geometry
    /// pass, and an all-identity palette produces exactly the unskinned image.
    #[test]
    fn skinned_objects_render_through_the_geometry_pass() {
        let exact_vec4 = |v: Vec4| [v.x.to_bits(), v.y.to_bits(), v.z.to_bits(), v.w.to_bits()];
        let snapshot = |renderer: &Renderer| {
            let frame = renderer.deferred_frame();
            let gbuffer = frame.gbuffer.read();
            (
                gbuffer.albedo.pixels.iter().map(|p| exact_vec4(*p)).collect::<Vec<_>>(),
                gbuffer.normal.pixels.iter().map(|p| exact_vec4(*p)).collect::<Vec<_>>(),
                gbuffer.position.pixels.iter().map(|p| exact_vec4(*p)).collect::<Vec<_>>(),
                gbuffer.depth.depth.iter().map(|d| d.to_bits()).collect::<Vec<_>>(),
                gbuffer.occupied(),
            )
        };

        let plain = scene();
        GeometryPass::new().execute(&plain);
        let plain_image = snapshot(&plain);

        let skinned = Renderer::new(RenderConfig {
            width: 64,
            height: 64,
            shadow_map_size: 256,
            ..RenderConfig::default()
        });
        skinned.add_camera(camera());
        let frame = skinned.deferred_frame();
        frame.submit_skinned(
            SkinnedObject::new(quad_mesh(1.0), Mat4::identity())
                .with_material(Material::new("red").with_base_color(Vec4::new(1.0, 0.0, 0.0, 1.0)))
                .with_bone_palette(vec![Mat4::IDENTITY]),
        );
        assert_eq!(frame.skinned_count(), 1);
        GeometryPass::new().execute(&skinned);
        let skinned_image = snapshot(&skinned);
        assert_eq!(
            skinned_image, plain_image,
            "identity palette changed the G-buffer"
        );
        frame.clear_skinned();
        assert_eq!(frame.skinned_count(), 0);
    }

    // -- Skinned shadow casters ---------------------------------------------

    /// Quad whose four vertices are fully weighted to bone 0.
    ///
    /// The plain [`quad_mesh`] has zero weights, so no palette can move it; a
    /// pin built on it would pass whatever the shadow path does.
    fn weighted_quad(half: f32) -> Mesh {
        let mut mesh = quad_mesh(half);
        for vertex in &mut mesh.vertex_buffer.vertices {
            vertex.bone_weights = Vec4::new(1.0, 0.0, 0.0, 0.0);
            vertex.bone_indices = [0, 0, 0, 0];
        }
        mesh
    }

    /// The same geometry as a static mesh, with the palette baked into the
    /// vertices: exactly what the skinned path must reproduce.
    fn pre_skinned_mesh(mesh: &Mesh, palette: &[Mat4]) -> Mesh {
        let mut posed = mesh.clone();
        for vertex in &mut posed.vertex_buffer.vertices {
            *vertex = skin_vertex(vertex, palette);
        }
        posed
    }

    /// Every software shadow map's depth as ordered bit patterns: directional
    /// maps (one per cascade), the spot map, then the six point-cube faces.
    fn all_shadow_depths(renderer: &Renderer) -> Vec<Vec<u32>> {
        let frame = renderer.deferred_frame();
        let mut maps = Vec::new();
        {
            let shadow = frame.shadow.read();
            for map in shadow.maps() {
                maps.push(map.depth.iter().map(|d| d.to_bits()).collect());
            }
        }
        {
            let spot = frame.spot_shadow.read();
            maps.push(spot.depth.iter().map(|d| d.to_bits()).collect());
        }
        {
            let point = frame.point_shadow.read();
            for face in &point.faces {
                maps.push(face.depth.iter().map(|d| d.to_bits()).collect());
            }
        }
        maps
    }

    /// Compares two shadow snapshots, naming the first differing map and
    /// texel instead of dumping every depth of a 256x256 map.
    fn assert_shadow_depths_eq(actual: &[Vec<u32>], expected: &[Vec<u32>], what: &str) {
        assert_eq!(actual.len(), expected.len(), "{what}: map count");
        for (map, (actual, expected)) in actual.iter().zip(expected).enumerate() {
            if let Some(index) = actual
                .iter()
                .zip(expected)
                .position(|(actual, expected)| actual != expected)
            {
                panic!(
                    "{what}: map {map} texel {index} is {} instead of {}",
                    actual[index], expected[index]
                );
            }
        }
    }

    /// G-buffer depth as bit patterns.
    fn gbuffer_depths(renderer: &Renderer) -> Vec<u32> {
        renderer
            .deferred_frame()
            .gbuffer
            .read()
            .depth
            .depth
            .iter()
            .map(|d| d.to_bits())
            .collect()
    }

    /// Camera plus one casting light of every shadow-map type (directional,
    /// spot, point) and no geometry; each scene adds its own caster.
    fn shadow_light_scene() -> Renderer {
        let renderer = Renderer::new(RenderConfig {
            width: 64,
            height: 64,
            shadow_map_size: 256,
            ..RenderConfig::default()
        });
        renderer.add_camera(camera());
        renderer.add_light(
            Light::new("sun", LightType::Directional)
                .with_direction(Vec3::new(0.0, 0.0, -1.0))
                .with_shadows(true),
        );
        renderer.add_light(
            Light::new("spot", LightType::Spot)
                .with_position(Vec3::new(0.0, 0.0, 5.0))
                .with_direction(Vec3::new(0.0, 0.0, -1.0))
                .with_range(50.0)
                .with_cone_angles(30.0, 45.0)
                .with_shadows(true),
        );
        renderer.add_light(
            Light::new("point", LightType::Point)
                .with_position(Vec3::new(0.0, 0.0, 5.0))
                .with_range(50.0)
                .with_shadows(true),
        );
        renderer
    }

    /// A posed skinned caster writes the shadow of its posed geometry into
    /// every software shadow map - single-map and cascaded directional, spot,
    /// point cube - and the same frame's geometry pass draws the same pose.
    ///
    /// The control is the identical caster as a static mesh with the post-skin
    /// vertices baked in, so a bind-pose-only shadow path cannot pass: the
    /// bind-pose scene is asserted to differ from the control.
    #[test]
    fn skinned_shadow_casters_rasterise_with_the_pose() {
        // A rotation changes the silhouette (and its bounds), so even the
        // single-map directional fit, which is translation-invariant around
        // the caster, cannot hide a bind-pose rasterisation.
        let palette = vec![Mat4::rotation_z(0.5)];
        let transform = Mat4::identity();

        for cascade_count in [1u32, 2] {
            let skinned = shadow_light_scene();
            skinned.deferred_frame().submit_skinned(
                SkinnedObject::new(weighted_quad(1.0), transform)
                    .with_bone_palette(palette.clone()),
            );

            let control = shadow_light_scene();
            let mesh = control.register_mesh(pre_skinned_mesh(&weighted_quad(1.0), &palette));
            control.add_object(RenderObject::new(mesh, transform));

            // What a shadow path without bone inputs would draw.
            let bind = shadow_light_scene();
            bind.deferred_frame()
                .submit_skinned(SkinnedObject::new(weighted_quad(1.0), transform));

            for renderer in [&skinned, &control, &bind] {
                ShadowPass::new(256, cascade_count).execute(renderer);
                GeometryPass::new().execute(renderer);
            }

            let posed_shadows = all_shadow_depths(&skinned);
            assert_shadow_depths_eq(
                &posed_shadows,
                &all_shadow_depths(&control),
                &format!("posed shadow vs static post-skin control (cascades {cascade_count})"),
            );
            assert_eq!(
                gbuffer_depths(&skinned),
                gbuffer_depths(&control),
                "geometry pass and shadow pass disagree on the pose (cascades {cascade_count})"
            );
            assert!(
                posed_shadows != all_shadow_depths(&bind),
                "bind pose reproduced the posed shadow: the pin does not discriminate \
                 (cascades {cascade_count})"
            );

            // The maps are not trivially empty: every shadow type that can see
            // the caster actually received depth.
            let frame = skinned.deferred_frame();
            assert!(
                frame
                    .shadow
                    .read()
                    .maps()
                    .iter()
                    .any(|map| map.occluded_fraction() > 0.0),
                "no directional map contains the caster (cascades {cascade_count})"
            );
            assert!(
                frame.spot_shadow.read().occluded_fraction() > 0.0,
                "the spot map is empty (cascades {cascade_count})"
            );
            assert!(
                frame
                    .point_shadow
                    .read()
                    .faces
                    .iter()
                    .any(|face| face.occluded_fraction() > 0.0),
                "the point cube is empty (cascades {cascade_count})"
            );
        }
    }

    /// One [`Renderer::render`] feeds the same skinned queue to the shadow
    /// pass and the geometry pass, so both draw the current pose in the same
    /// frame - no one-frame lag between a moving caster's shadow and its image.
    #[test]
    fn skinned_shadow_and_geometry_passes_agree_in_the_same_frame() {
        let palette = vec![Mat4::rotation_z(0.5)];
        let transform = Mat4::identity();

        let skinned = shadow_light_scene();
        skinned.deferred_frame().submit_skinned(
            SkinnedObject::new(weighted_quad(1.0), transform)
                .with_bone_palette(palette.clone()),
        );
        skinned.add_render_pass(Box::new(ShadowPass::new(256, 2)));
        skinned.add_render_pass(Box::new(GeometryPass::new()));
        skinned.render();
        assert_eq!(skinned.deferred_frame().skinned_count(), 1);

        let control = shadow_light_scene();
        let mesh = control.register_mesh(pre_skinned_mesh(&weighted_quad(1.0), &palette));
        control.add_object(RenderObject::new(mesh, transform));
        control.add_render_pass(Box::new(ShadowPass::new(256, 2)));
        control.add_render_pass(Box::new(GeometryPass::new()));
        control.render();

        assert_shadow_depths_eq(
            &all_shadow_depths(&skinned),
            &all_shadow_depths(&control),
            "the shadow pass in `render()` used a different pose than the control",
        );
        assert_eq!(
            gbuffer_depths(&skinned),
            gbuffer_depths(&control),
            "the geometry pass in `render()` used a different pose than the control"
        );
    }

    /// Hostile palettes and transforms must not poison the G-buffer or the
    /// lighting target.
    #[test]
    fn hostile_skinned_inputs_do_not_poison_the_deferred_path() {
        for (palette, transform) in [
            (vec![Mat4 { m: [f32::NAN; 16] }], Mat4::identity()),
            (vec![Mat4 { m: [f32::INFINITY; 16] }], Mat4::identity()),
            (
                vec![Mat4::translation(Vec3::new(1.0, 0.0, 0.0))],
                Mat4 { m: [f32::NAN; 16] },
            ),
            (
                vec![Mat4::translation(Vec3::new(f32::INFINITY, 0.0, 0.0))],
                Mat4::identity(),
            ),
        ] {
            let renderer = scene();
            let frame = renderer.deferred_frame();
            frame.submit_skinned(
                SkinnedObject::new(quad_mesh(1.0), transform).with_bone_palette(palette),
            );
            GeometryPass::new().execute(&renderer);
            {
                let gbuffer = frame.gbuffer.read();
                for (name, target) in [
                    ("albedo", &gbuffer.albedo),
                    ("normal", &gbuffer.normal),
                    ("position", &gbuffer.position),
                ] {
                    for (index, pixel) in target.pixels.iter().enumerate() {
                        assert!(
                            pixel.x.is_finite()
                                && pixel.y.is_finite()
                                && pixel.z.is_finite()
                                && pixel.w.is_finite(),
                            "{name}[{index}] poisoned: {pixel:?}"
                        );
                    }
                }
            }
            LightingPass::new().execute(&renderer);
            for (index, pixel) in frame.lighting.read().pixels.iter().enumerate() {
                assert!(
                    pixel.x.is_finite() && pixel.y.is_finite() && pixel.z.is_finite(),
                    "lighting[{index}] poisoned: {pixel:?}"
                );
            }
        }
    }

    // -- Optimized math ----------------------------------------------------

    #[test]
    fn fifth_power_matches_powf() {
        for step in 0..=100 {
            let x = step as f32 / 100.0;
            assert!((pow5(x) - x.powf(5.0)).abs() < 1.0e-5, "x {x}");
        }
    }

    /// The pre-optimization shader formula, kept as the reference.
    fn shade_pbr_reference(
        normal: Vec3,
        view: Vec3,
        light_dir: Vec3,
        albedo: Vec3,
        roughness: f32,
        metallic: f32,
    ) -> Vec3 {
        let n_dot_l = normal.dot(&light_dir).max(0.0);
        if n_dot_l <= 0.0 {
            return Vec3::ZERO;
        }
        let n_dot_v = normal.dot(&view).max(1.0e-4);
        let half = (light_dir + view).normalize();
        let n_dot_h = normal.dot(&half).max(0.0);
        let v_dot_h = view.dot(&half).max(0.0);
        let a = (roughness * roughness).max(1.0e-4);
        let a2 = a * a;
        let denom = n_dot_h * n_dot_h * (a2 - 1.0) + 1.0;
        let distribution = a2 / (std::f32::consts::PI * denom * denom);
        let k = (roughness + 1.0) * (roughness + 1.0) / 8.0;
        let geometry =
            (n_dot_l / (n_dot_l * (1.0 - k) + k)) * (n_dot_v / (n_dot_v * (1.0 - k) + k));
        let f0 = Vec3::splat(0.04).lerp(&albedo, metallic);
        let fresnel = f0 + (Vec3::ONE - f0) * (1.0 - v_dot_h).powf(5.0);
        let specular =
            fresnel * (distribution * geometry / (4.0 * n_dot_l * n_dot_v).max(1.0e-4));
        let diffuse = albedo * ((1.0 - metallic) / std::f32::consts::PI);
        (diffuse + specular) * n_dot_l
    }

    #[test]
    fn optimized_shading_matches_the_reference_within_1e_5() {
        let directions = [
            Vec3::new(0.0, 0.0, 1.0),
            Vec3::new(0.3, 0.7, 0.2).normalize(),
            Vec3::new(-0.6, 0.1, -0.5).normalize(),
        ];
        let albedos = [
            Vec3::new(0.9, 0.1, 0.05),
            Vec3::new(0.2, 0.6, 0.3),
            Vec3::new(0.04, 0.04, 0.04),
        ];
        for normal in directions {
            for view in directions {
                for light in directions {
                    for albedo in albedos {
                        for roughness in [0.05, 0.35, 0.75, 1.0] {
                            for metallic in [0.0, 0.5, 1.0] {
                                let fast =
                                    shade_pbr(normal, view, light, albedo, roughness, metallic);
                                let reference = shade_pbr_reference(
                                    normal, view, light, albedo, roughness, metallic,
                                );
                                assert!(
                                    (fast - reference).length() < 1.0e-5,
                                    "normal {normal:?} view {view:?} light {light:?} \
                                     albedo {albedo:?} roughness {roughness} metallic {metallic}: \
                                     {fast:?} vs {reference:?}"
                                );
                            }
                        }
                    }
                }
            }
        }
    }

    // -- Cascaded directional shadows --------------------------------------

    /// Camera at (0, 0, 5) looking down -Z with a 200-unit far plane.
    fn long_range_camera() -> Camera {
        let mut camera =
            Camera::new_perspective(Vec3::new(0.0, 0.0, 5.0), 60f32.to_radians(), 0.1, 200.0);
        camera.set_viewport(Viewport::new(0, 0, 64, 64));
        camera.view_matrix = Mat4::look_at(Vec3::new(0.0, 0.0, 5.0), Vec3::ZERO, Vec3::UP);
        camera.projection_matrix = Mat4::perspective(60f32.to_radians(), 1.0, 0.1, 200.0);
        camera
    }

    /// Small near occluder plus distant fillers that inflate the single
    /// cascade's light volume.
    fn long_range_shadow_scene() -> Renderer {
        let renderer = Renderer::new(RenderConfig {
            width: 64,
            height: 64,
            shadow_map_size: 256,
            ..RenderConfig::default()
        });
        renderer.add_camera(long_range_camera());
        let occluder = renderer.register_mesh(quad_mesh(0.35));
        renderer.add_object(RenderObject::new(occluder, Mat4::identity()));
        let filler = renderer.register_mesh(quad_mesh(2.0));
        for (x, y) in [(60.0, 60.0), (-60.0, 60.0), (60.0, -60.0), (-60.0, -60.0)] {
            renderer.add_object(RenderObject::new(
                filler,
                Mat4::translation(Vec3::new(x, y, -190.0)),
            ));
        }
        renderer.add_light(
            Light::new("sun", LightType::Directional)
                .with_direction(Vec3::new(0.0, 0.0, -1.0))
                .with_color(Vec3::ONE)
                .with_intensity(1.0)
                .with_shadows(true),
        );
        renderer
    }

    /// Points just behind the near occluder, expected to be fully shadowed.
    fn receiver_points() -> Vec<Vec3> {
        let mut points = Vec::new();
        for y in [-0.2f32, 0.0, 0.2] {
            for x in [-0.2f32, 0.0, 0.2] {
                points.push(Vec3::new(x, y, -0.5));
            }
        }
        points
    }

    fn average_directional_factor(
        frame: &DeferredFrame,
        camera: &Camera,
        points: &[Vec3],
    ) -> f32 {
        let shadow = frame.shadow.read();
        points
            .iter()
            .map(|point| {
                directional_shadow_factor(&shadow, Some(camera), *point, Vec3::UP, 0.002)
            })
            .sum::<f32>()
            / points.len() as f32
    }

    #[test]
    fn cascade_count_is_bounded_and_resizes_the_maps() {
        let renderer = scene();
        let frame = renderer.deferred_frame();
        assert_eq!(frame.cascade_count(), 1);
        assert_eq!(frame.shadow.read().maps().len(), 1);

        frame.set_cascade_count(3);
        assert_eq!(frame.cascade_count(), 3);
        assert_eq!(frame.shadow.read().maps().len(), 3);

        frame.set_cascade_count(u32::MAX);
        assert_eq!(frame.cascade_count(), MAX_SHADOW_CASCADES);
        assert_eq!(
            frame.shadow.read().maps().len() as u32,
            MAX_SHADOW_CASCADES
        );

        frame.set_cascade_count(0);
        assert_eq!(frame.cascade_count(), 1, "zero falls back to the single map");
        assert_eq!(frame.shadow.read().maps().len(), 1);
    }

    #[test]
    fn cascade_selection_switches_at_split_boundaries() {
        let renderer = long_range_shadow_scene();
        let frame = renderer.deferred_frame();
        frame.set_cascade_count(4);
        let camera = renderer.get_camera(0).expect("camera");
        let cascades = frame.update_cascades(&camera, Vec3::new(0.0, 0.0, -1.0));
        assert_eq!(cascades.len(), 4);
        assert_eq!(frame.cascades().len(), 4);
        assert_eq!(frame.cascade_view_projections().len(), 4);

        assert_eq!(select_cascade(&cascades, 0.0).expect("cascade").index, 0);
        for (index, cascade) in cascades.iter().enumerate() {
            let middle = (cascade.split_near + cascade.split_far) * 0.5;
            assert_eq!(
                select_cascade(&cascades, middle).expect("cascade").index,
                index as u32
            );
            if index + 1 < cascades.len() {
                assert_eq!(
                    select_cascade(&cascades, cascade.split_far)
                        .expect("cascade")
                        .index,
                    index as u32 + 1,
                    "a distance exactly on the split belongs to the next cascade"
                );
                assert_eq!(
                    select_cascade(&cascades, cascade.split_far - 1.0e-3)
                        .expect("cascade")
                        .index,
                    index as u32,
                    "just inside the split stays in the current cascade"
                );
            }
        }
        let last = cascades.len() as u32 - 1;
        assert_eq!(
            select_cascade(&cascades, f32::MAX).expect("cascade").index,
            last
        );
        assert!(select_cascade(&[], 1.0).is_none());
    }

    #[test]
    fn sampling_uses_the_map_of_the_selected_cascade() {
        let renderer = long_range_shadow_scene();
        let frame = renderer.deferred_frame();
        frame.set_cascade_count(3);
        let camera = renderer.get_camera(0).expect("camera");
        let cascades = frame.update_cascades(&camera, Vec3::new(0.0, 0.0, -1.0));
        assert_eq!(cascades.len(), 3);

        // One receiver on the camera axis in the middle of each cascade.
        let points: Vec<Vec3> = cascades
            .iter()
            .map(|cascade| {
                let depth = (cascade.split_near + cascade.split_far) * 0.5;
                camera.position + Vec3::new(0.0, 0.0, -depth)
            })
            .collect();
        {
            let mut shadow = frame.shadow.write();
            for (map, cascade) in shadow.maps_mut().iter_mut().zip(&cascades) {
                map.light_view_proj = cascade.view_projection;
                map.depth.fill(1.0);
            }
            // Occlude only cascade 1.
            shadow.maps_mut()[1].depth.fill(0.0);
        }
        let factor = |world: Vec3| {
            let shadow = frame.shadow.read();
            directional_shadow_factor(&shadow, Some(&camera), world, Vec3::UP, 0.0)
        };
        assert!(factor(points[0]) > 0.99, "cascade 0 is untouched");
        assert_eq!(factor(points[1]), 0.0, "cascade 1 is fully occluded");
        assert!(factor(points[2]) > 0.99, "cascade 2 is untouched");

        // Move the occluder: sampling follows the selection.
        {
            let mut shadow = frame.shadow.write();
            shadow.maps_mut()[1].depth.fill(1.0);
            shadow.maps_mut()[2].depth.fill(0.0);
        }
        assert!(factor(points[0]) > 0.99);
        assert!(factor(points[1]) > 0.99);
        assert_eq!(factor(points[2]), 0.0, "cascade 2 is now occluded");
    }

    #[test]
    fn lighting_pass_samples_the_selected_cascade_map() {
        let renderer = long_range_shadow_scene();
        let frame = renderer.deferred_frame();
        frame.set_cascade_count(3);
        let camera = renderer.get_camera(0).expect("camera");
        let cascades = frame.update_cascades(&camera, Vec3::new(0.0, 0.0, -1.0));
        assert_eq!(cascades.len(), 3);
        {
            let mut shadow = frame.shadow.write();
            for (map, cascade) in shadow.maps_mut().iter_mut().zip(&cascades) {
                map.light_view_proj = cascade.view_projection;
                map.depth.fill(1.0);
            }
        }

        let point_in = |index: usize| {
            let cascade = cascades[index];
            let depth = (cascade.split_near + cascade.split_far) * 0.5;
            camera.position + Vec3::new(0.0, 0.0, -depth)
        };
        let shade = |world: Vec3| {
            {
                let mut gbuffer = frame.gbuffer.write();
                gbuffer.clear();
                let index = (32 * 64 + 32) as usize;
                gbuffer.depth.depth[index] = 0.5;
                gbuffer.position.pixels[index] = Vec4::new(world.x, world.y, world.z, 1.0);
                gbuffer.normal.pixels[index] = Vec4::new(0.0, 0.0, 1.0, 0.0);
                gbuffer.albedo.pixels[index] = Vec4::new(1.0, 1.0, 1.0, 0.5);
            }
            LightingPass::new().execute(&renderer);
            frame.lighting.read().get(32, 32).x
        };

        let (world0, world1) = (point_in(0), point_in(1));
        let lit0 = shade(world0);
        let lit1 = shade(world1);

        // Occlude only cascade 1.
        frame.shadow.write().maps_mut()[1].depth.fill(0.0);
        let dark0 = shade(world0);
        let dark1 = shade(world1);
        assert!(
            (dark0 - lit0).abs() < 1.0e-6,
            "cascade 0 must not sample map 1: {lit0} -> {dark0}"
        );
        assert!(
            lit1 - dark1 > 0.05,
            "cascade 1 must sample map 1: {lit1} -> {dark1}"
        );
    }

    #[test]
    fn empty_cascade_api_falls_back_to_the_first_map() {
        let renderer = scene();
        let frame = renderer.deferred_frame();
        {
            let mut shadow = frame.shadow.write();
            shadow.first_mut().light_view_proj = Mat4::identity();
            shadow.first_mut().depth.fill(0.0);
        }
        let shadow = frame.shadow.read();
        assert!(shadow.cascades().is_empty());
        assert_eq!(
            directional_shadow_factor(&shadow, None, Vec3::ZERO, Vec3::UP, 0.0),
            0.0
        );
        assert_eq!(shadow.directional_factor_at_depth(Vec3::ZERO, 0.0, 1.0), 0.0);
    }

    #[test]
    fn cascades_improve_shadow_quality_on_a_long_range_scene() {
        let renderer = long_range_shadow_scene();
        let camera = renderer.get_camera(0).expect("camera");
        let frame = renderer.deferred_frame();
        let receivers = receiver_points();

        frame.render_shadows(&renderer, 256);
        assert_eq!(frame.shadow.read().maps().len(), 1);
        let single = average_directional_factor(&frame, &camera, &receivers);
        assert!(
            single > 0.2,
            "the single cascade should leak on the long-range scene: {single}"
        );

        frame.set_cascade_count(4);
        frame.render_shadows(&renderer, 256);
        assert_eq!(frame.shadow.read().maps().len(), 4);
        assert_eq!(frame.shadow.read().cascades().len(), 4);
        let cascaded = average_directional_factor(&frame, &camera, &receivers);
        assert!(
            cascaded < single * 0.5,
            "cascades must tighten the near shadow: single {single} cascaded {cascaded}"
        );
        // Exact per-receiver expectations instead of a flat average budget, so a
        // regression in any single receiver fails instead of being averaged away.
        //
        // These receivers are 0.5 world units in front of the camera, below every
        // cascade split, so layer selection clamps them to cascade 0 and the
        // canonical receiver offset is one cascade-0 texel: `texel_world`
        // 0.09752 (c1 0.19137, c2 0.40325, c3 1.39360 for the same 4-cascade fit;
        // the GPU uploads these same numbers as `u_cascade_texel[layer]`). The
        // offset runs along the receiver normal (+Y, sideways to the -Z sun), so
        // the cluster's top row (y = +0.2) is pushed into the outer ring of the
        // 3x3 PCF kernel at the occluder's edge: exactly 3 of 9 taps escape, so
        // the lit fraction is exactly 1/3. That is the contract the software and
        // GPU paths now share, not an accident of the fit.
        let shadow = frame.shadow.read();
        for point in &receivers {
            let factor = directional_shadow_factor(&shadow, Some(&camera), *point, Vec3::UP, 0.002);
            if point.y <= 0.0 {
                assert!(
                    factor.abs() <= 1.0e-6,
                    "interior receiver {point:?} must stay fully shadowed: {factor}"
                );
            } else {
                assert!(
                    (factor - 1.0 / 3.0).abs() <= 1.0e-6,
                    "the top-row receiver {point:?} must sit exactly in the outer PCF ring: {factor}"
                );
            }
        }
    }

    /// One shadow map's size, depth contents and light matrix.
    type ShadowSnapshot = (u32, Vec<f32>, Mat4);
    /// Directional maps, spot map and cube faces of a frame.
    type FrameShadowSnapshot = (Vec<ShadowSnapshot>, ShadowSnapshot, Vec<ShadowSnapshot>);

    /// Sizes, depth contents and light matrices of every shadow map a frame
    /// owns, used to prove a call neither resized nor wiped them.
    fn shadow_contents(frame: &DeferredFrame) -> FrameShadowSnapshot {
        let directional = {
            let shadow = frame.shadow.read();
            shadow
                .maps()
                .iter()
                .map(|map| (map.size, map.depth.clone(), map.light_view_proj))
                .collect::<Vec<_>>()
        };
        let spot = {
            let spot = frame.spot_shadow.read();
            (spot.size, spot.depth.clone(), spot.light_view_proj)
        };
        let point = {
            let point = frame.point_shadow.read();
            point
                .faces
                .iter()
                .map(|face| (face.size, face.depth.clone(), face.light_view_proj))
                .collect::<Vec<_>>()
        };
        (directional, spot, point)
    }

    /// A direct [`DeferredFrame::render_shadows`] call cannot resize the
    /// frame: the frame's map size is authoritative, so a mismatched request
    /// is ignored and every map keeps its size and contents. A matching call
    /// still renders exactly as before.
    #[test]
    fn render_shadows_ignores_a_mismatched_size_and_keeps_the_maps() {
        let renderer = long_range_shadow_scene();
        let frame = renderer.deferred_frame();
        let size = frame.shadow.read().first().size;
        assert_eq!(size, 256);

        // Matching call: renders the caster into the frame's maps.
        frame.render_shadows(&renderer, size);
        let rendered = shadow_contents(&frame);
        assert!(
            rendered
                .0
                .iter()
                .any(|(_, depth, _)| depth.iter().any(|d| *d < 1.0)),
            "the matching call must rasterise the occluder"
        );

        // Give every map recognisable contents so a wipe or recreation of any
        // of them shows up in the comparison.
        {
            let mut shadow = frame.shadow.write();
            for (index, map) in shadow.maps_mut().iter_mut().enumerate() {
                map.depth.fill(0.25 + index as f32 * 0.1);
            }
        }
        frame.spot_shadow.write().depth.fill(0.5);
        {
            let mut point = frame.point_shadow.write();
            for face in &mut point.faces {
                face.depth.fill(0.5);
            }
        }
        let seeded = shadow_contents(&frame);

        // A mismatched request must not resize, recreate or wipe any map.
        for requested in [size * 2, size / 2, size + 1] {
            frame.render_shadows(&renderer, requested);
            assert_eq!(
                shadow_contents(&frame),
                seeded,
                "render_shadows({requested}) changed the frame's maps"
            );
        }

        // A matching call is unchanged: it re-renders the same deterministic map.
        frame.render_shadows(&renderer, size);
        assert_eq!(shadow_contents(&frame), rendered);
    }

    /// CSM-15: the map a receiver samples is the map at the *position* of the
    /// selected cascade, never the map named by `Cascade::index`.
    ///
    /// The fits stamp `index` from their loop counter, but `Cascade`'s fields
    /// are public and [`ShadowCascades::set_cascades`] accepts any list, so a
    /// published cascade can carry an index that disagrees with its position.
    /// This test publishes exactly that and gives map `position` a fully
    /// occluded depth buffer while the map named by the stale field stays lit:
    /// a sampling path that trusts the field reports `1.0` and fails here.
    #[test]
    fn sampling_follows_cascade_position_not_the_index_field() {
        let renderer = long_range_shadow_scene();
        let camera = renderer.get_camera(0).expect("camera");
        let frame = renderer.deferred_frame();
        frame.set_cascade_count(2);
        let mut cascades = frame.update_cascades(&camera, Vec3::new(0.0, 0.0, -1.0));
        assert_eq!(cascades.len(), 2);
        // Precondition: the fits themselves never publish a mismatched index.
        for (position, cascade) in cascades.iter().enumerate() {
            assert_eq!(
                cascade.index as usize, position,
                "the fit must stamp the cascade position into `index`"
            );
        }

        // `world` is 5 units in front of this camera at the origin, so its view
        // depth is exactly 5.0 and map contents decide the factor.
        let world = Vec3::ZERO;
        let view_depth = 5.0;
        let position = select_cascade_position(&cascades, view_depth).expect("a cascade");
        let stale = if position == 0 { 1 } else { 0 };
        // Publish the lie: the selected cascade now claims the other position.
        cascades[position].index = stale as u32;
        cascades[stale].index = position as u32;

        {
            let mut shadow = frame.shadow.write();
            shadow.set_cascades(cascades.clone());
            for (slot, map) in shadow.maps_mut().iter_mut().enumerate() {
                // Identity light matrix: world (0,0,0) sits at the map centre.
                map.light_view_proj = Mat4::identity();
                map.depth.fill(if slot == position { 0.0 } else { 1.0 });
            }
        }

        let shadow = frame.shadow.read();
        assert_eq!(
            select_cascade(shadow.cascades(), view_depth)
                .expect("a cascade")
                .index as usize,
            stale,
            "the stored cascade really does carry a mismatched index"
        );
        assert_eq!(
            select_cascade_position(shadow.cascades(), view_depth),
            Some(position),
            "position must come from the slice, not the field"
        );
        // Control: the map the stale field names is fully lit, so trusting the
        // field would report exactly this.
        assert_eq!(
            shadow.map(stale).directional_factor(world, 0.0),
            1.0,
            "the wrong map must be visibly different, or this test proves nothing"
        );
        // The sampling sites under test: both must read the occluded map at
        // `position`.
        assert_eq!(
            shadow.directional_factor_at_depth(world, 0.0, view_depth),
            0.0,
            "`directional_factor_at_depth` sampled the map named by the stale index"
        );
        assert_eq!(
            directional_shadow_factor(&shadow, Some(&camera), world, Vec3::UP, 0.0),
            0.0,
            "the lighting path sampled the map named by the stale index"
        );
    }

    /// CSM-16: per-cascade bounds culling must be invisible in the output and
    /// must actually reject casters — both halves are asserted, so the test
    /// cannot pass vacuously.
    #[test]
    fn per_cascade_culling_rejects_casters_and_changes_no_texel() {
        let renderer = long_range_shadow_scene();
        let camera = renderer.get_camera(0).expect("camera");
        // `Renderer::deferred_frame` hands out one cached frame, so the
        // reference is built directly to get two independent sets of maps.
        let culled = renderer.deferred_frame();
        let unculled = std::sync::Arc::new(DeferredFrame::new(64, 64, 256));
        assert!(
            !std::sync::Arc::ptr_eq(&culled, &unculled),
            "the two frames must be independent or the comparison is vacuous"
        );
        culled.set_cascade_count(4);
        unculled.set_cascade_count(4);
        let direction = Vec3::new(0.0, 0.0, -1.0);
        let cascades = culled.update_cascades(&camera, direction);
        assert_eq!(unculled.update_cascades(&camera, direction), cascades);
        assert_eq!(cascades.len(), 4);

        culled.render_cascaded_directional_shadows_with(&renderer, 256, &cascades, true);
        unculled.render_cascaded_directional_shadows_with(&renderer, 256, &cascades, false);

        // Non-vacuity: `long_range_shadow_scene` submits five casters (one near
        // occluder plus four distant fillers) four times over.
        let (tested, rejected) = culled.cascade_cull_stats();
        assert_eq!(tested, 5 * cascades.len(), "every caster must be examined");
        assert!(
            rejected >= 4,
            "culling rejected only {rejected} of {tested} casters: at least the four distant \
             fillers must miss the near cascades or the test proves nothing"
        );
        assert!(
            rejected < tested,
            "culling rejected every caster, so nothing was rasterised"
        );
        assert_eq!(
            unculled.cascade_cull_stats(),
            (0, 0),
            "the unculled reference must not count anything"
        );

        // Depth texels, bit for bit.
        {
            let culled_maps = culled.shadow.read();
            let unculled_maps = unculled.shadow.read();
            assert_eq!(culled_maps.cascades(), unculled_maps.cascades());
            let mut occluded_texels = 0usize;
            for (position, (a, b)) in culled_maps
                .maps()
                .iter()
                .zip(unculled_maps.maps())
                .enumerate()
            {
                let differing = a
                    .depth
                    .iter()
                    .zip(&b.depth)
                    .filter(|(left, right)| left.to_bits() != right.to_bits())
                    .count();
                assert_eq!(
                    differing, 0,
                    "cascade {position} differs in {differing} depth texels with culling on"
                );
                assert_eq!(
                    a.occluded_fraction(),
                    b.occluded_fraction(),
                    "cascade {position} occlusion changed"
                );
                occluded_texels += a
                    .depth
                    .iter()
                    .filter(|depth| **depth < 1.0)
                    .count();
            }
            // Not every slice of a long-range scene holds a caster, so guard the
            // whole set rather than each map: some texel must be written or the
            // comparison above is between two blank maps.
            assert!(
                occluded_texels > 0,
                "no shadow texel was written, so the comparison is vacuous"
            );
        }

        // And the rendered frame: identical geometry and lighting buffers.
        for frame in [&culled, &unculled] {
            frame.render_geometry(&renderer);
            frame.render_lighting(&renderer, false);
        }
        let culled_frame = culled.lighting.read();
        let unculled_frame = unculled.lighting.read();
        assert_eq!(culled_frame.pixels.len(), unculled_frame.pixels.len());
        let differing = culled_frame
            .pixels
            .iter()
            .zip(&unculled_frame.pixels)
            .filter(|(left, right)| {
                left.x.to_bits() != right.x.to_bits()
                    || left.y.to_bits() != right.y.to_bits()
                    || left.z.to_bits() != right.z.to_bits()
                    || left.w.to_bits() != right.w.to_bits()
            })
            .count();
        assert_eq!(
            differing, 0,
            "culled and unculled frames differ in {differing} lighting pixels"
        );
    }

    // -- Culling adoption --------------------------------------------------

    /// The geometry submission opts into view culling exactly once: the
    /// counters see each object once (not once per raster band), an object
    /// behind the camera never reaches the G-buffer, and the caller's flag is
    /// restored. Pixels are pinned against the same scene with only the
    /// visible object: the culled draws could never contribute one.
    #[test]
    fn geometry_culls_once_per_object_and_draws_only_the_visible_set() {
        let config = RenderConfig {
            width: 64,
            height: 64,
            shadow_map_size: 256,
            ..RenderConfig::default()
        };
        let scene = || {
            let renderer = Renderer::new(config.clone());
            renderer.add_camera(camera());
            let quad = renderer.register_mesh(quad_mesh(1.0));
            renderer.add_object(RenderObject::new(quad, Mat4::identity()));
            (renderer, quad)
        };

        let (renderer, quad) = scene();
        renderer.add_object(RenderObject::new(
            quad,
            Mat4::translation(Vec3::new(0.0, 0.0, 20.0)),
        ));
        renderer.add_object(RenderObject::new(
            quad,
            Mat4::translation(Vec3::new(1000.0, 0.0, 0.0)),
        ));
        let frame = renderer.deferred_frame();
        renderer.set_culling_enabled(true);
        renderer.reset_cull_stats();
        frame.render_geometry(&renderer);
        assert_eq!(
            renderer.cull_stats(),
            CullStats { tested: 3, culled: 2, visible: 1 },
            "the counters must see each object once, not once per raster band"
        );
        assert!(
            renderer.culling_enabled(),
            "the geometry bands must restore the caller's flag"
        );

        // Reference: the same camera with only the object that can contribute.
        let (reference, _) = scene();
        let reference_frame = reference.deferred_frame();
        reference_frame.render_geometry(&reference);
        let gbuffer = frame.gbuffer.read();
        let reference = reference_frame.gbuffer.read();
        assert_eq!(
            gbuffer.depth.depth, reference.depth.depth,
            "culling changed a depth pixel"
        );
        assert_eq!(
            gbuffer.albedo.pixels, reference.albedo.pixels,
            "culling changed an albedo pixel"
        );
        assert!(
            gbuffer.occupied() > 0,
            "the visible quad must cover pixels or the comparison is vacuous"
        );
    }

    /// The geometry submission is culled even when the caller did not opt into
    /// the counters, and its local mirror of the renderer's bound test is
    /// conservative on hostile input: an untrusted bound stays visible, and
    /// the G-buffer is identical with culling on (renderer test) and off
    /// (local mirror).
    #[test]
    fn geometry_culls_without_counting_and_keeps_untrusted_bounds() {
        let renderer = Renderer::new(RenderConfig {
            width: 64,
            height: 64,
            shadow_map_size: 256,
            ..RenderConfig::default()
        });
        renderer.add_camera(camera());
        let mut hostile = quad_mesh(1.0);
        hostile.bounding_sphere = (Vec3::new(f32::NAN, 0.0, 0.0), f32::NAN);
        let hostile = renderer.register_mesh(hostile);
        renderer.add_object(RenderObject::new(hostile, Mat4::identity()));
        let behind = renderer.register_mesh(quad_mesh(1.0));
        renderer.add_object(RenderObject::new(
            behind,
            Mat4::translation(Vec3::new(0.0, 0.0, 20.0)),
        ));

        let frame = renderer.deferred_frame();
        frame.render_geometry(&renderer);
        assert_eq!(
            renderer.cull_stats(),
            CullStats::default(),
            "no counter moves without the caller's opt-in"
        );
        let local = frame.gbuffer.read().depth.depth.clone();
        assert!(local.iter().any(|depth| *depth < 1.0), "the quad must shade");

        renderer.set_culling_enabled(true);
        renderer.reset_cull_stats();
        frame.render_geometry(&renderer);
        assert_eq!(
            renderer.cull_stats(),
            CullStats { tested: 2, culled: 1, visible: 1 },
            "the untrusted bound is kept, the behind object is rejected"
        );
        assert_eq!(
            frame.gbuffer.read().depth.depth,
            local,
            "the local mirror and the renderer's test must agree"
        );
    }

    /// Shadow rendering never consults the camera frustum, whatever the caller
    /// left enabled: for the single map and the cascaded path, culling on
    /// produces bit-identical maps to culling off - including the light-volume
    /// fit, so a caster behind the camera still shapes and fills the volume -
    /// and the caller's flag is restored.
    #[test]
    fn shadow_rendering_enumerates_every_caster_whatever_the_caller_set() {
        let scene = || {
            let renderer = Renderer::new(RenderConfig {
                width: 64,
                height: 64,
                shadow_map_size: 256,
                ..RenderConfig::default()
            });
            renderer.add_camera(camera());
            let quad = renderer.register_mesh(quad_mesh(0.5));
            renderer.add_object(RenderObject::new(quad, Mat4::identity()));
            renderer.add_object(RenderObject::new(
                quad,
                Mat4::translation(Vec3::new(3.0, 0.0, 20.0)),
            ));
            renderer.add_light(
                Light::new("sun", LightType::Directional)
                    .with_direction(Vec3::new(0.0, 0.0, -1.0))
                    .with_shadows(true),
            );
            renderer
        };

        for cascade_count in [1u32, 3] {
            let unculled = scene();
            let unculled_frame = unculled.deferred_frame();
            unculled_frame.set_cascade_count(cascade_count);
            unculled_frame.render_shadows(&unculled, 256);
            let expected = shadow_contents(&unculled_frame);

            let culled = scene();
            culled.set_culling_enabled(true);
            let culled_frame = culled.deferred_frame();
            culled_frame.set_cascade_count(cascade_count);
            culled_frame.render_shadows(&culled, 256);
            assert!(
                culled.culling_enabled(),
                "render_shadows must restore the caller's flag"
            );
            assert_eq!(
                shadow_contents(&culled_frame),
                expected,
                "culling changed a shadow map ({cascade_count} cascades)"
            );
            assert_eq!(
                culled_frame.cascade_cull_stats(),
                unculled_frame.cascade_cull_stats(),
                "culling skipped a caster before the per-cascade bounds test \
                 ({cascade_count} cascades)"
            );
        }

        // The behind-the-camera quad is really inside the single map's fitted
        // light volume: its centre projects to a covered texel, so the
        // equality above is not a comparison of two blank maps.
        let culled = scene();
        let culled_frame = culled.deferred_frame();
        culled_frame.render_shadows(&culled, 256);
        let shadow = culled_frame.shadow.read();
        let map = shadow.first();
        let (u, v, _) = map
            .project(Vec3::new(3.0, 0.0, 20.0))
            .expect("the behind-the-camera caster must be inside the light volume");
        let texel = map.get((u * map.size as f32) as u32, (v * map.size as f32) as u32);
        assert!(
            texel < 1.0,
            "the caster behind the camera cast no shadow: texel depth {texel}"
        );
    }

    // -- Cascade rasterisation and bias ------------------------------------
    #[test]
    fn straddling_triangle_is_clipped_not_dropped() {
        let renderer = Renderer::new(RenderConfig {
            width: 64,
            height: 64,
            shadow_map_size: 32,
            ..RenderConfig::default()
        });
        // One triangle whose vertices sit on both sides of the light's
        // near/far range while its interior crosses it.
        let mesh = renderer.register_mesh(Mesh::new("straddle").with_vertices(vec![
            Vertex::new(Vec3::new(-4.0, -4.0, 8.0)),
            Vertex::new(Vec3::new(4.0, -4.0, 8.0)),
            Vertex::new(Vec3::new(0.0, 4.0, 4.0)),
        ]));
        renderer.add_object(RenderObject::new(mesh, Mat4::identity()));
        let frame = renderer.deferred_frame();

        let light_view = Mat4::look_at(Vec3::new(0.0, 0.0, 10.0), Vec3::ZERO, Vec3::UP);
        // Valid light depth is 3..=5 world units.
        let light_projection = Mat4::orthographic(-5.0, 5.0, -5.0, 5.0, 3.0, 5.0);

        let mut clipped = ShadowMap::new(32);
        clipped.light_view_proj = light_projection * light_view;
        frame.rasterize_shadow(&renderer, &mut clipped, false);
        assert!(
            clipped.occluded_fraction() > 0.0,
            "the straddling interior must rasterise"
        );
        assert!(
            !clipped.is_lit(Vec3::new(0.0, -1.0, 5.5), 0.0),
            "a receiver behind the triangle must be shadowed"
        );

        // The pre-fix vertex-depth rejection drops the whole triangle.
        let mut dropped = ShadowMap::new(32);
        dropped.light_view_proj = light_projection * light_view;
        frame.rasterize_shadow(&renderer, &mut dropped, true);
        assert_eq!(
            dropped.occluded_fraction(),
            0.0,
            "perspective clipping still drops fully out-of-range triangles"
        );
    }

    #[test]
    fn straddling_caster_writes_every_cascade() {
        let renderer = Renderer::new(RenderConfig {
            width: 64,
            height: 64,
            shadow_map_size: 128,
            ..RenderConfig::default()
        });
        let mut camera = Camera::new_perspective(Vec3::ZERO, 60f32.to_radians(), 0.1, 30.0);
        camera.set_viewport(Viewport::new(0, 0, 64, 64));
        camera.view_matrix =
            Mat4::look_at(Vec3::ZERO, Vec3::new(0.0, 0.0, -1.0), Vec3::UP);
        camera.projection_matrix =
            Mat4::perspective(60f32.to_radians(), 1.0, 0.1, 30.0);
        renderer.add_camera(camera);

        let vertices = vec![
            Vertex::new(Vec3::new(-100.0, -100.0, 100.0)),
            Vertex::new(Vec3::new(100.0, -100.0, 100.0)),
            Vertex::new(Vec3::new(0.0, 100.0, -100.0)),
        ];
        let mesh = renderer.register_mesh(Mesh::new("straddle").with_vertices(vertices.clone()));
        renderer.add_object(RenderObject::new(mesh, Mat4::identity()));
        renderer.add_light(
            Light::new("sun", LightType::Directional)
                .with_direction(Vec3::new(0.0, 0.0, -1.0))
                .with_shadows(true),
        );

        let frame = renderer.deferred_frame();
        frame.set_cascade_count(3);
        frame.render_shadows(&renderer, 128);

        let shadow = frame.shadow.read();
        assert_eq!(shadow.maps().len(), 3);
        for (map, cascade) in shadow.maps().iter().zip(shadow.cascades()) {
            // Every vertex is outside this cascade's tight depth range...
            let depths: Vec<f32> = vertices
                .iter()
                .map(|vertex| {
                    let clip = cascade.view_projection
                        * Vec4::new(vertex.position.x, vertex.position.y, vertex.position.z, 1.0);
                    (clip.z / clip.w) * 0.5 + 0.5
                })
                .collect();
            assert!(
                depths.iter().any(|depth| !(0.0..=1.0).contains(depth)),
                "cascade {} is not a straddle: {depths:?}",
                cascade.index
            );
            // ...yet the clipped interior still wrote depth.
            assert!(
                map.occluded_fraction() > 0.0,
                "cascade {} leaked the straddling caster",
                cascade.index
            );
        }
    }

    #[test]
    fn cascade_bias_and_offset_scale_with_texel_size() {
        let renderer = long_range_shadow_scene();
        let frame = renderer.deferred_frame();
        frame.set_cascade_count(4);
        let camera = renderer.get_camera(0).expect("camera");
        let cascades = frame.update_cascades(&camera, Vec3::new(0.0, 0.0, -1.0));
        assert_eq!(cascades.len(), 4);
        let bias = 0.001f32;
        let size = frame.shadow.read().first().size;
        let mut previous = (0.0f32, 0.0f32);
        for cascade in &cascades {
            let (offset, cascade_bias) = cascade_shadow_parameters(cascade, size, bias);
            // Delegation is structural — `cascade_shadow_parameters` *is*
            // `shadow_normal_offset` plus `gpu_deferred::cascade_shadow_bias` —
            // so asserting the equality here would only restate the body. What
            // has to hold is that the pair actually moved away from the raw
            // request for a cascade whose texel covers real world distance, and
            // that it never shrinks as the cascade gets coarser.
            assert!(cascade_bias >= bias, "never weaker than the requested bias");
            if cascade.index as usize + 1 == cascades.len() {
                assert!(
                    cascade_bias > bias,
                    "the far cascade must scale the bias above the raw request: {cascade_bias} vs {bias}"
                );
            }
            assert!(
                offset >= MIN_SHADOW_NORMAL_OFFSET,
                "the offset is floored at the legacy value"
            );
            assert!(
                offset >= previous.0 && cascade_bias >= previous.1,
                "cascade {} must not shrink: {previous:?} -> {offset}, {cascade_bias}",
                cascade.index
            );
            previous = (offset, cascade_bias);
        }
        assert!(
            previous.0 > MIN_SHADOW_NORMAL_OFFSET,
            "a far cascade offsets by more than the legacy 0.02: {}",
            previous.0
        );
    }

    #[test]
    fn scaled_cascade_bias_keeps_a_grazing_receiver_lit() {
        let renderer = long_range_shadow_scene();
        let frame = renderer.deferred_frame();
        frame.set_cascade_count(4);
        let camera = renderer.get_camera(0).expect("camera");
        let cascades = frame.update_cascades(&camera, Vec3::new(0.0, 0.0, -1.0));
        let index = cascades.len() - 1;
        let cascade = cascades[index];
        let depth = (cascade.split_near + cascade.split_far) * 0.5;
        let world = camera.position + Vec3::new(0.0, 0.0, -depth);
        let bias = 0.001f32;
        let size = frame.shadow.read().first().size;
        let (_, cascade_bias) = cascade_shadow_parameters(&cascade, size, bias);
        assert!(
            cascade_bias > bias * 2.0,
            "the far cascade needs a meaningful bias: {cascade_bias}"
        );

        // A receiver this close to the stored surface is lit with the
        // per-cascade bias and shadowed by the flat requested bias.
        let gap = cascade_bias * 0.9;
        assert!(gap > bias, "the scaled bias must cover more than {bias}");
        {
            let mut shadow = frame.shadow.write();
            let map = &mut shadow.maps_mut()[index];
            map.light_view_proj = cascade.view_projection;
            let (_, _, receiver_depth) = map.project(world).expect("receiver projects");
            map.depth.fill(receiver_depth - gap);
        }
        let shadow = frame.shadow.read();
        assert_eq!(
            shadow.directional_factor_at_depth(world, bias, depth),
            0.0,
            "the base bias treats the receiver as shadowed"
        );
        assert!(
            directional_shadow_factor(&shadow, Some(&camera), world, Vec3::UP, bias) > 0.5,
            "the per-cascade bias must keep it lit"
        );
    }

    #[test]
    fn cascade_config_controls_the_software_fit() {
        let renderer = long_range_shadow_scene();
        let frame = renderer.deferred_frame();
        let camera = renderer.get_camera(0).expect("camera");
        frame.set_cascade_count(3);
        let default = frame.update_cascades(&camera, Vec3::new(0.0, 0.0, -1.0));
        frame.set_cascade_config(CascadeConfig {
            cascade_count: 3,
            split_lambda: 0.0,
            shadow_map_size: 256,
            depth_padding: 1.0,
            stabilize: true,
        });
        let uniform = frame.update_cascades(&camera, Vec3::new(0.0, 0.0, -1.0));
        assert_eq!(default.len(), 3);
        assert_eq!(uniform.len(), 3);
        // lambda = 0 is the uniform scheme: the first split sits at
        // near + (far - near) / 3.
        let expected = 0.1 + (200.0 - 0.1) / 3.0;
        assert!(
            (uniform[0].split_far - expected).abs() < 0.1,
            "uniform split {} vs {expected}",
            uniform[0].split_far
        );
        assert!(
            uniform[0].split_far > default[0].split_far + 1.0,
            "the configured lambda must change the fit: {} vs {}",
            uniform[0].split_far,
            default[0].split_far
        );
    }

    // ---- Shared-edge ownership (OpenGL top-left rule) ----------------------


    fn projected(sx: f32, sy: f32, normal: Vec3) -> Projected {
        Projected {
            screen: Vec3::new(sx, sy, 0.5),
            inv_w: 1.0,
            world: Vec3::new(sx, sy, 0.0),
            normal,
            tangent: Vec3::RIGHT,
            bitangent: Vec3::UP,
            uv: Vec2::ZERO,
            color: Vec4::ONE,
        }
    }

    /// Replays the geometry pass's depth-tested G-buffer write for a list of
    /// triangles and returns the winning normal per pixel.
    fn rasterize_normals(triangles: &[[Projected; 3]], width: usize, height: usize) -> Vec<Vec3> {
        let mut normals = vec![Vec3::ZERO; width * height];
        let mut depth = vec![1.0f32; width * height];
        for triangle in triangles {
            raster_triangle(
                width,
                height,
                0..height,
                &triangle[0],
                &triangle[1],
                &triangle[2],
                |frag| {
                    let index = frag.y as usize * width + frag.x as usize;
                    // Same test as `render_geometry`: first fragment wins ties.
                    if frag.depth >= depth[index] {
                        return;
                    }
                    depth[index] = frag.depth;
                    normals[index] = frag.normal;
                },
            );
        }
        normals
    }

    #[test]
    fn shared_edge_pixels_are_owned_by_exactly_one_triangle() {
        let (width, height) = (8usize, 8usize);
        let up = Vec3::UP;
        let right = Vec3::RIGHT;

        // Square (0,0)-(8,8) split along the main diagonal. In screen space
        // (y down, positive area after normalisation) the top-right triangle's
        // diagonal edge runs (8,8)->(0,0): dy < 0, a left edge, which OpenGL
        // owns. The bottom-left triangle's diagonal edge runs (0,0)->(8,8):
        // neither top nor left, so it must reject the shared pixels.
        let top_right = [projected(0.0, 0.0, up), projected(8.0, 0.0, up), projected(8.0, 8.0, up)];
        let bottom_left =
            [projected(0.0, 0.0, right), projected(8.0, 8.0, right), projected(0.0, 8.0, right)];

        for triangles in [[top_right, bottom_left], [bottom_left, top_right]] {
            let normals = rasterize_normals(&triangles, width, height);
            for i in 0..8 {
                let normal = normals[i * width + i];
                assert!(
                    (normal - up).length() < 1.0e-3,
                    "diagonal pixel ({i},{i}) must belong to the top-right (left-edge \
                     owning) triangle, got {normal:?}"
                );
            }
        }

        // Per-triangle coverage is a partition of the square: no pixel is
        // covered twice and none is missed.
        let covered = |normals: &[Vec3], x: usize, y: usize| normals[y * width + x] != Vec3::ZERO;
        let top_only = rasterize_normals(&[top_right], width, height);
        let bottom_only = rasterize_normals(&[bottom_left], width, height);
        for y in 0..height {
            for x in 0..width {
                assert!(
                    covered(&top_only, x, y) ^ covered(&bottom_only, x, y),
                    "pixel ({x},{y}) must be covered by exactly one triangle"
                );
            }
        }

        // Horizontal shared edge at y = 4.5: the below triangle's edge runs
        // (0,4.5)->(8,4.5), dx > 0 with dy == 0, i.e. a top edge, so it owns
        // the row; the above triangle's edge runs the other way (not owned).
        let above = [projected(0.0, 0.0, up), projected(8.0, 4.5, up), projected(0.0, 4.5, up)];
        let below = [projected(0.0, 4.5, right), projected(8.0, 4.5, right), projected(0.0, 8.0, right)];
        for triangles in [[above, below], [below, above]] {
            let normals = rasterize_normals(&triangles, width, height);
            for x in 0..8 {
                let normal = normals[4 * width + x];
                assert!(
                    (normal - right).length() < 1.0e-3,
                    "pixel ({x},4) on the shared horizontal edge must belong to the below \
                     (top-edge owning) triangle, got {normal:?}"
                );
            }
        }
    }

    /// Rasterises two triangles sharing the edge A-B (one per side) separately
    /// and reports whether each covers the pixel centre at `p`. The shared edge
    /// is directed A->B in the first triangle and B->A in the second, so the
    /// OpenGL top-left owner is the B->A one when A->B runs down (`dy > 0`)
    /// and the A->B one otherwise.
    fn shared_edge_normals(
        a: (f32, f32),
        b: (f32, f32),
        p: (f32, f32),
        size: usize,
    ) -> (bool, bool) {
        let m = ((a.0 + b.0) * 0.5, (a.1 + b.1) * 0.5);
        let (nx, ny) = (a.1 - b.1, b.0 - a.0);
        let len = (nx * nx + ny * ny).sqrt();
        let (nx, ny) = (nx / len * 20.0, ny / len * 20.0);
        let c = (m.0 + nx, m.1 + ny);
        let d = (m.0 - nx, m.1 - ny);

        // A->B keeps a positive area in the first triangle, B->A in the second.
        let first = [
            projected(a.0, a.1, Vec3::UP),
            projected(b.0, b.1, Vec3::UP),
            projected(c.0, c.1, Vec3::UP),
        ];
        let second = [
            projected(b.0, b.1, Vec3::RIGHT),
            projected(a.0, a.1, Vec3::RIGHT),
            projected(d.0, d.1, Vec3::RIGHT),
        ];
        let (px, py) = (p.0 as usize, p.1 as usize);
        let covered = |normals: &[Vec3]| normals[py * size + px] != Vec3::ZERO;
        (
            covered(&rasterize_normals(&[first], size, size)),
            covered(&rasterize_normals(&[second], size, size)),
        )
    }

    #[test]
    fn shared_edge_at_large_coordinates_is_owned_by_exactly_one_triangle() {
        // Wave-10 counterexample coordinates: A=(582.544,443.643),
        // B=(856.656,782.699), P=(780.5,688.5) at ~1024 scale. The f32
        // cancellation in the edge function is far larger than an absolute
        // 1e-5 epsilon, so the tolerance band must scale with the products.
        let (first, second) = shared_edge_normals(
            (582.544, 443.643),
            (856.656, 782.699),
            (780.5, 688.5),
            1024,
        );
        assert!(
            first ^ second,
            "shared-edge pixel must be covered by exactly one triangle \
             (A->B: {first}, B->A: {second})"
        );
    }

    #[test]
    fn tiny_edge_values_at_large_coordinates_cover_the_shared_pixel() {
        // Wave-6 F2 counterexample: A=(422.00635,1191.2214),
        // B=(1135.2972,27.283276), P=(778.5,609.5). The owner edge evaluates to
        // -0.03125 and the non-owner to 0.0, so an absolute 1e-5 band rejects
        // from BOTH sides (a crack); the scaled tolerance must let the owner in.
        let (first, second) = shared_edge_normals(
            (422.00635, 1191.2214),
            (1135.2972, 27.283276),
            (778.5, 609.5),
            1200,
        );
        // A->B runs up (dy < 0): the top-left owner.
        assert!(first, "the top-left owner must cover the shared-edge pixel");
        assert!(!second, "the non-owner must not cover the shared-edge pixel");
    }

    /// Replays the shadow-depth pass for a list of `(positions, vertex depths)`
    /// triangles and returns the resulting depth buffer (min-wins, exactly
    /// like [`raster_depth_triangle`]).
    fn rasterize_depth(triangles: &[([Vec3; 3], [f32; 3])], size: usize) -> Vec<f32> {
        let mut depth = vec![1.0f32; size * size];
        for (positions, depths) in triangles {
            raster_depth_triangle(
                &mut depth,
                size,
                0,
                positions[0],
                positions[1],
                positions[2],
                *depths,
            );
        }
        depth
    }

    #[test]
    fn shared_shadow_edge_is_written_by_exactly_one_triangle() {
        let size = 8usize;
        // Square (0,0)-(8,8) split along the main diagonal: the top-right
        // triangle owns the diagonal (left edge), the bottom-left one does
        // not (see `shared_edge_pixels_are_owned_by_exactly_one_triangle`).
        let top_right = [
            Vec3::new(0.0, 0.0, 0.0),
            Vec3::new(8.0, 0.0, 0.0),
            Vec3::new(8.0, 8.0, 0.0),
        ];
        let bottom_left = [
            Vec3::new(0.0, 0.0, 0.0),
            Vec3::new(8.0, 8.0, 0.0),
            Vec3::new(0.0, 8.0, 0.0),
        ];
        // The owner writes the *larger* depth: if both triangles wrote the
        // shared texel, min-wins would leave the non-owner's smaller value.
        let owner_depth = [0.8f32; 3];
        let nonowner_depth = [0.2f32; 3];
        let assert_owner_depth = |depth: &[f32], index: usize, what: &str| {
            assert!(
                (depth[index] - 0.8).abs() < 1.0e-4,
                "{what} must hold exactly the owner's depth, got {}",
                depth[index]
            );
        };

        for order in [
            [(top_right, owner_depth), (bottom_left, nonowner_depth)],
            [(bottom_left, nonowner_depth), (top_right, owner_depth)],
        ] {
            let depth = rasterize_depth(&order, size);
            for i in 0..size {
                assert_owner_depth(&depth, i * size + i, &format!("diagonal texel ({i},{i})"));
            }
        }

        // Horizontal shared edge at y = 4.5: the below triangle owns it as a
        // top edge, so only its depth survives, in either draw order.
        let above = [
            Vec3::new(0.0, 0.0, 0.0),
            Vec3::new(8.0, 4.5, 0.0),
            Vec3::new(0.0, 4.5, 0.0),
        ];
        let below = [
            Vec3::new(0.0, 4.5, 0.0),
            Vec3::new(8.0, 4.5, 0.0),
            Vec3::new(0.0, 8.0, 0.0),
        ];
        for order in [
            [(above, nonowner_depth), (below, owner_depth)],
            [(below, owner_depth), (above, nonowner_depth)],
        ] {
            let depth = rasterize_depth(&order, size);
            for x in 0..size {
                assert_owner_depth(&depth, 4 * size + x, &format!("horizontal-edge texel ({x},4)"));
            }
        }
    }

    #[test]
    fn shared_shadow_edge_at_large_coordinates_is_written_by_exactly_one_triangle() {
        // Wave-10 counterexample coordinates: A=(582.544,443.643),
        // B=(856.656,782.699), P=(780.5,688.5). At shadow-map coordinates the
        // f32 cancellation dwarfs an absolute epsilon, so the tolerance band
        // must scale with the edge-function products or a texel can be left
        // unwritten from both sides (a one-texel light-leak pinhole).
        let size = 1024usize;
        let a = Vec3::new(582.544, 443.643, 0.0);
        let b = Vec3::new(856.656, 782.699, 0.0);
        let m = (a + b) * 0.5;
        let n = Vec3::new(a.y - b.y, b.x - a.x, 0.0).normalize() * 20.0;
        let c = m + n;
        let d = m - n;

        let depth_value = [0.5f32; 3];
        let first = ([a, b, c], depth_value);
        let second = ([b, a, d], depth_value);

        let (px, py) = (780usize, 688usize);
        let index = py * size + px;
        let wrote = |tri| rasterize_depth(&[tri], size)[index] < 1.0;
        assert!(
            wrote(first) ^ wrote(second),
            "shared-edge texel ({px},{py}) must be written by exactly one triangle \
             (A->B: {}, B->A: {})",
            wrote(first),
            wrote(second)
        );
    }

    #[test]
    fn tiny_shadow_edge_values_at_large_coordinates_write_the_owner_texel() {
        // Wave-6 F2 counterexample: A=(422.00635,1191.2214),
        // B=(1135.2972,27.283276), P=(778.5,609.5). The owner edge evaluates to
        // -0.03125 and the non-owner to 0.0, so an absolute 1e-5 band rejects
        // from BOTH sides and leaves the cleared far depth (light leak); the
        // scaled tolerance must let the owner write.
        let size = 1200usize;
        let a = Vec3::new(422.00635, 1191.2214, 0.0);
        let b = Vec3::new(1135.2972, 27.283276, 0.0);
        let m = (a + b) * 0.5;
        let n = Vec3::new(a.y - b.y, b.x - a.x, 0.0).normalize() * 20.0;
        let c = m + n;
        let d = m - n;

        // The owner writes the larger depth, so min-wins exposes any
        // non-owner write at the shared texel.
        let owner_depth = [0.8f32; 3];
        let nonowner_depth = [0.2f32; 3];
        let first = ([a, b, c], owner_depth); // A->B runs up (dy < 0): owner
        let second = ([b, a, d], nonowner_depth);

        let (px, py) = (778usize, 609usize);
        let index = py * size + px;
        for order in [[first, second], [second, first]] {
            let depth = rasterize_depth(&order, size);
            assert!(
                (depth[index] - 0.8).abs() < 1.0e-4,
                "shared-edge texel ({px},{py}) must hold exactly the owner's depth, got {}",
                depth[index]
            );
        }
    }

    // ---- Canonical shared-edge evaluation (watertight triangulations) ------

    /// Rasterises one triangle into a per-pixel coverage mask through the
    /// real deferred G-buffer path.
    fn rasterize_coverage(triangle: [Projected; 3], width: usize, height: usize) -> Vec<bool> {
        rasterize_normals(&[triangle], width, height)
            .into_iter()
            .map(|normal| normal != Vec3::ZERO)
            .collect()
    }

    /// Per-pixel coverage of one triangle under the pre-canonical rule: every
    /// edge is evaluated from this triangle's own origin, so the two
    /// triangles sharing an edge do not hold exact negations of its value.
    fn legacy_coverage(triangle: [Projected; 3], width: usize, height: usize) -> Vec<bool> {
        let area = edge(
            triangle[0].screen.x,
            triangle[0].screen.y,
            triangle[1].screen.x,
            triangle[1].screen.y,
            triangle[2].screen.x,
            triangle[2].screen.y,
        );
        if area.abs() < 1.0e-6 {
            return vec![false; width * height];
        }
        let (a, b, c) = if area < 0.0 {
            (triangle[0], triangle[2], triangle[1])
        } else {
            (triangle[0], triangle[1], triangle[2])
        };
        let top_left0 = is_top_left_edge(c.screen.x - b.screen.x, c.screen.y - b.screen.y);
        let top_left1 = is_top_left_edge(a.screen.x - c.screen.x, a.screen.y - c.screen.y);
        let top_left2 = is_top_left_edge(b.screen.x - a.screen.x, b.screen.y - a.screen.y);
        let mut covered = vec![false; width * height];
        for y in 0..height {
            for x in 0..width {
                let px = x as f32 + 0.5;
                let py = y as f32 + 0.5;
                let (w0, e0) =
                    edge_with_epsilon(b.screen.x, b.screen.y, c.screen.x, c.screen.y, px, py);
                let (w1, e1) =
                    edge_with_epsilon(c.screen.x, c.screen.y, a.screen.x, a.screen.y, px, py);
                let (w2, e2) =
                    edge_with_epsilon(a.screen.x, a.screen.y, b.screen.x, b.screen.y, px, py);
                covered[y * width + x] = edge_covers(w0, e0, top_left0)
                    && edge_covers(w1, e1, top_left1)
                    && edge_covers(w2, e2, top_left2);
            }
        }
        covered
    }

    /// The deferred analogue of the reported G-buffer quad-diagonal case: at
    /// 64x64 with fov 60, a centred quad of size 2 at z = 2 (camera at
    /// (0, 0, -1)) split along the anti-diagonal `[0, 1, 3], [0, 3, 2]` leaves
    /// a pixel on the shared diagonal covered by neither triangle under the
    /// pre-canonical rule, because each triangle evaluates the shared edge
    /// from its own origin and both rounded values land inside the tolerance
    /// band on the rejecting side.
    #[test]
    fn deferred_quad_diagonal_pixel_is_covered_by_exactly_one_triangle() {
        const SIZE: usize = 64;
        const PIXEL: (usize, usize) = (14, 49);

        let proj = Mat4::perspective(60.0f32.to_radians(), 1.0, 0.1, 100.0);
        let view = Mat4::look_at(Vec3::new(0.0, 0.0, -1.0), Vec3::ZERO, Vec3::UP);
        let mvp = proj * view;
        let corners = [
            Vec3::new(-1.0, -1.0, 2.0),
            Vec3::new(1.0, -1.0, 2.0),
            Vec3::new(-1.0, 1.0, 2.0),
            Vec3::new(1.0, 1.0, 2.0),
        ];
        let vertices = corners.map(|position| {
            project_vertex(
                &Vertex::new(position).with_normal(Vec3::FORWARD),
                &mvp,
                &Mat4::identity(),
                &Mat4::identity(),
                SIZE as f32,
                SIZE as f32,
            )
            .expect("quad corner projects")
        });

        let triangles = [[0usize, 1, 3], [0, 3, 2]];
        let mut canonical = [false; 2];
        let mut legacy = [false; 2];
        for (index, triangle) in triangles.into_iter().enumerate() {
            let triangle = [
                vertices[triangle[0]],
                vertices[triangle[1]],
                vertices[triangle[2]],
            ];
            canonical[index] = rasterize_coverage(triangle, SIZE, SIZE)[PIXEL.1 * SIZE + PIXEL.0];
            legacy[index] = legacy_coverage(triangle, SIZE, SIZE)[PIXEL.1 * SIZE + PIXEL.0];
        }

        // The shared diagonal 0-3 evaluated in its canonical direction is
        // bit-identical from either traversal: same origin, same deltas.
        let (px, py) = (PIXEL.0 as f32 + 0.5, PIXEL.1 as f32 + 0.5);
        let forward = canonical_edge(vertices[0].screen, vertices[3].screen);
        let reverse = canonical_edge(vertices[3].screen, vertices[0].screen);
        assert_eq!(forward.ox.to_bits(), reverse.ox.to_bits());
        assert_eq!(forward.oy.to_bits(), reverse.oy.to_bits());
        assert_eq!(forward.dx.to_bits(), reverse.dx.to_bits());
        assert_eq!(forward.dy.to_bits(), reverse.dy.to_bits());
        assert_eq!(forward.owns, !reverse.owns);
        let (w, eps) = canonical_edge_value(forward, px, py);
        let (w_reverse, eps_reverse) = canonical_edge_value(reverse, px, py);
        assert_eq!(w.to_bits(), w_reverse.to_bits());
        assert_eq!(eps.to_bits(), eps_reverse.to_bits());

        assert!(
            canonical[0] ^ canonical[1],
            "pixel {PIXEL:?} must be covered by exactly one triangle \
             (first: {}, second: {})",
            canonical[0],
            canonical[1]
        );
        assert_eq!(
            legacy,
            [false, false],
            "the pre-canonical rule was expected to reject pixel {PIXEL:?} from both triangles"
        );

        // The shadow-depth rasterizer shares the same coverage rule.
        let positions = |triangle: [usize; 3]| {
            triangle.map(|index| Vec3::new(vertices[index].screen.x, vertices[index].screen.y, 0.0))
        };
        let wrote = |triangle: [usize; 3]| {
            rasterize_depth(&[(positions(triangle), [0.5f32; 3])], SIZE)[PIXEL.1 * SIZE + PIXEL.0]
                < 1.0
        };
        assert!(
            wrote(triangles[0]) ^ wrote(triangles[1]),
            "the shadow-depth texel {PIXEL:?} must be written by exactly one triangle"
        );
    }

    /// Pixels whose centre lies at least `margin` pixels inside the projected
    /// quad; `screen` is indexed by corner and the perimeter order is
    /// `0, 1, 3, 2`.
    fn quad_interior(
        width: usize,
        height: usize,
        screen: [(f32, f32); 4],
        margin: f32,
    ) -> Vec<bool> {
        const PERIMETER: [usize; 4] = [0, 1, 3, 2];
        let mut area = 0.0f64;
        for k in 0..4 {
            let (x0, y0) = screen[PERIMETER[k]];
            let (x1, y1) = screen[PERIMETER[(k + 1) % 4]];
            area += x0 as f64 * y1 as f64 - x1 as f64 * y0 as f64;
        }
        let sign = if area >= 0.0 { 1.0f32 } else { -1.0 };
        let mut interior = vec![false; width * height];
        for y in 0..height {
            for x in 0..width {
                let (px, py) = (x as f32 + 0.5, y as f32 + 0.5);
                let mut inside = true;
                for k in 0..4 {
                    let (x0, y0) = screen[PERIMETER[k]];
                    let (x1, y1) = screen[PERIMETER[(k + 1) % 4]];
                    let (ex, ey) = (x1 - x0, y1 - y0);
                    let len = (ex * ex + ey * ey).sqrt();
                    if len == 0.0 {
                        inside = false;
                        break;
                    }
                    let distance = sign * (ex * (py - y0) - ey * (px - x0)) / len;
                    if distance < margin {
                        inside = false;
                        break;
                    }
                }
                interior[y * width + x] = inside;
            }
        }
        interior
    }

    /// Sweeps quads over viewports, centres, side lengths, rotations and both
    /// triangulations, rasterising each triangle separately through the real
    /// deferred G-buffer path: every pixel with its centre clearly inside the
    /// quad is covered exactly once and no pixel is ever covered twice.
    ///
    /// The same sweep replayed with the pre-canonical rule is the mutation
    /// control: it must be caught with cracks or double coverage, proving the
    /// sweep discriminates the rule and not the drawing path.
    #[test]
    fn deferred_quad_sweep_has_no_cracks_or_double_coverage() {
        const TRIANGULATIONS: [[[usize; 3]; 2]; 2] =
            [[[0, 1, 3], [0, 3, 2]], [[0, 1, 2], [2, 1, 3]]];
        let mut bad = 0usize;
        let mut legacy_bad = 0usize;
        let mut interior_total = 0usize;
        for &(width, height, cx, cy) in &[
            (32usize, 32usize, 16.0f32, 16.0f32),
            (37, 53, 13.3, 20.7),
            (64, 64, 32.0, 32.0),
            (256, 256, 130.7, 90.3),
        ] {
            for &half in &[0.3f32, 1.0, 2.5, 10.7] {
                for &angle in &[0.0f32, 0.5, 1.1, 2.3] {
                    let (sin, cos) = angle.sin_cos();
                    let corner = |x: f32, y: f32| (cx + x * cos - y * sin, cy + x * sin + y * cos);
                    let screen = [
                        corner(-half, -half),
                        corner(half, -half),
                        corner(-half, half),
                        corner(half, half),
                    ];
                    let vertices = screen.map(|(x, y)| projected(x, y, Vec3::UP));
                    let interior = quad_interior(width, height, screen, 1.0);
                    for triangles in TRIANGULATIONS {
                        let mut coverage = vec![0u8; width * height];
                        let mut legacy = vec![0u8; width * height];
                        for triangle in triangles {
                            let triangle = [
                                vertices[triangle[0]],
                                vertices[triangle[1]],
                                vertices[triangle[2]],
                            ];
                            let canonical = rasterize_coverage(triangle, width, height);
                            let old = legacy_coverage(triangle, width, height);
                            for (index, (&canonical, &old)) in
                                canonical.iter().zip(&old).enumerate()
                            {
                                coverage[index] += u8::from(canonical);
                                legacy[index] += u8::from(old);
                            }
                        }
                        for (index, (&count, &old)) in coverage.iter().zip(&legacy).enumerate() {
                            if count > 1 {
                                bad += 1;
                            }
                            if old > 1 {
                                legacy_bad += 1;
                            }
                            if interior[index] {
                                interior_total += 1;
                                if count != 1 {
                                    bad += 1;
                                }
                                if old != 1 {
                                    legacy_bad += 1;
                                }
                            }
                        }
                    }
                }
            }
        }
        assert_eq!(bad, 0, "{bad} pixels were cracked or double-covered");
        assert!(
            interior_total > 10_000,
            "the sweep checked only {interior_total} interior pixels"
        );
        assert!(
            legacy_bad > 0,
            "the sweep did not detect the pre-canonical shared-edge rule"
        );
    }

    // ---- Particle pass -----------------------------------------------------

    fn particle_instance(position: Vec3, size: f32, color: Vec4) -> ParticleInstance {
        ParticleInstance {
            position,
            uv: Vec2::ZERO,
            color,
            size,
        }
    }

    /// Pixel-centre bounds of an instance's expanded quad in the 64x64 target.
    ///
    /// Computed from the projected corners with the plain NDC-to-screen
    /// formula, independently of the rasteriser: the quad is planar and
    /// axis-aligned for this camera, so its projection is an exact screen
    /// rectangle.
    fn instance_bounds(instance: &ParticleInstance, camera: &Camera) -> (f32, f32, f32, f32) {
        let (right, up) = camera_billboard_basis(camera);
        let view_proj = camera.projection_matrix * camera.view_matrix;
        let mut min = Vec2::new(f32::INFINITY, f32::INFINITY);
        let mut max = Vec2::new(f32::NEG_INFINITY, f32::NEG_INFINITY);
        for corner in instance.expand(right, up) {
            let clip =
                view_proj * Vec4::new(corner.position.x, corner.position.y, corner.position.z, 1.0);
            let inverse = 1.0 / clip.w;
            let screen = Vec2::new(
                (clip.x * inverse + 1.0) * 0.5 * 64.0,
                (1.0 - clip.y * inverse) * 0.5 * 64.0,
            );
            min = Vec2::new(min.x.min(screen.x), min.y.min(screen.y));
            max = Vec2::new(max.x.max(screen.x), max.y.max(screen.y));
        }
        (min.x, min.y, max.x, max.y)
    }

    fn bounds_cover(bounds: (f32, f32, f32, f32), x: u32, y: u32) -> bool {
        let (px, py) = (x as f32 + 0.5, y as f32 + 0.5);
        px >= bounds.0 && px <= bounds.2 && py >= bounds.1 && py <= bounds.3
    }

    /// The deferred particle pass composites submitted instances with the
    /// right colours and the right back-to-front order.
    #[test]
    fn particle_instances_composite_into_the_target_sorted_back_to_front() {
        let renderer = Renderer::new(RenderConfig {
            width: 64,
            height: 64,
            shadow_map_size: 128,
            ..RenderConfig::default()
        });
        renderer.add_camera(camera());
        let frame = renderer.deferred_frame();

        // Same centre line, different depth: the near quad is smaller on
        // screen, the far one larger, so the visible image is the far colour in
        // a ring and the near colour inside it. The x offset keeps every quad
        // diagonal off exact pixel centres (a shared-edge tolerance edge of the
        // rasterizer, unrelated to the particle pass).
        let near = particle_instance(
            Vec3::new(0.37, 0.0, 2.0),
            2.0,
            Vec4::new(0.0, 0.0, 1.0, 1.0),
        );
        let far = particle_instance(
            Vec3::new(0.37, 0.0, 0.0),
            4.0,
            Vec4::new(1.0, 0.0, 0.0, 1.0),
        );

        // Submitted front-to-back on purpose: the pass owns the sort.
        frame.submit_particles(&[near, far]);
        assert_eq!(frame.queued_particles(), 2);
        let blended = frame.render_particles(&renderer);

        let camera = renderer.get_camera(0).unwrap();
        let near_bounds = instance_bounds(&near, &camera);
        let far_bounds = instance_bounds(&far, &camera);
        let mut expected = 0usize;
        let lighting = frame.lighting.read();
        for y in 0..64 {
            for x in 0..64 {
                let in_near = bounds_cover(near_bounds, x, y);
                let in_far = bounds_cover(far_bounds, x, y);
                expected += usize::from(in_near) + usize::from(in_far);
                let pixel = lighting.get(x, y);
                if in_near {
                    assert_eq!(
                        pixel, near.color,
                        "the nearer particle must win the overlap at ({x}, {y}): {pixel:?}"
                    );
                } else if in_far {
                    assert_eq!(
                        pixel, far.color,
                        "the farther particle must show outside the near one at ({x}, {y}): {pixel:?}"
                    );
                } else {
                    assert_eq!(
                        pixel,
                        Vec4::ZERO,
                        "nothing outside the two quads at ({x}, {y}): {pixel:?}"
                    );
                }
            }
        }
        assert!(expected > 0);
        assert_eq!(
            blended, expected,
            "every covered pixel blends once per covering particle"
        );

        // Mutation control: the same rasteriser driven in submission order
        // (near first, far second) paints the far colour over the overlap.
        // The colour assertions above therefore fail if the sort is removed.
        let depth = frame.gbuffer.read().depth.depth.clone();
        let basis = camera_billboard_basis(&camera);
        let view_proj = camera.projection_matrix * camera.view_matrix;
        let mut unsorted = vec![Vec4::ZERO; 64 * 64];
        let control = composite_particle_instances(
            (64, 64),
            &view_proj,
            basis,
            &[near, far],
            &depth,
            &mut unsorted,
        );
        assert_eq!(control, expected);
        assert_eq!(
            unsorted[32 * 64 + 32],
            far.color,
            "unsorted blending must paint the far particle last"
        );

        // ... and dropping the instances covers nothing, so the pin is not
        // vacuous for a pass that never draws them.
        let mut empty = vec![Vec4::ZERO; 64 * 64];
        assert_eq!(
            composite_particle_instances((64, 64), &view_proj, basis, &[], &depth, &mut empty),
            0
        );
        assert!(empty.iter().all(|pixel| *pixel == Vec4::ZERO));
    }

    /// Particle fragments are depth-tested against opaque geometry and never
    /// write depth.
    #[test]
    fn particle_instances_depth_test_against_opaque_geometry() {
        let renderer = Renderer::new(RenderConfig {
            width: 64,
            height: 64,
            shadow_map_size: 128,
            ..RenderConfig::default()
        });
        renderer.add_camera(camera());
        let mesh = renderer.register_mesh(quad_mesh(1.0));
        // Opaque quad at z = 1: between the two particle depths below.
        renderer.add_object(RenderObject::new(
            mesh,
            Mat4::translation(Vec3::new(0.0, 0.0, 1.0)),
        ));
        let frame = renderer.deferred_frame();
        GeometryPass::new().execute(&renderer);

        let opaque_depth = frame.gbuffer.read().depth.get(32, 32);
        assert!(opaque_depth < 1.0, "the quad must cover the centre");

        // Behind the opaque quad: every fragment is rejected.
        let behind = particle_instance(Vec3::new(0.0, 0.0, 0.0), 1.0, Vec4::ONE);
        frame.submit_particles(&[behind]);
        assert_eq!(frame.render_particles(&renderer), 0);
        assert!(
            frame
                .lighting
                .read()
                .pixels
                .iter()
                .all(|pixel| *pixel == Vec4::ZERO),
            "a particle behind opaque geometry must not be visible"
        );

        // In front of it: the same instance composites.
        let in_front = particle_instance(Vec3::new(0.0, 0.0, 2.0), 1.0, Vec4::ONE);
        frame.submit_particles(&[in_front]);
        assert!(frame.render_particles(&renderer) > 0);
        assert!(frame.lighting.read().get(32, 32).w > 0.0);

        // The transparent pass leaves the opaque depth untouched.
        assert_eq!(frame.gbuffer.read().depth.get(32, 32), opaque_depth);
    }

    /// The lighting pass is the production consumer: submitted instances are
    /// composited after shading and consumed, so a second pass cannot blend
    /// them twice.
    #[test]
    fn lighting_pass_composites_and_consumes_submitted_particles() {
        let renderer = Renderer::new(RenderConfig {
            width: 64,
            height: 64,
            shadow_map_size: 128,
            ..RenderConfig::default()
        });
        renderer.add_camera(camera());
        let frame = renderer.deferred_frame();
        let particle = particle_instance(
            Vec3::new(0.0, 0.0, 2.0),
            2.0,
            Vec4::new(0.25, 0.5, 0.75, 1.0),
        );
        frame.submit_particles(&[particle]);
        LightingPass::new().execute(&renderer);
        // Perspective-correct interpolation rounds by an ulp, so compare with
        // a tolerance instead of bit equality.
        let pixel = frame.lighting.read().get(32, 32);
        assert!(
            (pixel.x - particle.color.x).abs() < 1.0e-6
                && (pixel.y - particle.color.y).abs() < 1.0e-6
                && (pixel.z - particle.color.z).abs() < 1.0e-6
                && (pixel.w - particle.color.w).abs() < 1.0e-6,
            "the lighting pass must composite the queued particle, got {pixel:?}"
        );
        assert_eq!(frame.queued_particles(), 0, "the pass consumes the queue");

        // Re-running lighting clears the particle and does not redraw it.
        LightingPass::new().execute(&renderer);
        assert_eq!(frame.lighting.read().get(32, 32), Vec4::ZERO);
    }

    #[test]
    fn particle_submission_replaces_the_queue_and_reads_the_live_set() {
        let renderer = Renderer::new(RenderConfig {
            width: 64,
            height: 64,
            ..RenderConfig::default()
        });
        let frame = renderer.deferred_frame();

        let first = particle_instance(Vec3::new(0.0, 0.0, 1.0), 1.0, Vec4::ONE);
        let second = particle_instance(Vec3::new(0.0, 0.0, 2.0), 1.0, Vec4::ONE);
        frame.submit_particles(&[first, second]);
        assert_eq!(frame.queued_particles(), 2);
        frame.submit_particles(&[second]);
        assert_eq!(
            frame.queued_particles(),
            1,
            "submission replaces, never appends"
        );
        frame.clear_particles();
        assert_eq!(frame.queued_particles(), 0);

        // A live system feeds the queue through its reusable instance buffer.
        let mut system = ParticleSystem::new(ParticleEmitterConfig {
            max_particles: 8,
            spawn_rate: 0.0,
            lifetime: (10.0, 10.0),
            speed: (0.0, 0.0),
            spread_degrees: 0.0,
            gravity: Vec3::ZERO,
            size: (1.0, 1.0),
            ..ParticleEmitterConfig::default()
        });
        system.emit(Vec3::new(0.0, 0.0, 2.0), 1);
        system.emit(Vec3::new(0.0, 0.0, 0.0), 1);
        frame.submit_particle_system(&system);
        assert_eq!(frame.queued_particles(), 2);
        // Expired particles never reach the queue.
        system.advance(1.0e6);
        frame.submit_particle_system(&system);
        assert_eq!(frame.queued_particles(), 0);
    }

    // -- Band pool ---------------------------------------------------------

    /// Asserts the stage that just ran submitted at least one job to the
    /// persistent pool, that every band of every job ran exactly once, and
    /// that no band ran on this caller. A stage reverted to
    /// `std::thread::scope` (or to inline execution) records no pool job, so
    /// this fails instead of passing on a warm pool.
    fn assert_banded_on_the_pool(stage: &str) {
        let jobs = take_pool_band_runs();
        assert!(!jobs.is_empty(), "{stage}: no band ran on the band pool");
        let caller = std::thread::current().id();
        for (bands, runs) in jobs {
            let mut executed: Vec<usize> = runs.iter().map(|(band, _)| *band).collect();
            executed.sort_unstable();
            assert_eq!(
                executed,
                (0..bands).collect::<Vec<_>>(),
                "{stage}: every band must run exactly once"
            );
            for (band, thread) in runs {
                assert_ne!(thread, caller, "{stage}: band {band} ran on the caller");
            }
        }
    }

    /// A warm pool spawns no thread for a whole frame: every banded stage
    /// (shadow bands, geometry bands, lighting, each post stage and the
    /// presentation copy) reuses the workers the first call created, and each
    /// stage really runs its bands on those workers.
    ///
    /// The spawn counter is process-wide, but a warm pool never spawns again,
    /// so a concurrent test can only contribute while the pool is cold. The
    /// per-band record is thread-local to this caller, so it cannot be
    /// polluted by other tests.
    ///
    /// A single-band machine runs every stage inline by design (the
    /// documented exception in [`BandPool::run`]); there the thread-id half
    /// is skipped and only the no-spawn pin remains meaningful.
    #[test]
    fn one_frame_reuses_the_band_pool_instead_of_spawning_threads() {
        let renderer = long_range_shadow_scene();
        renderer.add_light(
            Light::new("lamp", LightType::Point)
                .with_position(Vec3::new(0.0, 2.0, 1.0))
                .with_range(10.0)
                .with_shadows(true),
        );
        renderer.add_light(
            Light::new("torch", LightType::Spot)
                .with_position(Vec3::new(1.0, 1.0, 2.0))
                .with_direction(Vec3::new(-1.0, -1.0, -1.0))
                .with_range(20.0)
                .with_shadows(true),
        );
        let frame = renderer.deferred_frame();
        let effects = [
            PostProcessEffect::Bloom,
            PostProcessEffect::ChromaticAberration,
            PostProcessEffect::ToneMapping,
            PostProcessEffect::FXAA,
            PostProcessEffect::Vignette,
            PostProcessEffect::FilmGrain,
        ];
        band_pool();
        let before = band_threads_spawned();
        take_pool_band_runs();
        let multi_band = worker_bands() > 1;
        frame.render_shadows(&renderer, 256);
        if multi_band {
            assert_banded_on_the_pool("shadow");
        }
        frame.render_geometry(&renderer);
        if multi_band {
            assert_banded_on_the_pool("geometry");
        }
        frame.render_lighting(&renderer, false);
        if multi_band {
            assert_banded_on_the_pool("lighting");
        }
        frame.render_post(&effects);
        if multi_band {
            assert_banded_on_the_pool("post");
        }
        assert_eq!(
            band_threads_spawned() - before,
            0,
            "one frame spawned band threads after the pool was warm"
        );
        // The frame really went through the banded paths.
        assert!(frame.gbuffer.read().occupied() > 0);
        assert!(frame
            .lighting
            .read()
            .pixels
            .iter()
            .any(|pixel| *pixel != Vec4::ZERO));
    }

    /// The band split is the documented one (band `i` starts at `i * chunk`),
    /// a warm pool adds no thread for it, and every band runs on a pool
    /// worker, none on the caller.
    #[test]
    fn parallel_bands_reuses_pool_workers_and_keeps_the_split() {
        band_pool();
        let mut data = vec![0u32; 10_000];
        let before = band_threads_spawned();
        let caller = std::thread::current().id();
        let executed = Mutex::new(Vec::new());
        parallel_bands(&mut data, 4, |band, offset, part| {
            assert_eq!(offset, band * 2500);
            assert_eq!(part.len(), 2500);
            assert!(
                IS_BAND_WORKER.with(|worker| worker.get()),
                "band {band} must run on a pool worker"
            );
            executed
                .lock()
                .push((band, std::thread::current().id()));
            for (index, value) in part.iter_mut().enumerate() {
                *value = (offset + index) as u32;
            }
        });
        assert_eq!(
            band_threads_spawned() - before,
            0,
            "a warm pool spawned threads"
        );
        assert_eq!(data, (0..10_000).collect::<Vec<u32>>());
        let executed = executed.into_inner();
        let mut bands: Vec<usize> = executed.iter().map(|(band, _)| *band).collect();
        bands.sort_unstable();
        assert_eq!(bands, vec![0, 1, 2, 3], "every band ran exactly once");
        for (band, thread) in executed {
            assert_ne!(thread, caller, "band {band} ran on the caller");
        }
    }

    /// A banded shadow map projects every caster triangle once, on the calling
    /// thread, and shares the list with the bands: the bands only rasterise.
    #[test]
    fn shadow_bands_share_one_projection_per_triangle() {
        let renderer = scene();
        let frame = renderer.deferred_frame();
        PROJECTED_TRIANGLES.with(|count| count.set(0));
        frame.render_shadows(&renderer, 256);
        let projected = PROJECTED_TRIANGLES.with(std::cell::Cell::get);
        assert_eq!(
            projected, 2,
            "the quad's two triangles must be projected once per map, not once per band"
        );
    }

    // -- Allocation probe ---------------------------------------------------
    //
    // The steady-state shadow pin must prove the projection scratch is reused,
    // not merely that a fresh Vec happened to get the same heap block back.
    // Counting is per thread and off until a pin enables it, so the other
    // tests running in parallel in this process are unaffected.

    use std::alloc::{GlobalAlloc, Layout, System};
    use std::cell::Cell;

    struct CountingAllocator;

    thread_local! {
        static ALLOCATION_COUNT: Cell<usize> = const { Cell::new(0) };
        static LARGEST_ALLOCATION: Cell<usize> = const { Cell::new(0) };
        static COUNT_ALLOCATIONS: Cell<bool> = const { Cell::new(false) };
    }

    fn note_allocation(size: usize) {
        let _ = COUNT_ALLOCATIONS.try_with(|counting| {
            if counting.get() {
                let _ = ALLOCATION_COUNT.try_with(|count| count.set(count.get() + 1));
                let _ = LARGEST_ALLOCATION.try_with(|largest| largest.set(largest.get().max(size)));
            }
        });
    }

    unsafe impl GlobalAlloc for CountingAllocator {
        unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
            note_allocation(layout.size());
            System.alloc(layout)
        }

        unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
            note_allocation(layout.size());
            System.alloc_zeroed(layout)
        }

        unsafe fn realloc(&self, pointer: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
            note_allocation(new_size);
            System.realloc(pointer, layout, new_size)
        }

        unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
            System.dealloc(pointer, layout);
        }
    }

    #[global_allocator]
    static COUNTING_ALLOCATOR: CountingAllocator = CountingAllocator;

    /// Runs `work` and returns its value with `(allocations, largest allocation
    /// in bytes)` made on this thread.
    fn measure_allocations<T>(work: impl FnOnce() -> T) -> (T, (usize, usize)) {
        ALLOCATION_COUNT.with(|count| count.set(0));
        LARGEST_ALLOCATION.with(|largest| largest.set(0));
        COUNT_ALLOCATIONS.with(|counting| counting.set(true));
        let value = work();
        COUNT_ALLOCATIONS.with(|counting| counting.set(false));
        (
            value,
            (
                ALLOCATION_COUNT.with(Cell::get),
                LARGEST_ALLOCATION.with(Cell::get),
            ),
        )
    }

    /// The hoisted projection list is frame scratch: after the first pass the
    /// same allocation is reused, so a steady-state shadow pass allocates
    /// nothing large enough to be the triangle list, and the map stays
    /// bit-identical.
    ///
    /// Without the scratch, every pass built a fresh `Vec`, whose growth
    /// allocates 192/384/768 bytes for the ten-triangle scene; the pin rejects
    /// any second-pass allocation as large as the projection list.
    #[test]
    fn shadow_projection_scratch_reuses_its_allocation_across_passes() {
        let renderer = long_range_shadow_scene();
        let frame = renderer.deferred_frame();
        band_pool();
        let (_, first) = measure_allocations(|| frame.render_shadows(&renderer, 256));
        let (len, capacity, pointer) = {
            let scratch = frame.shadow_triangles.lock();
            (scratch.len(), scratch.capacity(), scratch.as_ptr())
        };
        assert!(len > 0, "the scene must project at least one triangle");
        assert!(
            first.1 >= len * std::mem::size_of::<ShadowTriangle>(),
            "the first pass must allocate the projection list, saw {} bytes",
            first.1
        );
        let first_depth = frame.shadow.read().depth.clone();

        let (_, second) = measure_allocations(|| frame.render_shadows(&renderer, 256));
        let (second_capacity, second_pointer) = {
            let scratch = frame.shadow_triangles.lock();
            (scratch.capacity(), scratch.as_ptr())
        };
        assert!(
            second.1 < len * std::mem::size_of::<ShadowTriangle>(),
            "a steady-state pass must not allocate the triangle list, saw {} bytes in {} allocations",
            second.1,
            second.0
        );
        assert_eq!(second_capacity, capacity, "the scratch keeps its capacity");
        assert_eq!(second_pointer, pointer, "the scratch keeps its allocation");
        assert_eq!(
            frame.shadow.read().depth,
            first_depth,
            "reusing the scratch must not change a shadow texel"
        );
    }
}
