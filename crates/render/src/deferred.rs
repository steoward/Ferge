//! Deferred rendering targets and the software passes that fill them.
//!
//! The pipeline is the classic RAGE-style split:
//! `ShadowPass` -> `GeometryPass` -> `LightingPass` -> `PostProcessPass`.
//! Targets live on a [`DeferredFrame`] owned by the [`Renderer`], so the four
//! passes compose automatically when added in that order.
//!
//! Everything is CPU-side and deterministic; the output can be inspected
//! pixel by pixel, which is what the tests below do.

use parking_lot::RwLock;

use ow_math::{Mat4, Vec2, Vec3, Vec4};

use crate::light::{Light, LightType};
use crate::material::{Material, MaterialProperty};
use crate::mesh::Vertex;
use crate::pass::PostProcessEffect;
use crate::renderer::Renderer;

/// Number of bloom mip levels kept by the post stack.
pub const BLOOM_MIPS: usize = 4;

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
pub struct ShadowMap {    pub size: u32,
    pub depth: Vec<f32>,
    pub light_view_proj: Mat4,
}

impl ShadowMap {
    pub fn new(size: u32) -> Self {
        let size = size.max(1);
        Self {
            size,
            depth: vec![1.0; (size * size) as usize],
            light_view_proj: Mat4::identity(),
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
    pub fn is_lit(&self, world: Vec3, bias: f32) -> bool {
        let Some((u, v, depth)) = self.project(world) else {
            return true;
        };
        let x = (u * self.size as f32) as i32;
        let y = (v * self.size as f32) as i32;
        let mut lit_samples = 0;
        let mut total = 0;
        for dy in -1..=1 {
            for dx in -1..=1 {
                let sx = x + dx;
                let sy = y + dy;
                let inside = sx >= 0 && sy >= 0 && sx < self.size as i32 && sy < self.size as i32;
                if !inside || depth - bias <= self.get(sx as u32, sy as u32) {
                    lit_samples += 1;
                }
                total += 1;
            }
        }
        lit_samples * 2 >= total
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

    /// PCF shadow test for a world point, using the face its direction selects.
    pub fn is_lit(&self, world: Vec3, bias: f32) -> bool {
        let relative = world - self.position;
        if relative.length() >= self.far {
            return true;
        }
        let face = crate::gpu_deferred::cube_face_for_direction(relative);
        self.faces[face].is_lit(world, bias)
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

/// Splits `data` into contiguous bands and runs `f(band, element_offset, slice)`
/// for each band on its own scoped thread.
///
/// The work inside a band is independent by construction: the deferred passes
/// only write the pixels of their own band and read immutable inputs. Scoped
/// threads keep this allocation- and lifetime-safe without a global pool, and
/// the chunks are consumed straight from the slice iterator so a call does not
/// allocate the per-band slice vec.
fn parallel_bands<T, F>(data: &mut [T], bands: usize, f: F)
where
    T: Send,
    F: Fn(usize, usize, &mut [T]) + Sync,
{
    let bands = bands.clamp(1, data.len().max(1));
    // Small bands cost more to spawn than to run; keep tiny mips serial.
    if bands == 1 || data.len() < 4096 {
        f(0, 0, data);
        return;
    }
    let chunk = data.len().div_ceil(bands);
    std::thread::scope(|scope| {
        for (index, part) in data.chunks_mut(chunk).enumerate() {
            let f = &f;
            scope.spawn(move || f(index, index * chunk, part));
        }
    });
}

/// All deferred targets for one renderer, shared by the four passes.
pub struct DeferredFrame {
    pub width: u32,
    pub height: u32,
    pub shadow: RwLock<ShadowMap>,
    /// Spot-light shadow map (single perspective map).
    pub spot_shadow: RwLock<ShadowMap>,
    /// Point-light cube shadow map.
    pub point_shadow: RwLock<CubeShadowMap>,
    pub gbuffer: RwLock<GBuffer>,
    pub lighting: RwLock<RenderTarget>,
    pub post: RwLock<PostTargets>,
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
            shadow: RwLock::new(ShadowMap::new(shadow_map_size)),
            spot_shadow: RwLock::new(ShadowMap::new((shadow_map_size / 2).max(64))),
            point_shadow: RwLock::new(CubeShadowMap::new((shadow_map_size / 2).max(64))),
            gbuffer: RwLock::new(GBuffer::new(width, height)),
            lighting: RwLock::new(RenderTarget::new(width, height, Vec4::ZERO)),
            post: RwLock::new(PostTargets::new(width, height)),
        }
    }

    // -- Shadow pass -------------------------------------------------------

    /// Renders the first enabled shadow-casting directional light.
    pub fn render_shadows(&self, renderer: &Renderer, requested_size: u32) {
        // Copy out only the fields of the lights that own each shadow map; the
        // light list itself is visited by reference, never cloned.
        let (directional_direction, spot_light, point_light) = renderer.with_lights(|lights| {
            let directional_direction = lights
                .iter()
                .find(|l| l.enabled && l.cast_shadows && l.light_type == LightType::Directional)
                .or_else(|| {
                    lights
                        .iter()
                        .find(|l| l.enabled && l.light_type == LightType::Directional)
                })
                .map(|l| l.direction);
            let spot_light = lights
                .iter()
                .find(|l| l.enabled && l.cast_shadows && l.light_type == LightType::Spot)
                .map(|l| (l.position, l.direction, l.outer_cone_angle, l.range));
            let point_light = lights
                .iter()
                .find(|l| l.enabled && l.cast_shadows && l.light_type == LightType::Point)
                .map(|l| (l.position, l.range));
            (directional_direction, spot_light, point_light)
        });
        if let Some(direction) = directional_direction {
        let mut shadow = self.shadow.write();
        shadow.ensure_size(requested_size);

        // Fit an orthographic light volume around the submitted geometry.
        let mut min = Vec3::splat(f32::INFINITY);
        let mut max = Vec3::splat(f32::NEG_INFINITY);
        renderer.for_each_object(|mesh, _, transform| {
            for vertex in &mesh.vertex_buffer.vertices {
                let p = transform.transform_point(vertex.position);
                min = Vec3::new(min.x.min(p.x), min.y.min(p.y), min.z.min(p.z));
                max = Vec3::new(max.x.max(p.x), max.y.max(p.y), max.z.max(p.z));
            }
        });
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

        let light_view_proj = shadow.light_view_proj;
        let size = shadow.size as usize;
        let bands = worker_bands().min(size);
        let chunk = size.div_ceil(bands);
        let mut parts: Vec<&mut [f32]> = shadow.depth.chunks_mut(chunk * size).collect();
        std::thread::scope(|scope| {
            for (band, part) in parts.drain(..).enumerate() {
                let first_row = band * chunk;
                scope.spawn(move || {
                    renderer.for_each_object(|mesh, _, transform| {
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
                            if i0 >= vertices.len() || i1 >= vertices.len() || i2 >= vertices.len()
                            {
                                continue;
                            }
                            let world = |v: &Vertex| transform.transform_point(v.position);
                            let project = |p: Vec3| -> Option<(Vec3, f32)> {
                                let clip = light_view_proj * Vec4::new(p.x, p.y, p.z, 1.0);
                                if clip.w <= 1.0e-5 {
                                    return None;
                                }
                                let inv = 1.0 / clip.w;
                                let ndc = Vec3::new(clip.x * inv, clip.y * inv, clip.z * inv);
                                let depth = (ndc.z + 1.0) * 0.5;
                                if !(0.0..=1.0).contains(&depth) {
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
                            raster_depth_triangle(part, size, first_row, s0, s1, s2, [d0, d1, d2]);
                        }
                    });
                });
            }
        });
        }

        // Spot-light shadow map: one perspective depth map from the cone apex.
        if let Some((position, direction, outer_cone_angle, range)) = spot_light {
            let mut spot_shadow = self.spot_shadow.write();
            spot_shadow.ensure_size(requested_size.clamp(64, 512));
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
            let light_view_proj = spot_shadow.light_view_proj;
            let size = spot_shadow.size as usize;
            renderer.for_each_object(|mesh, _, transform| {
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
                    let world = |v: &Vertex| transform.transform_point(v.position);
                    let project = |p: Vec3| -> Option<(Vec3, f32)> {
                        let clip = light_view_proj * Vec4::new(p.x, p.y, p.z, 1.0);
                        if clip.w <= 1.0e-5 {
                            return None;
                        }
                        let inv = 1.0 / clip.w;
                        let ndc = Vec3::new(clip.x * inv, clip.y * inv, clip.z * inv);
                        let depth = (ndc.z + 1.0) * 0.5;
                        if !(0.0..=1.0).contains(&depth) {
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
                    raster_depth_triangle(&mut spot_shadow.depth, size, 0, s0, s1, s2, [d0, d1, d2]);
                }
            });
        }

        // Point-light cube shadow map: six perspective faces.
        if let Some((position, range)) = point_light {
            let mut cube = self.point_shadow.write();
            cube.ensure_size(requested_size.clamp(64, 256));
            cube.set_position(position, 0.1, range.max(1.0));
            for face in 0..6 {
                self.rasterize_shadow(renderer, &mut cube.faces[face]);
            }
        }
    }

    /// Rasterises every submitted triangle into one shadow map.
    fn rasterize_shadow(&self, renderer: &Renderer, shadow: &mut ShadowMap) {
        let light_view_proj = shadow.light_view_proj;
        let size = shadow.size as usize;
        renderer.for_each_object(|mesh, _, transform| {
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
                let world = |v: &Vertex| transform.transform_point(v.position);
                let project = |p: Vec3| -> Option<(Vec3, f32)> {
                    let clip = light_view_proj * Vec4::new(p.x, p.y, p.z, 1.0);
                    if clip.w <= 1.0e-5 {
                        return None;
                    }
                    let inv = 1.0 / clip.w;
                    let ndc = Vec3::new(clip.x * inv, clip.y * inv, clip.z * inv);
                    let depth = (ndc.z + 1.0) * 0.5;
                    if !(0.0..=1.0).contains(&depth) {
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
                raster_depth_triangle(&mut shadow.depth, size, 0, s0, s1, s2, [d0, d1, d2]);
            }
        });
    }

    // -- Geometry pass -----------------------------------------------------

    pub fn render_geometry(&self, renderer: &Renderer) {
        let Some(camera) = renderer.get_camera(0) else {
            return;
        };
        let view_proj = camera.projection_matrix * camera.view_matrix;
        let mut gbuffer = self.gbuffer.write();
        gbuffer.clear();
        let width = gbuffer.width as usize;
        let height = gbuffer.height as usize;
        let bands = worker_bands().min(height);
        let chunk = height.div_ceil(bands);

        let gb: &mut GBuffer = &mut gbuffer;
        let depth_parts = gb.depth.depth.chunks_mut(chunk * width);
        let albedo_parts = gb.albedo.pixels.chunks_mut(chunk * width);
        let normal_parts = gb.normal.pixels.chunks_mut(chunk * width);
        let position_parts = gb.position.pixels.chunks_mut(chunk * width);
        std::thread::scope(|scope| {
            let parts = depth_parts
                .zip(albedo_parts)
                .zip(normal_parts)
                .zip(position_parts)
                .enumerate();
            for (band, (((depth_buf, albedo_buf), normal_buf), position_buf)) in parts {
                let first_row = band * chunk;
                let rows = depth_buf.len() / width;
                scope.spawn(move || {
                    renderer.for_each_object(|mesh, material, transform| {
                        let base_color = material.map_or(Vec4::ONE, |m| m.base_color);
                        let roughness = material.map_or(0.5, |m| m.roughness);
                        let metallic = material.map_or(0.0, |m| m.metallic);
                        let mvp = view_proj * transform;
                        let normal_model = normal_matrix(&transform);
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
                            if i0 >= vertices.len() || i1 >= vertices.len() || i2 >= vertices.len()
                            {
                                continue;
                            }
                            let (Some(p0), Some(p1), Some(p2)) = (
                                project_vertex(
                                    &vertices[i0],
                                    &mvp,
                                    &transform,
                                    &normal_model,
                                    width as f32,
                                    height as f32,
                                ),
                                project_vertex(
                                    &vertices[i1],
                                    &mvp,
                                    &transform,
                                    &normal_model,
                                    width as f32,
                                    height as f32,
                                ),
                                project_vertex(
                                    &vertices[i2],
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
                                    let detail = sample_material_detail(material, frag.uv);
                                    albedo_buf[index] = Vec4::new(
                                        base_color.x * frag.color.x * detail.albedo.x,
                                        base_color.y * frag.color.y * detail.albedo.y,
                                        base_color.z * frag.color.z * detail.albedo.z,
                                        roughness,
                                    );
                                    let normal = perturb_normal(
                                        frag.normal,
                                        frag.tangent,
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
                    });
                });
            }
        });
    }

    // -- Lighting pass -----------------------------------------------------

    pub fn render_lighting(&self, renderer: &Renderer, use_ssao: bool) {
        let camera = renderer.get_camera(0);
        let lights = renderer.with_lights(prepare_lights);
        let gbuffer = self.gbuffer.read();
        let shadow = self.shadow.read();
        let spot_shadow = self.spot_shadow.read();
        let point_shadow = self.point_shadow.read();
        let mut out = self.lighting.write();
        out.clear(Vec4::ZERO);

        let eye = camera.as_ref().map(|c| c.position).unwrap_or(Vec3::ZERO);

        let width = gbuffer.width as usize;
        let height = gbuffer.height as usize;
        let gb: &GBuffer = &gbuffer;
        let sh: &ShadowMap = &shadow;
        let shade = |x: usize, y: usize, index: usize| -> Vec4 {
            let albedo4 = gb.albedo.pixels[index];
            let normal4 = gb.normal.pixels[index];
            let position4 = gb.position.pixels[index];
            let albedo = albedo4.xyz();
            let roughness = albedo4.w.clamp(0.05, 1.0);
            let metallic = normal4.w.clamp(0.0, 1.0);
            let mut normal = normal4.xyz();
            if normal.length_squared() < 1.0e-6 {
                normal = Vec3::UP;
            } else {
                normal = normal.normalize();
            }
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
                            if point_shadow.is_lit(world + normal * 0.02, light.shadow_bias) {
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
                            if spot_shadow.is_lit(world + normal * 0.02, light.shadow_bias) {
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
                    if sh.is_lit(world + normal * 0.02, light.shadow_bias) {
                        1.0
                    } else {
                        0.0
                    }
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
                color *= ssao(gb, x as u32, y as u32, normal);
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
    }

    // -- Post process ------------------------------------------------------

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

        if has(PostProcessEffect::Bloom) {
            build_bloom(hdr, width, height, bloom);
            // Additive composite of the half-resolution bloom.
            let bloom0 = &bloom[0];
            let bloom_width = bloom0.width as usize;
            let bloom_height = bloom0.height as usize;
            parallel_bands(
                hdr.as_mut_slice(),
                worker_bands().min(height),
                |_, offset, part| {
                    let first_row = offset / width;
                    for (local_row, row) in part.chunks_mut(width).enumerate() {
                        let y = first_row + local_row;
                        let bloom_row = (y / 2).min(bloom_height - 1) * bloom_width;
                        for (x, pixel) in row.iter_mut().enumerate() {
                            let bx = (x / 2).min(bloom_width - 1);
                            *pixel += bloom0.pixels[bloom_row + bx] * 0.6;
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
                            *pixel = Vec4::new(r.x, source[y * width + x].y, b.z, 1.0);
                        }
                    }
                },
            );
        }

        if has(PostProcessEffect::ToneMapping) {
            let lut = tonemap_lut();
            parallel_bands(
                hdr.as_mut_slice(),
                worker_bands().min(height),
                |_, _, part| {
                    for pixel in part {
                        pixel.x = tonemap_from(lut, pixel.x);
                        pixel.y = tonemap_from(lut, pixel.y);
                        pixel.z = tonemap_from(lut, pixel.z);
                        pixel.w = 1.0;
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
                            *pixel = *pixel * falloff;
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
                            *pixel += Vec4::splat(n * 0.02);
                        }
                    }
                },
            );
        }

        // Presentation copy, split into row bands.
        let chunk = height.div_ceil(worker_bands().min(height)) * width;
        std::thread::scope(|scope| {
            for (dst, src) in final_target.pixels.chunks_mut(chunk).zip(hdr.chunks(chunk)) {
                scope.spawn(move || {
                    for (d, s) in dst.iter_mut().zip(src.iter()) {
                        *d = Vec4::new(
                            s.x.clamp(0.0, 1.0),
                            s.y.clamp(0.0, 1.0),
                            s.z.clamp(0.0, 1.0),
                            1.0,
                        );
                    }
                });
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
}

/// Prepares the enabled lights once per frame.
///
/// There is exactly one shadow map per light type and [`DeferredFrame::render_shadows`]
/// fills it from the first enabled shadow-casting light of that type. Only that
/// light is allowed to sample the map (`shadow_owner`); every later casting
/// light is treated as unshadowed, matching the GPU shader's `i == 0` checks.
fn prepare_lights(lights: &[Light]) -> Vec<PreparedLight> {
    let owner = |kind: LightType| {
        lights
            .iter()
            .position(|l| l.enabled && l.cast_shadows && l.light_type == kind)
    };
    let directional_owner = owner(LightType::Directional);
    let point_owner = owner(LightType::Point);
    let spot_owner = owner(LightType::Spot);

    lights
        .iter()
        .enumerate()
        .filter(|(_, light)| light.enabled)
        .filter_map(|(index, light)| {
            let light_type = light.light_type;
            if light_type == LightType::Area {
                return None;
            }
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
            Some(PreparedLight {
                light_type,
                direction,
                position: light.position,
                radiance: light.color * light.intensity,
                range: light.range,
                outer_cosine: light.outer_cone_angle.to_radians().cos(),
                inner_cosine: light.inner_cone_angle.to_radians().cos(),
                cast_shadows: light.cast_shadows,
                shadow_owner,
                shadow_bias: light.shadow_bias,
            })
        })
        .collect()
}

// ---------------------------------------------------------------------------
// Material detail maps
// ---------------------------------------------------------------------------

/// Material property holding the detail-albedo texel.
///
/// `Material` has no dedicated detail-map slots, so the software shader reads
/// them from the generic property map (see `material.rs`). The value is the
/// sampled texel of the detail map: `Vec4` for RGBA, `Vec3` for RGB (alpha 1).
pub const DETAIL_ALBEDO_PROPERTY: &str = "detail_albedo";

/// Material property holding the detail UV scale: `Vec2` or a uniform `Float`.
pub const DETAIL_SCALE_PROPERTY: &str = "detail_scale";

/// Material property holding the tangent-space wrinkle normal: `Vec3`
/// (components in `-1..=1`) or `Vec4` (xyz used).
pub const WRINKLE_NORMAL_PROPERTY: &str = "wrinkle_normal";

/// Material property holding the wrinkle blend weight: `Float`, clamped to
/// `0..=1`. Defaults to `1.0` when a wrinkle normal is present.
pub const WRINKLE_STRENGTH_PROPERTY: &str = "wrinkle_strength";

/// One detail-map fetch: the albedo modulation and the wrinkle perturbation.
#[derive(Clone, Copy, Debug)]
struct DetailSample {
    /// Detail albedo multiplier, each channel in `0..=1`.
    albedo: Vec4,
    /// Raw tangent-space wrinkle normal (not yet normalized).
    wrinkle: Vec3,
    /// Blend weight in `0..=1`.
    wrinkle_strength: f32,
}

impl Default for DetailSample {
    fn default() -> Self {
        Self {
            albedo: Vec4::ONE,
            wrinkle: Vec3::ZERO,
            wrinkle_strength: 0.0,
        }
    }
}

fn material_vec4(material: &Material, name: &str) -> Option<Vec4> {
    match material.get_property(name)? {
        MaterialProperty::Vec4(value) => Some(*value),
        MaterialProperty::Vec3(value) => Some(Vec4::new(value.x, value.y, value.z, 1.0)),
        _ => None,
    }
}

fn material_vec3(material: &Material, name: &str) -> Option<Vec3> {
    match material.get_property(name)? {
        MaterialProperty::Vec3(value) => Some(*value),
        MaterialProperty::Vec4(value) => Some(value.xyz()),
        _ => None,
    }
}

fn material_vec2(material: &Material, name: &str) -> Option<Vec2> {
    match material.get_property(name)? {
        MaterialProperty::Vec2(value) => Some(*value),
        MaterialProperty::Float(value) => Some(Vec2::new(*value, *value)),
        _ => None,
    }
}

fn material_float(material: &Material, name: &str) -> Option<f32> {
    match material.get_property(name)? {
        MaterialProperty::Float(value) => Some(*value),
        MaterialProperty::Int(value) => Some(*value as f32),
        _ => None,
    }
}

/// Nearest fetch from a texel grid with repeat wrapping, the software twin of
/// a `sampler2D` read (see [`crate::material::Texture::sample_nearest`]).
fn sample_texel_grid(texels: &[Vec4], width: u32, height: u32, uv: Vec2) -> Vec4 {
    if texels.is_empty() || width == 0 || height == 0 {
        return Vec4::ONE;
    }
    let u = uv.x.rem_euclid(1.0);
    let v = uv.y.rem_euclid(1.0);
    let x = ((u * width as f32).floor() as u32).min(width - 1);
    let y = ((v * height as f32).floor() as u32).min(height - 1);
    texels[(y * width + x) as usize]
}

#[inline]
fn clamp01(value: f32) -> f32 {
    value.clamp(0.0, 1.0)
}

/// Fetches the per-material detail and wrinkle maps at `uv`.
///
/// The detail map is a single texel in the property map, so the wrapped UV
/// always selects it; the scale still goes through the same repeat-wrapped
/// fetch a real texture would. Absent properties leave the sample neutral.
fn sample_material_detail(material: Option<&Material>, uv: Vec2) -> DetailSample {
    let Some(material) = material else {
        return DetailSample::default();
    };
    let scale = material_vec2(material, DETAIL_SCALE_PROPERTY).unwrap_or(Vec2::ONE);
    let uv = Vec2::new(uv.x * scale.x, uv.y * scale.y);

    let albedo = match material_vec4(material, DETAIL_ALBEDO_PROPERTY) {
        Some(texel) => {
            let sample = sample_texel_grid(&[texel], 1, 1, uv);
            Vec4::new(
                clamp01(sample.x),
                clamp01(sample.y),
                clamp01(sample.z),
                clamp01(sample.w),
            )
        }
        None => Vec4::ONE,
    };
    let wrinkle = material_vec3(material, WRINKLE_NORMAL_PROPERTY).unwrap_or(Vec3::ZERO);
    let wrinkle_strength = material_float(material, WRINKLE_STRENGTH_PROPERTY)
        .unwrap_or(1.0)
        .clamp(0.0, 1.0);

    DetailSample {
        albedo,
        wrinkle,
        wrinkle_strength,
    }
}

/// Applies the wrinkle normal to the interpolated surface normal and
/// renormalizes, like the GPU normal-map path.
fn perturb_normal(
    base_normal: Vec3,
    tangent: Vec3,
    wrinkle: Vec3,
    strength: f32,
) -> Vec3 {
    let normal = if base_normal.length_squared() < 1.0e-6 {
        Vec3::UP
    } else {
        base_normal.normalize()
    };
    if strength <= 0.0 || wrinkle.length_squared() < 1.0e-8 {
        return normal;
    }
    // Gram-Schmidt TBN, matching the PBR fragment shader.
    let tangent = tangent - normal * tangent.dot(&normal);
    let tangent = if tangent.length_squared() < 1.0e-8 {
        if normal.dot(&Vec3::RIGHT).abs() < 0.99 {
            Vec3::RIGHT
        } else {
            Vec3::FORWARD
        }
    } else {
        tangent.normalize()
    };
    let bitangent = normal.cross(tangent).normalize();
    let wrinkle = Vec3::new(
        wrinkle.x.clamp(-1.0, 1.0),
        wrinkle.y.clamp(-1.0, 1.0),
        wrinkle.z.clamp(-1.0, 1.0),
    );
    if wrinkle.length_squared() < 1.0e-8 {
        return normal;
    }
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

fn project_vertex(
    vertex: &Vertex,
    mvp: &Mat4,
    model: &Mat4,
    normal_model: &Mat4,
    width: f32,
    height: f32,
) -> Option<Projected> {
    let world = model.transform_point(vertex.position);
    let normal = normal_model.transform_vector(vertex.normal).normalize();
    let tangent = normal_model.transform_vector(vertex.tangent).normalize();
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
        uv: vertex.uv0,
        color: vertex.color,
    })
}

#[inline]
fn edge(ax: f32, ay: f32, bx: f32, by: f32, px: f32, py: f32) -> f32 {
    (bx - ax) * (py - ay) - (by - ay) * (px - ax)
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

    for y in min_y..=max_y {
        for x in min_x..=max_x {
            let px = x as f32 + 0.5;
            let py = y as f32 + 0.5;
            let w0 = edge(b.screen.x, b.screen.y, c.screen.x, c.screen.y, px, py);
            let w1 = edge(c.screen.x, c.screen.y, a.screen.x, a.screen.y, px, py);
            let w2 = edge(a.screen.x, a.screen.y, b.screen.x, b.screen.y, px, py);
            if w0 < 0.0 || w1 < 0.0 || w2 < 0.0 {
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
                uv,
                color,
            });
        }
    }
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
    for y in min_y..=max_y {
        let base = (y as usize - first_row) * size;
        for x in min_x..=max_x {
            let px = x as f32 + 0.5;
            let py = y as f32 + 0.5;
            let w0 = edge(b.x, b.y, c.x, c.y, px, py);
            let w1 = edge(c.x, c.y, a.x, a.y, px, py);
            let w2 = edge(a.x, a.y, b.x, b.y, px, py);
            if w0 < 0.0 || w1 < 0.0 || w2 < 0.0 {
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
// Post helpers
// ---------------------------------------------------------------------------

/// Combined Reinhard + sRGB table over `0..64` HDR, indexed at 1/64 steps.
/// Indexing by the HDR value avoids the per-channel divide that dominated the
/// tone-mapping loop.
fn tonemap_lut() -> &'static [f32; 4096] {
    use std::sync::OnceLock;
    static LUT: OnceLock<[f32; 4096]> = OnceLock::new();
    LUT.get_or_init(|| {
        let mut table = [0.0f32; 4096];
        for (i, slot) in table.iter_mut().enumerate() {
            let x = i as f32 / 64.0;
            *slot = srgb_from(srgb_lut(), x / (1.0 + x));
        }
        table
    })
}

#[inline(always)]
fn tonemap_from(lut: &[f32; 4096], x: f32) -> f32 {
    lut[((x.max(0.0) * 64.0) as usize).min(4095)]
}

/// 1024-entry sRGB transfer table; `powf` per channel per pixel dominates
/// otherwise.
fn srgb_lut() -> &'static [f32; 1024] {
    use std::sync::OnceLock;
    static LUT: OnceLock<[f32; 1024]> = OnceLock::new();
    LUT.get_or_init(|| {
        let mut table = [0.0f32; 1024];
        for (i, slot) in table.iter_mut().enumerate() {
            *slot = (i as f32 / 1023.0).powf(1.0 / 2.2);
        }
        table
    })
}

#[inline(always)]
fn srgb_from(lut: &[f32; 1024], x: f32) -> f32 {
    lut[((x.clamp(0.0, 1.0) * 1023.0) as usize).min(1023)]
}

fn build_bloom(hdr: &[Vec4], width: usize, height: usize, mips: &mut [RenderTarget]) {
    // Bright-pass + 2x2 downsample into mip 0.
    {
        let dst = &mut mips[0];
        let dst_width = dst.width as usize;
        let dst_height = dst.height as usize;
        parallel_bands(
            dst.pixels.as_mut_slice(),
            worker_bands().min(dst_height),
            |_, offset, part| {
                let first_row = offset / dst_width;
                for (local_row, row) in part.chunks_mut(dst_width).enumerate() {
                    let y = first_row + local_row;
                    for (x, pixel) in row.iter_mut().enumerate() {
                        let mut acc = Vec4::ZERO;
                        for dy in 0..2 {
                            for dx in 0..2 {
                                let sx = (x * 2 + dx).min(width - 1);
                                let sy = (y * 2 + dy).min(height - 1);
                                let c = hdr[sy * width + sx];
                                let luma = c.x * 0.2126 + c.y * 0.7152 + c.z * 0.0722;
                                if luma > 1.0 {
                                    acc += c * ((luma - 1.0) / luma);
                                }
                            }
                        }
                        *pixel = acc * 0.25;
                    }
                }
            },
        );
    }
    // Progressive box downsample.
    for level in 1..mips.len() {
        let (lower, upper) = mips.split_at_mut(level);
        let src = &lower[level - 1];
        let dst = &mut upper[0];
        let (src_w, src_h) = (src.width as usize, src.height as usize);
        let (dst_w, dst_h) = (dst.width as usize, dst.height as usize);
        parallel_bands(
            dst.pixels.as_mut_slice(),
            worker_bands().min(dst_h),
            |_, offset, part| {
                let first_row = offset / dst_w;
                for (local_row, row) in part.chunks_mut(dst_w).enumerate() {
                    let y = first_row + local_row;
                    for (x, pixel) in row.iter_mut().enumerate() {
                        let mut acc = Vec4::ZERO;
                        for dy in 0..2 {
                            for dx in 0..2 {
                                acc += src.pixels[((y * 2 + dy).min(src_h - 1)) * src_w
                                    + (x * 2 + dx).min(src_w - 1)];
                            }
                        }
                        *pixel = acc * 0.25;
                    }
                }
            },
        );
    }
    // Additive upsample back into the larger mips. Each source texel
    // contributes to the 2x2 block it covers, so the glow actually spreads.
    for level in (1..mips.len()).rev() {
        let (lower, upper) = mips.split_at_mut(level);
        let src = &upper[0];
        let dst = &mut lower[level - 1];
        let src_w = src.width as usize;
        let dst_w = dst.width as usize;
        let dst_h = dst.height as usize;
        parallel_bands(
            dst.pixels.as_mut_slice(),
            worker_bands().min(dst_h),
            |_, offset, part| {
                let first_row = offset / dst_w;
                for (local_row, row) in part.chunks_mut(dst_w).enumerate() {
                    let y = first_row + local_row;
                    let sy = y / 2;
                    for (x, pixel) in row.iter_mut().enumerate() {
                        *pixel += src.pixels[sy * src_w + x / 2] * 0.25;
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
                let centre = luma_map[y * width + x];
                let lo = left.min(right).min(up).min(down).min(centre);
                let hi = left.max(right).max(up).max(down).max(centre);
                if hi - lo > 0.12 {
                    let index = y * width + x;
                    *pixel = (input[y * width + x.saturating_sub(1)]
                        + input[y * width + (x + 1).min(width - 1)]
                        + input[y.saturating_sub(1) * width + x]
                        + input[(y + 1).min(height - 1) * width + x]
                        + input[index])
                        * 0.2;
                }
            }
        }
    });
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
    let fresnel = f0 + (Vec3::ONE - f0) * pow5(1.0 - v_dot_h);
    let specular = fresnel * (distribution * geometry / (4.0 * n_dot_l * n_dot_v).max(1.0e-4));
    let diffuse = albedo * ((1.0 - metallic) / std::f32::consts::PI);
    (diffuse + specular) * n_dot_l
}

/// Position-based 8-tap ambient occlusion, mirroring the GPU lighting
/// shader's `ambient_occlusion`: sample the world-position buffer on a ring of
/// three-pixel offsets and darken neighbours that sit above the tangent plane.
fn ssao(gbuffer: &GBuffer, x: u32, y: u32, normal: Vec3) -> f32 {
    let width = gbuffer.width as usize;
    let height = gbuffer.height as usize;
    let origin = gbuffer.position.pixels[y as usize * width + x as usize].xyz();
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
        let sample = gbuffer.position.pixels[sy * width + sx].xyz();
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
    use crate::camera::Camera;
    use crate::light::Light;
    use crate::material::Material;
    use crate::mesh::{Mesh, Vertex};
    use crate::pass::{GeometryPass, LightingPass, PostProcessPass, RenderPass, ShadowPass};
    use crate::renderer::{RenderConfig, RenderObject};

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

    #[test]
    fn shadow_pass_writes_occluder_depth() {
        let renderer = scene();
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
    fn bloom_spreads_a_bright_pixel() {
        let renderer = scene();
        let frame = renderer.deferred_frame();
        {
            let mut lighting = frame.lighting.write();
            lighting.clear(Vec4::ZERO);
            lighting.set(32, 32, Vec4::new(16.0, 16.0, 16.0, 1.0));
        }
        let mut post = PostProcessPass::new();
        post.remove_effect(PostProcessEffect::FXAA);
        post.execute(&renderer);

        let post = frame.post.read();
        let centre = post.final_target.get(32, 32).x;
        let neighbour = post.final_target.get(34, 32).x;
        let far = post.final_target.get(0, 0).x;
        assert!(centre > neighbour, "centre {centre} neighbour {neighbour}");
        assert!(
            neighbour > far,
            "bloom must bleed: neighbour {neighbour} far {far}"
        );
        assert!(post.bloom[0].pixels.iter().any(|p| p.x > 0.0));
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

    #[test]
    fn texel_grid_sampling_wraps() {
        let texels = [
            Vec4::new(0.0, 0.0, 0.0, 1.0),
            Vec4::new(0.5, 0.0, 0.0, 1.0),
            Vec4::new(0.0, 0.5, 0.0, 1.0),
            Vec4::new(0.0, 0.0, 0.5, 1.0),
        ];
        assert_eq!(sample_texel_grid(&texels, 2, 2, Vec2::new(0.1, 0.1)).x, 0.0);
        // u = 0.6 after wrapping selects the right texel.
        assert_eq!(sample_texel_grid(&texels, 2, 2, Vec2::new(1.6, 0.1)).x, 0.5);
        // u = 0.1, v = 0.6 after wrapping selects the lower-left texel.
        assert_eq!(sample_texel_grid(&texels, 2, 2, Vec2::new(-0.9, 0.6)).y, 0.5);
        assert_eq!(sample_texel_grid(&texels, 2, 2, Vec2::new(0.9, 0.9)).z, 0.5);
        assert_eq!(sample_texel_grid(&[], 0, 0, Vec2::ZERO), Vec4::ONE);
    }

    // -- Normal transform --------------------------------------------------

    #[test]
    fn normals_use_the_inverse_transpose_under_non_uniform_scale() {
        let vertex = Vertex::new(Vec3::ZERO).with_normal(Vec3::new(1.0, 1.0, 0.0).normalize());
        let model = Mat4::scaling(Vec3::new(4.0, 1.0, 1.0));
        let projected =
            project_vertex(&vertex, &Mat4::identity(), &model, &normal_matrix(&model), 64.0, 64.0)
                .expect("projects");
        let expected = Vec3::new(0.25, 1.0, 0.0).normalize();
        assert!(
            (projected.normal - expected).length() < 1.0e-5,
            "got {:?} expected {expected:?}",
            projected.normal
        );
        let naive = model.transform_vector(vertex.normal).normalize();
        assert!(
            (projected.normal - naive).length() > 0.1,
            "the naive transform must differ; got {naive:?}"
        );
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
        let prepared = prepare_lights(&lights);
        assert_eq!(prepared.len(), 4, "disabled lights are dropped");
        assert!((prepared[0].direction - Vec3::new(0.0, 0.0, 1.0)).length() < 1.0e-6);
        assert_eq!(prepared[0].radiance, Vec3::new(1.0, 0.5, 0.25));
        assert!(prepared[0].shadow_owner);
        assert!(!prepared[1].shadow_owner, "only the first casting light owns the map");
        assert!(prepared[2].shadow_owner);
        assert!(!prepared[3].shadow_owner);
        assert!((prepared[2].outer_cosine - 45f32.to_radians().cos()).abs() < 1.0e-6);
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
        let key = Light::new("key", LightType::Directional)
            .with_direction(Vec3::new(0.0, 0.0, -1.0))
            .with_shadows(true);
        let fill = Light::new("fill", LightType::Directional)
            .with_direction(Vec3::new(0.0, 0.0, -1.0))
            .with_shadows(true);

        let both = build(&[key.clone(), fill.clone()]);
        let both_frame = both.deferred_frame();
        GeometryPass::new().execute(&both);
        // Force the first light's single shadow map to shadow everything.
        both_frame.shadow.write().depth.fill(0.0);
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
            }
        }
        let corner = ssao(&gbuffer, 6, 16, Vec3::UP);
        let open = ssao(&gbuffer, 20, 16, Vec3::UP);
        assert!(open > 0.999, "open floor stays unoccluded: {open}");
        assert!(corner < 0.99, "the concave corner is darkened: {corner}");
        assert!(corner < open);
        assert!(corner >= 0.4, "matches the GPU clamp floor: {corner}");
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
}
