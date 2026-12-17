use std::fs::File;
use std::io::{BufWriter, Write};
use std::path::Path;

use ow_math::{Mat4, Vec2, Vec3, Vec4};
use parking_lot::RwLock;

use crate::camera::Camera;
use crate::light::LightType;
use crate::material::{Texture, TextureFormat};
use crate::mesh::Vertex;
use crate::pass::{RenderPass, RenderPassType};
use crate::renderer::Renderer;

/// Depth test comparison function.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DepthTest {
    Less,
    LessEqual,
    Always,
    None,
}

/// Software Framebuffer managing 32-bit RGBA color and 32-bit floating-point depth buffer.
/// Color buffer format is 0xAARRGGBB (Alpha: bits 24..31, Red: bits 16..23, Green: bits 8..15, Blue: bits 0..7).
#[derive(Debug, Clone)]
pub struct FrameBuffer {
    pub width: u32,
    pub height: u32,
    pub color_buffer: Vec<u32>,
    pub depth_buffer: Vec<f32>,
    pub depth_test: DepthTest,
}

impl FrameBuffer {
    /// Creates a new FrameBuffer of the specified dimensions.
    pub fn new(width: u32, height: u32) -> Self {
        let size = (width as usize) * (height as usize);
        Self {
            width,
            height,
            color_buffer: vec![0; size],
            depth_buffer: vec![1.0; size],
            depth_test: DepthTest::LessEqual,
        }
    }

    pub fn width(&self) -> u32 {
        self.width
    }

    pub fn height(&self) -> u32 {
        self.height
    }

    pub fn set_depth_test(&mut self, test: DepthTest) {
        self.depth_test = test;
    }

    pub fn depth_test(&self) -> DepthTest {
        self.depth_test
    }

    /// Clears both color buffer and depth buffer to given values.
    pub fn clear(&mut self, color: u32, depth: f32) {
        self.color_buffer.fill(color);
        self.depth_buffer.fill(depth);
    }

    /// Retrieves color of pixel at (x, y). Returns 0 if out of bounds.
    #[inline]
    pub fn get_pixel(&self, x: u32, y: u32) -> u32 {
        if x < self.width && y < self.height {
            self.color_buffer[(y * self.width + x) as usize]
        } else {
            0
        }
    }

    /// Retrieves depth of pixel at (x, y). Returns infinity if out of bounds.
    #[inline]
    pub fn get_depth(&self, x: u32, y: u32) -> f32 {
        if x < self.width && y < self.height {
            self.depth_buffer[(y * self.width + x) as usize]
        } else {
            f32::INFINITY
        }
    }

    /// Evaluates if a given depth passes the current depth test.
    #[inline]
    pub fn test_depth(&self, x: u32, y: u32, depth: f32) -> bool {
        if x >= self.width || y >= self.height {
            return false;
        }
        let current_depth = self.depth_buffer[(y * self.width + x) as usize];
        match self.depth_test {
            DepthTest::Less => depth < current_depth,
            DepthTest::LessEqual => depth <= current_depth,
            DepthTest::Always => true,
            DepthTest::None => true,
        }
    }

    /// Sets pixel at (x, y) with depth testing. Returns true if pixel passed and was written.
    #[inline]
    pub fn set_pixel(&mut self, x: u32, y: u32, color: u32, depth: f32) -> bool {
        if x >= self.width || y >= self.height {
            return false;
        }
        let idx = (y * self.width + x) as usize;
        let current_depth = self.depth_buffer[idx];
        let passes = match self.depth_test {
            DepthTest::Less => depth < current_depth,
            DepthTest::LessEqual => depth <= current_depth,
            DepthTest::Always => true,
            DepthTest::None => true,
        };
        if passes {
            if self.depth_test != DepthTest::None {
                self.depth_buffer[idx] = depth;
            }
            self.color_buffer[idx] = color;
            true
        } else {
            false
        }
    }

    /// Sets pixel directly without checking or modifying depth buffer.
    #[inline]
    pub fn set_pixel_no_depth(&mut self, x: u32, y: u32, color: u32) {
        if x < self.width && y < self.height {
            let idx = (y * self.width + x) as usize;
            self.color_buffer[idx] = color;
        }
    }

    /// Exports framebuffer contents to a standard binary PPM (P6) file.
    ///
    /// Rows are streamed through one reusable RGB row, so peak memory stays at
    /// one scanline instead of a full copy of the image. Dimensions and backing
    /// storage are validated before the destination is truncated, so a
    /// hand-built framebuffer cannot leave a half-written file behind.
    pub fn save_ppm(&self, path: &Path) -> std::io::Result<()> {
        let invalid = || {
            std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "invalid PPM dimensions or buffer",
            )
        };
        let valid = 1..=i32::MAX as u32;
        if !valid.contains(&self.width) || !valid.contains(&self.height) {
            return Err(invalid());
        }
        let width = self.width as usize;
        let row_bytes = width.checked_mul(3).ok_or_else(invalid)?;
        let count = width * self.height as usize;
        let pixels = self.color_buffer.get(..count).ok_or_else(invalid)?;
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)?;
            }
        }
        let file = File::create(path)?;
        let mut writer = BufWriter::new(file);
        write!(writer, "P6\n{} {}\n255\n", self.width, self.height)?;

        let mut row = vec![0u8; row_bytes];
        // The row width is a runtime value, so this stays `chunks_exact`:
        // `as_chunks` takes the chunk size as a const generic.
        for source in pixels.chunks_exact(width) {
            for (&pixel, rgb) in source.iter().zip(row.as_chunks_mut::<3>().0) {
                let (r, g, b, _a) = u32_to_rgba(pixel);
                rgb.copy_from_slice(&[r, g, b]);
            }
            writer.write_all(&row)?;
        }
        writer.flush()?;
        Ok(())
    }

    /// Exports framebuffer contents to a standard uncompressed 24-bit BMP file.
    pub fn save_bmp(&self, path: &Path) -> std::io::Result<()> {
        // Validate the public dimensions and backing storage before truncating
        // the destination. BMP stores signed dimensions and unsigned byte sizes.
        let invalid = || {
            std::io::Error::new(std::io::ErrorKind::InvalidInput, "invalid BMP dimensions or buffer")
        };
        let valid = 1..=i32::MAX as u32;
        if !valid.contains(&self.width) || !valid.contains(&self.height) {
            return Err(invalid());
        }
        let row_stride = self
            .width
            .checked_mul(3)
            .and_then(|n| n.checked_add(3))
            .ok_or_else(invalid)?
            & !3;
        let image_size = row_stride.checked_mul(self.height).ok_or_else(invalid)?;
        let file_size = image_size.checked_add(54).ok_or_else(invalid)?;
        let width = self.width as usize;
        let count = width * self.height as usize; // bounded by image_size
        let pixels = self.color_buffer.get(..count).ok_or_else(invalid)?;
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)?;
            }
        }
        let file = File::create(path)?;
        let mut writer = BufWriter::new(file);

        // BITMAPFILEHEADER (14 bytes)
        writer.write_all(b"BM")?;
        writer.write_all(&file_size.to_le_bytes())?;
        writer.write_all(&0u16.to_le_bytes())?; // reserved 1
        writer.write_all(&0u16.to_le_bytes())?; // reserved 2
        writer.write_all(&54u32.to_le_bytes())?; // offset to pixel bits

        // BITMAPINFOHEADER (40 bytes)
        writer.write_all(&40u32.to_le_bytes())?; // biSize
        writer.write_all(&(self.width as i32).to_le_bytes())?; // biWidth
        writer.write_all(&(self.height as i32).to_le_bytes())?; // biHeight (positive = bottom-up)
        writer.write_all(&1u16.to_le_bytes())?; // biPlanes
        writer.write_all(&24u16.to_le_bytes())?; // biBitCount
        writer.write_all(&0u32.to_le_bytes())?; // biCompression (BI_RGB)
        writer.write_all(&image_size.to_le_bytes())?; // biSizeImage
        writer.write_all(&2835i32.to_le_bytes())?; // biXPelsPerMeter (72 DPI)
        writer.write_all(&2835i32.to_le_bytes())?; // biYPelsPerMeter
        writer.write_all(&0u32.to_le_bytes())?; // biClrUsed
        writer.write_all(&0u32.to_le_bytes())?; // biClrImportant

        // Reuse one bottom-up BGR row. The trailing alignment bytes stay zero.
        // `rchunks_exact` has no stable `as_rchunks` counterpart and the row
        // width is runtime, so this stays as it is.
        let mut row = vec![0u8; row_stride as usize];
        for source in pixels.rchunks_exact(width) {
            for (&pixel, bgr) in source.iter().zip(row.as_chunks_mut::<3>().0) {
                let (r, g, b, _) = u32_to_rgba(pixel);
                bgr.copy_from_slice(&[b, g, r]);
            }
            writer.write_all(&row)?;
        }
        writer.flush()?;
        Ok(())
    }
}

/// Packs 8-bit RGBA channels into 0xAARRGGBB format.
#[inline]
pub fn rgba_to_u32(r: u8, g: u8, b: u8, a: u8) -> u32 {
    ((a as u32) << 24) | ((r as u32) << 16) | ((g as u32) << 8) | (b as u32)
}

/// Unpacks 0xAARRGGBB integer into 8-bit RGBA channels.
#[inline]
pub fn u32_to_rgba(c: u32) -> (u8, u8, u8, u8) {
    let a = ((c >> 24) & 0xFF) as u8;
    let r = ((c >> 16) & 0xFF) as u8;
    let g = ((c >> 8) & 0xFF) as u8;
    let b = (c & 0xFF) as u8;
    (r, g, b, a)
}

/// Converts float Vec4 [0.0..1.0] to packed 0xAARRGGBB format.
#[inline]
pub fn vec4_to_u32(v: Vec4) -> u32 {
    let r = (v.x.clamp(0.0, 1.0) * 255.0).round() as u8;
    let g = (v.y.clamp(0.0, 1.0) * 255.0).round() as u8;
    let b = (v.z.clamp(0.0, 1.0) * 255.0).round() as u8;
    let a = (v.w.clamp(0.0, 1.0) * 255.0).round() as u8;
    rgba_to_u32(r, g, b, a)
}

/// Converts packed 0xAARRGGBB format to float Vec4 [0.0..1.0].
#[inline]
pub fn u32_to_vec4(c: u32) -> Vec4 {
    let (r, g, b, a) = u32_to_rgba(c);
    Vec4::new(
        r as f32 / 255.0,
        g as f32 / 255.0,
        b as f32 / 255.0,
        a as f32 / 255.0,
    )
}

/// Shading models supported by the rasterizer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShadingModel {
    /// Face normal computed per triangle.
    Flat,
    /// Lighting computed per vertex and interpolated across triangle.
    Gouraud,
    /// Normals interpolated across triangle and lit per fragment.
    Phong,
    /// Wireframe edge rasterization using Bresenham algorithm.
    Wireframe,
}

/// Face culling mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CullMode {
    None,
    Back,
    Front,
}

/// Lighting terms that are constant for every fragment of a draw call.
#[derive(Debug, Clone, Copy)]
struct LightSetup {
    /// Normalized direction towards the light.
    dir: Vec3,
    color: Vec3,
    /// `color * ambient_intensity`, precomputed once per draw call.
    ambient: Vec3,
    /// `1.0 - ambient_intensity`, precomputed once per draw call.
    diffuse_scale: f32,
}

impl LightSetup {
    fn new(light_dir: Vec3, light_color: Vec3, ambient_intensity: f32) -> Self {
        let dir = if light_dir.length_squared() > 1e-6 {
            light_dir.normalize()
        } else {
            Vec3::new(0.5, 1.0, 0.5).normalize()
        };
        Self {
            dir,
            color: light_color,
            ambient: light_color * ambient_intensity,
            diffuse_scale: 1.0 - ambient_intensity,
        }
    }
}

/// Rasterizer run-time statistics.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RasterizerStats {
    pub triangles_rendered: u64,
    pub fragments_processed: u64,
    pub fragments_passed: u64,
}

/// Inclusive pixel rectangle a rasterization job may touch. The serial path
/// uses the full framebuffer; the parallel path gives each worker one row strip
/// so writes are disjoint and merging is a plain copy.
#[derive(Debug, Clone, Copy)]
struct TileBounds {
    min_x: u32,
    max_x: u32,
    min_y: u32,
    max_y: u32,
}

/// Minimum triangle count before a draw is split across workers; below this
/// the per-stripe replay setup costs more than it saves.
const PARALLEL_MIN_TRIANGLES: usize = 128;
/// Minimum framebuffer area for the parallel path.
const PARALLEL_MIN_PIXELS: u64 = 32 * 32;

/// Number of row strips to use for a framebuffer of the given height.
fn parallel_stripe_count(height: u32) -> usize {
    #[cfg(target_arch = "wasm32")]
    {
        let _ = height;
        1
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        let hw = std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(1);
        hw.min(height.max(1) as usize)
    }
}

/// Creates a worker framebuffer for `tile`: full dimensions (projection and
/// indexing must stay global) but only the tile's rows are initialized from
/// `fb`, because rasterization never reads or writes outside the tile.
fn tile_framebuffer(fb: &FrameBuffer, tile: TileBounds) -> FrameBuffer {
    let mut local = FrameBuffer {
        width: fb.width,
        height: fb.height,
        color_buffer: vec![0; fb.color_buffer.len()],
        depth_buffer: vec![1.0; fb.depth_buffer.len()],
        depth_test: fb.depth_test,
    };
    let width = fb.width as usize;
    for y in tile.min_y..=tile.max_y {
        let start = y as usize * width;
        let end = start + width;
        local.color_buffer[start..end].copy_from_slice(&fb.color_buffer[start..end]);
        local.depth_buffer[start..end].copy_from_slice(&fb.depth_buffer[start..end]);
    }
    local
}

impl TileBounds {
    fn full(width: u32, height: u32) -> Self {
        Self {
            min_x: 0,
            max_x: width.saturating_sub(1),
            min_y: 0,
            max_y: height.saturating_sub(1),
        }
    }

    fn row_strip(width: u32, y0: u32, y1: u32) -> Self {
        Self {
            min_x: 0,
            max_x: width.saturating_sub(1),
            min_y: y0,
            max_y: y1,
        }
    }
}

/// High-performance 3D software rasterizer.
#[derive(Debug, Clone)]
pub struct Rasterizer {
    pub shading_model: ShadingModel,
    pub cull_mode: CullMode,
    pub wireframe: bool,
    pub wireframe_color: u32,
    pub ambient_intensity: f32,
    pub specular_power: f32,
    pub specular_intensity: f32,
    pub stats: RasterizerStats,
    pub active_texture: Option<Texture>,
    pub active_normal_map: Option<Texture>,
    /// Whether large draws may be split across worker threads.
    pub parallel: bool,
    /// Reused vertex-transform buffer so repeated meshes do not allocate.
    scratch: Vec<TransformedVertex>,
}

impl Default for Rasterizer {
    fn default() -> Self {
        Self::new()
    }
}

impl Rasterizer {
    /// Creates a new default Rasterizer instance.
    pub fn new() -> Self {
        Self {
            shading_model: ShadingModel::Phong,
            cull_mode: CullMode::None,
            wireframe: false,
            wireframe_color: rgba_to_u32(0, 255, 0, 255),
            ambient_intensity: 0.2,
            specular_power: 32.0,
            specular_intensity: 0.5,
            stats: RasterizerStats::default(),
            active_texture: None,
            active_normal_map: None,
            parallel: true,
            scratch: Vec::new(),
        }
    }

    pub fn with_texture(mut self, texture: Texture) -> Self {
        self.active_texture = Some(texture);
        self
    }

    pub fn with_normal_map(mut self, normal_map: Texture) -> Self {
        self.active_normal_map = Some(normal_map);
        self
    }

    pub fn set_active_texture(&mut self, texture: Option<Texture>) {
        self.active_texture = texture;
    }

    pub fn set_active_normal_map(&mut self, normal_map: Option<Texture>) {
        self.active_normal_map = normal_map;
    }

    pub fn with_shading(mut self, model: ShadingModel) -> Self {
        self.shading_model = model;
        self
    }

    pub fn with_cull_mode(mut self, cull: CullMode) -> Self {
        self.cull_mode = cull;
        self
    }

    pub fn with_wireframe(mut self, wireframe: bool, color: u32) -> Self {
        self.wireframe = wireframe;
        self.wireframe_color = color;
        self
    }

    pub fn reset_stats(&mut self) {
        self.stats = RasterizerStats::default();
    }

    pub fn stats(&self) -> RasterizerStats {
        self.stats
    }

    /// Rasterizes a 3D mesh into the framebuffer.
    #[allow(clippy::too_many_arguments)]
    pub fn draw_mesh(
        &mut self,
        fb: &mut FrameBuffer,
        vertices: &[Vertex],
        indices: &[u32],
        model_matrix: &Mat4,
        view_matrix: &Mat4,
        proj_matrix: &Mat4,
        light_dir: Vec3,
        light_color: Vec3,
    ) {
        if vertices.is_empty() {
            return;
        }

        let cam_pos = extract_camera_position(view_matrix);
        // Normalize the light once per draw call instead of once per fragment.
        let light = LightSetup::new(light_dir, light_color, self.ambient_intensity);

        // Pre-transform all vertices to world and clip space, reusing the
        // scratch buffer so repeated meshes do not allocate.
        let mut transformed = std::mem::take(&mut self.scratch);
        transformed.clear();
        transformed.extend(vertices.iter().map(|v| {
            let world_pos = model_matrix.transform_point(v.position);
            let world_normal = model_matrix.transform_vector(v.normal).normalize();
            let view_pos = view_matrix.transform_point(world_pos);
            let clip_pos = *proj_matrix * Vec4::new(view_pos.x, view_pos.y, view_pos.z, 1.0);
            TransformedVertex {
                clip_pos,
                world_pos,
                world_normal,
                uv: v.uv0,
                color: v.color,
            }
        }));

        // Move the textures out so they can be borrowed while `self` is
        // mutably borrowed by the rasterization methods. The guard owns the
        // taken state and restores it on drop, so a panic mid-draw (possible
        // with a hand-built `FrameBuffer`: its buffers are public) cannot
        // silently clear the active texture or the scratch buffer.
        let texture = self.active_texture.take();
        let normal_map = self.active_normal_map.take();
        let restore = DrawRestore {
            rasterizer: self,
            scratch: transformed,
            texture,
            normal_map,
        };
        let stats = {
            let this: &Rasterizer = &*restore.rasterizer;
            this.rasterize_draw(
                fb,
                &restore.scratch,
                indices,
                &light,
                cam_pos,
                restore.texture.as_ref(),
                restore.normal_map.as_ref(),
            )
        };
        restore.rasterizer.stats.triangles_rendered += stats.triangles_rendered;
        restore.rasterizer.stats.fragments_processed += stats.fragments_processed;
        restore.rasterizer.stats.fragments_passed += stats.fragments_passed;
    }

    /// Rasterizes pre-transformed vertices, returning this draw's statistics.
    ///
    /// Split out of [`Rasterizer::draw_mesh`] so the draw itself needs only a
    /// shared borrow of `self`: the caller's [`DrawRestore`] guard owns the
    /// scratch buffer and the active textures and puts them back on drop, even
    /// while a panic unwinds.
    #[allow(clippy::too_many_arguments)]
    fn rasterize_draw(
        &self,
        fb: &mut FrameBuffer,
        transformed: &[TransformedVertex],
        indices: &[u32],
        light: &LightSetup,
        cam_pos: Vec3,
        texture: Option<&Texture>,
        normal_map: Option<&Texture>,
    ) -> RasterizerStats {
        let mut stats = RasterizerStats::default();
        let width = fb.width;
        let height = fb.height;
        let triangle_count = if indices.is_empty() {
            transformed.len() / 3
        } else {
            indices.len() / 3
        };

        // Large meshes are split into row strips, each replayed in triangle
        // order by one worker against its own framebuffer copy. Every pixel is
        // therefore visited by exactly the same fragment sequence as in the
        // serial path, and the strips are merged back with a plain copy.
        let stripes = if !self.parallel
            || self.wireframe
            || self.shading_model == ShadingModel::Wireframe
            || width == 0
            || height == 0
            || (width as u64 * height as u64) < PARALLEL_MIN_PIXELS
            || triangle_count < PARALLEL_MIN_TRIANGLES
        {
            1
        } else {
            parallel_stripe_count(height)
        };

        if stripes > 1 {
            let mut triangles: Vec<[usize; 3]> = Vec::with_capacity(triangle_count);
            if indices.is_empty() {
                for i in (0..transformed.len() - transformed.len() % 3).step_by(3) {
                    triangles.push([i, i + 1, i + 2]);
                }
            } else {
                for chunk in indices.as_chunks::<3>().0 {
                    let (i0, i1, i2) = (chunk[0] as usize, chunk[1] as usize, chunk[2] as usize);
                    if i0 < transformed.len() && i1 < transformed.len() && i2 < transformed.len() {
                        triangles.push([i0, i1, i2]);
                    }
                }
            }

            let rows_per_stripe = height.div_ceil(stripes as u32);
            let tiles: Vec<TileBounds> = (0..stripes as u32)
                .map(|s| {
                    let y0 = (s * rows_per_stripe).min(height - 1);
                    let y1 = ((s + 1) * rows_per_stripe - 1).min(height - 1);
                    TileBounds::row_strip(width, y0, y1)
                })
                .filter(|t| t.min_y <= t.max_y)
                .collect();

            // Bucket triangles per stripe using a conservative screen-space Y
            // bound, so a stripe only pays triangle setup for rows it can
            // actually touch. Triangles that need near-plane clipping go to
            // every stripe because clipping can move them anywhere.
            let mut per_stripe: Vec<Vec<usize>> = vec![Vec::new(); tiles.len()];
            for (ti, tri) in triangles.iter().enumerate() {
                let [i0, i1, i2] = *tri;
                let verts = [&transformed[i0], &transformed[i1], &transformed[i2]];
                let mut y_min = f32::INFINITY;
                let mut y_max = f32::NEG_INFINITY;
                let mut needs_clip = false;
                for v in verts {
                    if v.clip_pos.w < 0.001 {
                        needs_clip = true;
                        break;
                    }
                    let sy = (1.0 - v.clip_pos.y / v.clip_pos.w) * 0.5 * height as f32;
                    y_min = y_min.min(sy);
                    y_max = y_max.max(sy);
                }
                if needs_clip || !y_min.is_finite() || !y_max.is_finite() {
                    for list in &mut per_stripe {
                        list.push(ti);
                    }
                    continue;
                }
                // One pixel of slack covers rounding and pixel-center
                // sampling. Clamping (instead of intersecting) mirrors what
                // the rasterizer's own bounding-box clamp does for triangles
                // that fall completely off-screen.
                let lo = (y_min.floor() as i64 - 1).clamp(0, height as i64 - 1);
                let hi = (y_max.ceil() as i64 + 1).clamp(0, height as i64 - 1);
                for (list, tile) in per_stripe.iter_mut().zip(&tiles) {
                    if tile.min_y as i64 <= hi && tile.max_y as i64 >= lo {
                        list.push(ti);
                    }
                }
            }

            let results: Vec<(TileBounds, FrameBuffer, RasterizerStats, Vec<u8>)> =
                std::thread::scope(|scope| {
                    let this: &Rasterizer = self;
                    let fb_ref: &FrameBuffer = &*fb;
                    let tri_ref: &[[usize; 3]] = &triangles;
                    let verts: &[TransformedVertex] = transformed;
                    let tex = texture;
                    let nmap = normal_map;
                    let mut handles = Vec::with_capacity(tiles.len());
                    for (tile, tri_list) in tiles.iter().zip(&per_stripe) {
                        let tile = *tile;
                        handles.push(scope.spawn(move || {
                            let mut local_fb = tile_framebuffer(fb_ref, tile);
                            let mut local_stats = RasterizerStats::default();
                            let mut marks = vec![0u8; tri_ref.len()];
                            for &ti in tri_list {
                                let [i0, i1, i2] = tri_ref[ti];
                                marks[ti] |= this.process_triangle(
                                    &mut local_fb,
                                    &verts[i0],
                                    &verts[i1],
                                    &verts[i2],
                                    light,
                                    cam_pos,
                                    tex,
                                    nmap,
                                    &mut local_stats,
                                    tile,
                                );
                            }
                            (tile, local_fb, local_stats, marks)
                        }));
                    }
                    handles
                        .into_iter()
                        .map(|h| h.join().expect("rasterizer tile panicked"))
                        .collect()
                });

            let mut triangle_marks = vec![0u8; triangles.len()];
            for (tile, local_fb, local_stats, marks) in results {
                for y in tile.min_y..=tile.max_y {
                    let start = (y * width) as usize;
                    let end = start + width as usize;
                    fb.color_buffer[start..end].copy_from_slice(&local_fb.color_buffer[start..end]);
                    fb.depth_buffer[start..end].copy_from_slice(&local_fb.depth_buffer[start..end]);
                }
                stats.fragments_processed += local_stats.fragments_processed;
                stats.fragments_passed += local_stats.fragments_passed;
                for (merged, mark) in triangle_marks.iter_mut().zip(marks) {
                    *merged |= mark;
                }
            }
            stats.triangles_rendered = triangle_marks
                .iter()
                .map(|marks| marks.count_ones() as u64)
                .sum();
        } else if indices.is_empty() {
            let tile = TileBounds::full(width, height);
            for chunk in transformed.as_chunks::<3>().0 {
                self.process_triangle(
                    fb,
                    &chunk[0],
                    &chunk[1],
                    &chunk[2],
                    light,
                    cam_pos,
                    texture,
                    normal_map,
                    &mut stats,
                    tile,
                );
            }
        } else {
            let tile = TileBounds::full(width, height);
            for chunk in indices.as_chunks::<3>().0 {
                let (i0, i1, i2) = (chunk[0] as usize, chunk[1] as usize, chunk[2] as usize);
                if i0 < transformed.len() && i1 < transformed.len() && i2 < transformed.len() {
                    self.process_triangle(
                        fb,
                        &transformed[i0],
                        &transformed[i1],
                        &transformed[i2],
                        light,
                        cam_pos,
                        texture,
                        normal_map,
                        &mut stats,
                        tile,
                    );
                }
            }
        }

        stats
    }

    /// Performs near-plane clipping against w >= epsilon and rasterizes resulting triangles.
    #[allow(clippy::too_many_arguments)]
    fn process_triangle(
        &self,
        fb: &mut FrameBuffer,
        v0: &TransformedVertex,
        v1: &TransformedVertex,
        v2: &TransformedVertex,
        light: &LightSetup,
        cam_pos: Vec3,
        texture: Option<&Texture>,
        normal_map: Option<&Texture>,
        stats: &mut RasterizerStats,
        tile: TileBounds,
    ) -> u8 {
        let near_eps = 0.001f32;
        let in0 = v0.clip_pos.w >= near_eps;
        let in1 = v1.clip_pos.w >= near_eps;
        let in2 = v2.clip_pos.w >= near_eps;
        let in_count = (in0 as u8) + (in1 as u8) + (in2 as u8);

        // Bit k is set when the k-th clipped sub-triangle of this input
        // triangle was rasterized. Row-strip workers OR these marks together,
        // which recovers the serial triangle count exactly.
        match in_count {
            0 => 0,
            3 => self.rasterize_triangle(
                fb, v0, v1, v2, light, cam_pos, texture, normal_map, stats, tile,
            ) as u8,
            1 => {
                // 1 vertex in front, 2 behind: produces 1 clipped triangle
                let (v_in, v_out1, v_out2) = if in0 {
                    (v0, v1, v2)
                } else if in1 {
                    (v1, v2, v0)
                } else {
                    (v2, v0, v1)
                };
                let t1 = (near_eps - v_in.clip_pos.w) / (v_out1.clip_pos.w - v_in.clip_pos.w);
                let t2 = (near_eps - v_in.clip_pos.w) / (v_out2.clip_pos.w - v_in.clip_pos.w);
                let new_v1 = lerp_transformed(v_in, v_out1, t1);
                let new_v2 = lerp_transformed(v_in, v_out2, t2);
                self.rasterize_triangle(
                    fb, v_in, &new_v1, &new_v2, light, cam_pos, texture, normal_map, stats, tile,
                ) as u8
            }
            2 => {
                // 2 vertices in front, 1 behind: produces 2 clipped triangles (quad)
                let (v_in1, v_in2, v_out) = if !in0 {
                    (v1, v2, v0)
                } else if !in1 {
                    (v2, v0, v1)
                } else {
                    (v0, v1, v2)
                };
                let t1 = (near_eps - v_in1.clip_pos.w) / (v_out.clip_pos.w - v_in1.clip_pos.w);
                let t2 = (near_eps - v_in2.clip_pos.w) / (v_out.clip_pos.w - v_in2.clip_pos.w);
                let new_v1 = lerp_transformed(v_in1, v_out, t1);
                let new_v2 = lerp_transformed(v_in2, v_out, t2);
                let first = self.rasterize_triangle(
                    fb, v_in1, v_in2, &new_v2, light, cam_pos, texture, normal_map, stats, tile,
                ) as u8;
                let second = self.rasterize_triangle(
                    fb,
                    v_in1,
                    &new_v2,
                    &new_v1,
                    light,
                    cam_pos,
                    texture,
                    normal_map,
                    stats,
                    tile,
                ) as u8;
                first | (second << 1)
            }
            _ => unreachable!(),
        }
    }

    /// Converts transformed clip vertex to screen vertex.
    fn to_screen(&self, tv: &TransformedVertex, fb_width: f32, fb_height: f32) -> ScreenVertex {
        let inv_w = 1.0 / tv.clip_pos.w;
        let ndc_x = tv.clip_pos.x * inv_w;
        let ndc_y = tv.clip_pos.y * inv_w;
        let ndc_z = tv.clip_pos.z * inv_w;

        let sx = (ndc_x + 1.0) * 0.5 * fb_width;
        let sy = (1.0 - ndc_y) * 0.5 * fb_height;
        let sz = (ndc_z + 1.0) * 0.5; // Map [-1.0, 1.0] to [0.0, 1.0]

        ScreenVertex {
            screen: Vec3::new(sx, sy, sz),
            inv_w,
            world_pos: tv.world_pos,
            world_normal: tv.world_normal,
            uv: tv.uv,
            color: tv.color,
        }
    }

    /// Triangle rasterization with sub-pixel barycentric edge functions and perspective-correct interpolation.
    #[allow(clippy::too_many_arguments)]
    fn rasterize_triangle(
        &self,
        fb: &mut FrameBuffer,
        v0: &TransformedVertex,
        v1: &TransformedVertex,
        v2: &TransformedVertex,
        light: &LightSetup,
        cam_pos: Vec3,
        texture: Option<&Texture>,
        normal_map: Option<&Texture>,
        stats: &mut RasterizerStats,
        tile: TileBounds,
    ) -> bool {
        if self.shading_model != ShadingModel::Phong {
            return self.rasterize_triangle_span(
                fb,
                v0,
                v1,
                v2,
                light,
                cam_pos,
                &NoTexturing,
                stats,
                tile,
            );
        }

        // Select the texturing path once per triangle so the fragment loop has
        // no per-fragment Option or texture-format branching.
        let tex = texture.map(BilinearSampler::from_texture);
        let nmap = normal_map.map(BilinearSampler::from_texture);
        match (tex, nmap) {
            (None, None) => self.rasterize_triangle_span(
                fb,
                v0,
                v1,
                v2,
                light,
                cam_pos,
                &NoTexturing,
                stats,
                tile,
            ),
            (Some(t), None) => self.rasterize_triangle_span(
                fb,
                v0,
                v1,
                v2,
                light,
                cam_pos,
                &TextureOnly(t),
                stats,
                tile,
            ),
            (None, Some(n)) => self.rasterize_triangle_span(
                fb,
                v0,
                v1,
                v2,
                light,
                cam_pos,
                &NormalOnly(n),
                stats,
                tile,
            ),
            (Some(t), Some(n)) => self.rasterize_triangle_span(
                fb,
                v0,
                v1,
                v2,
                light,
                cam_pos,
                &TextureAndNormal {
                    texture: t,
                    normal_map: n,
                },
                stats,
                tile,
            ),
        }
    }

    /// Span rasterization loop shared by every shading model, monomorphized for
    /// the texturing configuration so the fragment loop is branch-free there.
    #[allow(clippy::too_many_arguments)]
    fn rasterize_triangle_span<T: PhongTexturing>(
        &self,
        fb: &mut FrameBuffer,
        v0: &TransformedVertex,
        v1: &TransformedVertex,
        v2: &TransformedVertex,
        light: &LightSetup,
        cam_pos: Vec3,
        texturing: &T,
        stats: &mut RasterizerStats,
        tile: TileBounds,
    ) -> bool {
        let sv0 = self.to_screen(v0, fb.width as f32, fb.height as f32);
        let mut sv1 = self.to_screen(v1, fb.width as f32, fb.height as f32);
        let mut sv2 = self.to_screen(v2, fb.width as f32, fb.height as f32);

        // A degenerate projection (w == 0) produces non-finite screen
        // coordinates. Every NaN comparison below is false, so without this
        // guard a NaN triangle slips past the edge tests and can poison the
        // depth buffer under `DepthTest::Always`.
        if !finite_vec3(sv0.screen) || !finite_vec3(sv1.screen) || !finite_vec3(sv2.screen) {
            return false;
        }

        let mut area = (sv1.screen.x - sv0.screen.x) * (sv2.screen.y - sv0.screen.y)
            - (sv1.screen.y - sv0.screen.y) * (sv2.screen.x - sv0.screen.x);

        // Finite screen coordinates can still overflow the area to infinity
        // (two vertices far apart on both axes): every downstream barycentric
        // term then becomes inf or NaN.
        if !area.is_finite() || area.abs() < 1e-6 {
            return false;
        }

        // Handle culling modes
        match self.cull_mode {
            CullMode::Back => {
                if area <= 0.0 {
                    return false;
                }
            }
            CullMode::Front => {
                if area >= 0.0 {
                    return false;
                }
                std::mem::swap(&mut sv1, &mut sv2);
                area = -area;
            }
            CullMode::None => {
                if area < 0.0 {
                    std::mem::swap(&mut sv1, &mut sv2);
                    area = -area;
                }
            }
        }

        let is_wireframe_only = self.shading_model == ShadingModel::Wireframe;
        if self.wireframe || is_wireframe_only {
            self.draw_wireframe_triangle(fb, &sv0, &sv1, &sv2, stats);
            if is_wireframe_only {
                stats.triangles_rendered += 1;
                return true;
            }
        }

        // Screen-space bounding box
        let min_x = (sv0.screen.x.min(sv1.screen.x).min(sv2.screen.x).floor() as i32)
            .max(0)
            .min(fb.width as i32 - 1) as u32;
        let max_x = (sv0.screen.x.max(sv1.screen.x).max(sv2.screen.x).ceil() as i32)
            .max(0)
            .min(fb.width as i32 - 1) as u32;
        let min_y = (sv0.screen.y.min(sv1.screen.y).min(sv2.screen.y).floor() as i32)
            .max(0)
            .min(fb.height as i32 - 1) as u32;
        let max_y = (sv0.screen.y.max(sv1.screen.y).max(sv2.screen.y).ceil() as i32)
            .max(0)
            .min(fb.height as i32 - 1) as u32;

        // Restrict the bounding box to this job's tile. Tiles partition the
        // framebuffer, so every pixel is still visited exactly once.
        let min_x = min_x.max(tile.min_x);
        let max_x = max_x.min(tile.max_x);
        let min_y = min_y.max(tile.min_y);
        let max_y = max_y.min(tile.max_y);

        if min_x > max_x || min_y > max_y {
            return false;
        }

        let inv_area = 1.0 / area;
        // One step short of overflow can still leave an edge difference at
        // infinity; the per-fragment guards below would then see NaN weights.
        if !inv_area.is_finite() {
            return false;
        }
        let dx12 = sv2.screen.x - sv1.screen.x;
        let dy12 = sv2.screen.y - sv1.screen.y;
        let dx20 = sv0.screen.x - sv2.screen.x;
        let dy20 = sv0.screen.y - sv2.screen.y;
        let dx01 = sv1.screen.x - sv0.screen.x;
        let dy01 = sv1.screen.y - sv0.screen.y;
        if ![dx12, dy12, dx20, dy20, dx01, dy01]
            .iter()
            .all(|delta| delta.is_finite())
        {
            return false;
        }
        // Shared-edge ownership. Each edge is evaluated in its canonical
        // (top-left) direction: the two triangles sharing an edge then hold
        // the same origin and direction, so they compute bit-identical edge
        // values with opposite signs instead of two differently rounded
        // numbers. See `canonical_edge` and `canonical_edge_covers`.
        let edge0 = canonical_edge(sv1.screen, sv2.screen);
        let edge1 = canonical_edge(sv2.screen, sv0.screen);
        let edge2 = canonical_edge(sv0.screen, sv1.screen);

        // Precompute Gouraud vertex colors if requested
        let (color0, color1, color2) = if self.shading_model == ShadingModel::Gouraud {
            (
                self.shade_fragment(sv0.world_pos, sv0.world_normal, sv0.color, light, cam_pos),
                self.shade_fragment(sv1.world_pos, sv1.world_normal, sv1.color, light, cam_pos),
                self.shade_fragment(sv2.world_pos, sv2.world_normal, sv2.color, light, cam_pos),
            )
        } else {
            (sv0.color, sv1.color, sv2.color)
        };

        // Precompute Flat shading color if requested
        let flat_color = if self.shading_model == ShadingModel::Flat {
            let edge1 = sv1.world_pos - sv0.world_pos;
            let edge2 = sv2.world_pos - sv0.world_pos;
            let face_normal = {
                let cross = edge1.cross(edge2);
                if cross.length_squared() > 1e-6 {
                    cross.normalize()
                } else {
                    sv0.world_normal
                }
            };
            let avg_pos = (sv0.world_pos + sv1.world_pos + sv2.world_pos) * (1.0 / 3.0);
            let avg_col = (sv0.color + sv1.color + sv2.color) * (1.0 / 3.0);
            self.shade_fragment(avg_pos, face_normal, avg_col, light, cam_pos)
        } else {
            Vec4::ZERO
        };

        let width = fb.width as usize;
        let depth_test = fb.depth_test;

        // Per-triangle constants hoisted out of the fragment loop: perspective
        // divisors, window depths and the material parameters that would
        // otherwise be reloaded for every fragment.
        let iw0 = sv0.inv_w;
        let iw1 = sv1.inv_w;
        let iw2 = sv2.inv_w;
        let z0 = sv0.screen.z;
        let z1 = sv1.screen.z;
        let z2 = sv2.screen.z;
        let n0 = sv0.world_normal;
        let n1 = sv1.world_normal;
        let n2 = sv2.world_normal;
        let pos0 = sv0.world_pos;
        let pos1 = sv1.world_pos;
        let pos2 = sv2.world_pos;
        let col0 = sv0.color;
        let col1 = sv1.color;
        let col2 = sv2.color;
        let uv0 = sv0.uv;
        let uv1 = sv1.uv;
        let uv2 = sv2.uv;
        let light = *light;
        let specular_power = self.specular_power;
        let specular_intensity = self.specular_intensity;

        let min_x_i = min_x as i32;
        let max_x_i = max_x as i32;

        for y in min_y..=max_y {
            let py = y as f32 + 0.5;

            // Edge functions at the start of the row. The x-dependent term is
            // incremented in f64 along the scanline (exact for the integer
            // steps while coordinates stay in f32 range) and rounded to f32
            // per pixel; the equivalence test compares the result against
            // direct f32 evaluation, extreme coordinates included.
            let a0 = dx12 * (py - sv1.screen.y);
            let a1 = dx20 * (py - sv2.screen.y);
            let a2 = dx01 * (py - sv0.screen.y);
            let base_d0 = (min_x as f32 + 0.5) as f64 - sv1.screen.x as f64;
            let base_d1 = (min_x as f32 + 0.5) as f64 - sv2.screen.x as f64;
            let base_d2 = (min_x as f32 + 0.5) as f64 - sv0.screen.x as f64;

            // y terms of the canonical edge functions; the x terms are
            // evaluated per pixel from the same origin in every triangle.
            let ey0 = py - edge0.oy;
            let ey1 = py - edge1.oy;
            let ey2 = py - edge2.oy;

            // Each edge function is monotonic along x (the f64 accumulator is
            // exact for integer steps and f32 rounding is monotonic), so the
            // set of pixels passing `w >= -eps_edge` is an interval. Solve each
            // edge conservatively in f64 with an explicit f32 rounding-error
            // margin and only walk the intersection of the three intervals
            // instead of testing every pixel of the bounding box. The exact
            // per-pixel test below is kept, so the conservative interval may
            // be wider than the true span but can never skip a passing pixel.
            let mut x_lo = min_x_i;
            let mut x_hi = max_x_i;
            // Narrow rows barely benefit from span narrowing: the per-row
            // solve costs about as much as the few pixels it can skip.
            if max_x_i - min_x_i >= 16 {
                for (&(a, dy, base_d), edge) in [
                    (a0, dy12, base_d0),
                    (a1, dy20, base_d1),
                    (a2, dy01, base_d2),
                ]
                .iter()
                .zip([edge0, edge1, edge2])
                {
                    // The solve below bounds the edge's own-direction value
                    // from below. A non-owner is covered on the opposite side
                    // (`w_canonical < -eps`), so narrowing it with this
                    // interval could skip passing pixels; only owners are
                    // narrowed.
                    if !edge.owns {
                        continue;
                    }
                    let q_lo = (base_d + (x_lo - min_x_i) as f64).abs();
                    let q_hi = (base_d + (x_hi - min_x_i) as f64).abs();
                    let q_max = q_lo.max(q_hi);
                    // `w = a - dy * d` cancels two products, so the per-pixel
                    // tolerance grows with their magnitudes (see
                    // `edge_epsilon`). The interval solve must use at least
                    // that tolerance or it could skip a now-passing pixel.
                    let eps = -(EDGE_EPSILON as f64
                        + EDGE_ROUNDING_SLACK as f64
                            * f32::EPSILON as f64
                            * (a.abs() as f64 + (dy.abs() as f64) * (q_max + 1.0)));
                    if dy == 0.0 {
                        if (a as f64) < eps {
                            x_lo = 1;
                            x_hi = 0;
                            break;
                        }
                        continue;
                    }
                    // |w - (a - dy*q)| bounded by a few f32 roundings; using
                    // f32::EPSILON (twice a half-ulp) keeps this margin generous.
                    let margin = f32::EPSILON as f64
                        * (3.0 * (dy.abs() as f64) * (q_max + 1.0) + (a.abs() as f64))
                        + 1e-4;
                    let q_star = (a as f64 - eps + margin) / dy as f64;
                    let x_star = q_star - base_d + min_x_i as f64;
                    if dy > 0.0 {
                        // Decreasing edge: passing pixels form a prefix.
                        let cutoff = x_star.floor();
                        if cutoff < x_lo as f64 {
                            x_lo = 1;
                            x_hi = 0;
                            break;
                        }
                        if cutoff < x_hi as f64 {
                            x_hi = cutoff as i32;
                        }
                    } else {
                        // Increasing edge: passing pixels form a suffix.
                        let cutoff = x_star.ceil();
                        if cutoff > x_hi as f64 {
                            x_lo = 1;
                            x_hi = 0;
                            break;
                        }
                        if cutoff > x_lo as f64 {
                            x_lo = cutoff as i32;
                        }
                    }
                }
            }
            if x_lo > x_hi {
                continue;
            }

            let mut d0 = base_d0 + (x_lo - min_x_i) as f64;
            let mut d1 = base_d1 + (x_lo - min_x_i) as f64;
            let mut d2 = base_d2 + (x_lo - min_x_i) as f64;

            for x in x_lo..=x_hi {
                let px = x as f32 + 0.5;

                // Canonical edge functions: same origin, same direction and
                // same operations in both triangles sharing an edge, so the
                // two values are bit-identical with opposite signs.
                let t0 = edge0.dx * ey0;
                let u0 = edge0.dy * (px - edge0.ox);
                let t1 = edge1.dx * ey1;
                let u1 = edge1.dy * (px - edge1.ox);
                let t2 = edge2.dx * ey2;
                let u2 = edge2.dy * (px - edge2.ox);
                let wc0 = t0 - u0;
                let wc1 = t1 - u1;
                let wc2 = t2 - u2;

                // Barycentric edge functions, incremental along x. `p*` is the
                // x-dependent product cancelling against `a*` in `w*`; both
                // feed the per-edge tolerance.
                let p0 = dy12 * (d0 as f32);
                let p1 = dy20 * (d1 as f32);
                let p2 = dy01 * (d2 as f32);
                let w0 = a0 - p0;
                let w1 = a1 - p1;
                let w2 = a2 - p2;
                d0 += 1.0;
                d1 += 1.0;
                d2 += 1.0;

                // Sub-pixel barycentric check on the canonical values: the
                // owner takes the tolerance band `w >= -eps` and the other
                // triangle takes `w < -eps`, so a shared-edge pixel is owned
                // by exactly one of them (see `canonical_edge_covers`).
                if !canonical_edge_covers(wc0, edge_epsilon(t0, u0), edge0.owns)
                    || !canonical_edge_covers(wc1, edge_epsilon(t1, u1), edge1.owns)
                    || !canonical_edge_covers(wc2, edge_epsilon(t2, u2), edge2.owns)
                {
                    continue;
                }

                stats.fragments_processed += 1;

                let lambda0 = w0 * inv_area;
                let lambda1 = w1 * inv_area;
                let lambda2 = w2 * inv_area;

                // Perspective weights shared by every interpolant below.
                let p0 = iw0 * lambda0;
                let p1 = iw1 * lambda1;
                let p2 = iw2 * lambda2;

                // Perspective-correct interpolation: 1/w
                let inv_w = p0 + p1 + p2;
                // A NaN sum (inf * 0 weights) fails every comparison, so it
                // must be rejected explicitly; an infinite sum is equally
                // degenerate.
                if !inv_w.is_finite() || inv_w <= 0.0 {
                    continue;
                }
                let w = 1.0 / inv_w;

                // Window depth is affine in window space, unlike attributes:
                // GL interpolates the projected z linearly with the plain
                // barycentric weights. Interpolating it perspective-correctly
                // as `(z/w)*w` would weight each vertex by `lambda_i/w_i` and
                // can leave [0, 1] although every vertex depth is inside it.
                let depth = lambda0 * z0 + lambda1 * z1 + lambda2 * z2;
                // inf * 0 can still produce a non-finite depth with a finite
                // positive 1/w; never let it reach the depth buffer, where
                // `DepthTest::Always` would accept and store it.
                if !depth.is_finite() {
                    continue;
                }

                // Fused depth test and write: compare once against the raw depth
                // buffer instead of testing and then testing again on write.
                let idx = y as usize * width + x as usize;
                let current_depth = fb.depth_buffer[idx];
                let passes = match depth_test {
                    DepthTest::Less => depth < current_depth,
                    DepthTest::LessEqual => depth <= current_depth,
                    DepthTest::Always | DepthTest::None => true,
                };
                if !passes {
                    continue;
                }

                let final_color = match self.shading_model {
                    ShadingModel::Flat => flat_color,
                    ShadingModel::Gouraud => {
                        let c_over_w = color0 * p0 + color1 * p1 + color2 * p2;
                        c_over_w * w
                    }
                    ShadingModel::Phong => {
                        let n_over_w = n0 * p0 + n1 * p1 + n2 * p2;
                        let normal = (n_over_w * w).normalize();

                        let p_over_w = pos0 * p0 + pos1 * p1 + pos2 * p2;
                        let world_pos = p_over_w * w;

                        let c_over_w = col0 * p0 + col1 * p1 + col2 * p2;
                        let base_color = c_over_w * w;

                        let (base_color, normal) = if T::ACTIVE {
                            let uv_over_w = uv0 * p0 + uv1 * p1 + uv2 * p2;
                            let uv = uv_over_w * w;
                            texturing.apply(uv, normal, base_color)
                        } else {
                            (base_color, normal)
                        };

                        shade_fragment_with(
                            world_pos,
                            normal,
                            base_color,
                            &light,
                            cam_pos,
                            specular_power,
                            specular_intensity,
                        )
                    }
                    ShadingModel::Wireframe => unreachable!(),
                };

                let pixel_color = vec4_to_u32(final_color);
                fb.color_buffer[idx] = pixel_color;
                if depth_test != DepthTest::None {
                    fb.depth_buffer[idx] = depth;
                }
                stats.fragments_passed += 1;
            }
        }

        stats.triangles_rendered += 1;
        true
    }

    /// Evaluates Blinn-Phong lighting: ambient + diffuse + specular.
    #[inline]
    fn shade_fragment(
        &self,
        world_pos: Vec3,
        normal: Vec3,
        base_color: Vec4,
        light: &LightSetup,
        cam_pos: Vec3,
    ) -> Vec4 {
        shade_fragment_with(
            world_pos,
            normal,
            base_color,
            light,
            cam_pos,
            self.specular_power,
            self.specular_intensity,
        )
    }

    /// Draws wireframe edges of a triangle using Bresenham line algorithm.
    fn draw_wireframe_triangle(
        &self,
        fb: &mut FrameBuffer,
        sv0: &ScreenVertex,
        sv1: &ScreenVertex,
        sv2: &ScreenVertex,
        stats: &mut RasterizerStats,
    ) {
        let p0 = (sv0.screen.x.round() as i32, sv0.screen.y.round() as i32, sv0.screen.z);
        let p1 = (sv1.screen.x.round() as i32, sv1.screen.y.round() as i32, sv1.screen.z);
        let p2 = (sv2.screen.x.round() as i32, sv2.screen.y.round() as i32, sv2.screen.z);

        draw_bresenham_line(fb, p0.0, p0.1, p0.2, p1.0, p1.1, p1.2, self.wireframe_color, stats);
        draw_bresenham_line(fb, p1.0, p1.1, p1.2, p2.0, p2.1, p2.2, self.wireframe_color, stats);
        draw_bresenham_line(fb, p2.0, p2.1, p2.2, p0.0, p0.1, p0.2, self.wireframe_color, stats);
    }
}

/// Restores the scratch buffer and active textures taken by
/// [`Rasterizer::draw_mesh`] when the draw ends - on the normal path and while
/// a panic unwinds.
struct DrawRestore<'a> {
    rasterizer: &'a mut Rasterizer,
    scratch: Vec<TransformedVertex>,
    texture: Option<Texture>,
    normal_map: Option<Texture>,
}

impl Drop for DrawRestore<'_> {
    fn drop(&mut self) {
        self.rasterizer.scratch = std::mem::take(&mut self.scratch);
        self.rasterizer.active_texture = self.texture.take();
        self.rasterizer.active_normal_map = self.normal_map.take();
    }
}

/// Evaluates Blinn-Phong lighting with the material parameters passed by value,
/// so the fragment loop keeps them in registers instead of reloading them from
/// the rasterizer for every pixel.
#[inline]
fn shade_fragment_with(
    world_pos: Vec3,
    normal: Vec3,
    base_color: Vec4,
    light: &LightSetup,
    cam_pos: Vec3,
    specular_power: f32,
    specular_intensity: f32,
) -> Vec4 {
    // Already-unit normals (interpolated or transformed per vertex) skip the
    // square root; only normals that drifted are re-normalized.
    let n = normalize_guarded(normal);

    let l = light.dir;

    let v = {
        let diff = cam_pos - world_pos;
        if diff.length_squared() > 1e-6 {
            diff.normalize()
        } else {
            Vec3::new(0.0, 0.0, 1.0)
        }
    };

    // Ambient component
    let ambient = light.ambient;

    // Diffuse component: (N · L)
    let n_dot_l = n.dot(&l).max(0.0);
    let diffuse = light.color * (n_dot_l * light.diffuse_scale);

    // Specular component (Blinn-Phong): (N · H)^shininess
    let mut specular = Vec3::ZERO;
    if n_dot_l > 0.0 {
        let h = (l + v).normalize();
        let n_dot_h = n.dot(&h).max(0.0);
        let spec_factor = n_dot_h.powf(specular_power) * specular_intensity;
        specular = light.color * spec_factor;
    }

    let surf_rgb = base_color.xyz();
    let r = (ambient.x + diffuse.x) * surf_rgb.x + specular.x;
    let g = (ambient.y + diffuse.y) * surf_rgb.y + specular.y;
    let b = (ambient.z + diffuse.z) * surf_rgb.z + specular.z;

    Vec4::new(
        r.clamp(0.0, 1.0),
        g.clamp(0.0, 1.0),
        b.clamp(0.0, 1.0),
        base_color.w.clamp(0.0, 1.0),
    )
}

/// Helper struct for vertex during geometry clipping and coordinate transformation.
#[derive(Debug, Clone, Copy)]
pub struct TransformedVertex {
    pub clip_pos: Vec4,
    pub world_pos: Vec3,
    pub world_normal: Vec3,
    pub uv: Vec2,
    pub color: Vec4,
}

/// Helper struct for vertex projected into screen coordinates.
#[derive(Debug, Clone, Copy)]
pub struct ScreenVertex {
    pub screen: Vec3,
    pub inv_w: f32,
    pub world_pos: Vec3,
    pub world_normal: Vec3,
    pub uv: Vec2,
    pub color: Vec4,
}

/// True when every component of `v` is finite.
#[inline]
fn finite_vec3(v: Vec3) -> bool {
    v.x.is_finite() && v.y.is_finite() && v.z.is_finite()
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
/// screen coordinates where f32 cancellation (ulp ~0.06 at 10^6) dwarfs an
/// absolute epsilon.
#[inline(always)]
fn edge_epsilon(term_a: f32, term_b: f32) -> f32 {
    EDGE_EPSILON + EDGE_ROUNDING_SLACK * (term_a.abs() + term_b.abs()) * f32::EPSILON
}

/// Pixel coverage of one edge under the OpenGL top-left fill rule.
///
/// The pre-canonical rule, kept for the test-only reference implementation and
/// the mutation control: `w` is this triangle's own edge function, so the two
/// triangles sharing an edge evaluate it from different origins and the values
/// are not exact negations. The production path uses
/// [`canonical_edge_covers`].
#[cfg(test)]
#[inline(always)]
fn edge_covers(w: f32, eps: f32, top_left: bool) -> bool {
    if top_left {
        w >= -eps
    } else {
        w > eps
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
#[inline(always)]
fn is_top_left_edge(dx: f32, dy: f32) -> bool {
    dy < 0.0 || (dy == 0.0 && dx > 0.0)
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

/// Coverage of one edge evaluated in its canonical (top-left) direction.
///
/// `w` is the canonical edge function, positive on the side the owner covers.
/// Both triangles sharing an edge compute the same `w`, so the owner
/// (`owns == true`) takes `w >= -eps` while the other takes `w < -eps`:
/// exactly one of the two covers every pixel, with no crack and no
/// double-coverage. This is the GL top-left fill rule with the tolerance band
/// assigned to the owner.
#[inline(always)]
fn canonical_edge_covers(w: f32, eps: f32, owns: bool) -> bool {
    if owns {
        w >= -eps
    } else {
        w < -eps
    }
}

/// Normalizes `v` unless it is already exactly unit length; degenerate vectors
/// fall back to up.
#[inline]
fn normalize_guarded(v: Vec3) -> Vec3 {
    let len_sq = v.length_squared();
    if len_sq > 1e-6 {
        if len_sq != 1.0 {
            // Same arithmetic as `Vec3::normalize` so results are unchanged.
            v / len_sq.sqrt()
        } else {
            v
        }
    } else {
        Vec3::UP
    }
}

/// Texture dimensions precomputed in every representation the sampler needs,
/// so the fragment loop does not repeat integer-to-float conversions.
#[derive(Debug, Clone, Copy)]
struct TexDims {
    width: u32,
    height: u32,
    width_f: f32,
    height_f: f32,
    width_i: i64,
    height_i: i64,
}

impl TexDims {
    #[inline]
    fn new(width: u32, height: u32) -> Self {
        Self {
            width,
            height,
            width_f: width as f32,
            height_f: height as f32,
            width_i: width as i64,
            height_i: height as i64,
        }
    }
}

/// Bilinear texture sampler specialized to a texture's storage format, so the
/// per-texel format match happens once when the sampler is built instead of
/// once per texel fetch.
#[derive(Debug, Clone, Copy)]
enum BilinearSampler<'a> {
    Rgba8 {
        data: &'a [u8],
        dims: TexDims,
    },
    Rgb8 {
        data: &'a [u8],
        dims: TexDims,
    },
    R8 {
        data: &'a [u8],
        dims: TexDims,
    },
    /// Empty data or an unsupported format: always samples as opaque white.
    Constant,
}

impl<'a> BilinearSampler<'a> {
    fn from_texture(tex: &'a Texture) -> Self {
        if tex.width == 0 || tex.height == 0 || tex.data.is_empty() {
            return Self::Constant;
        }
        let dims = TexDims::new(tex.width, tex.height);
        match tex.format {
            TextureFormat::RGBA8 => Self::Rgba8 {
                data: &tex.data,
                dims,
            },
            TextureFormat::RGB8 => Self::Rgb8 {
                data: &tex.data,
                dims,
            },
            TextureFormat::R8 => Self::R8 {
                data: &tex.data,
                dims,
            },
            _ => Self::Constant,
        }
    }

    /// Bilinear sample with repeat wrapping; identical results to
    /// `Texture::sample_bilinear`.
    #[inline(always)]
    fn sample_bilinear(&self, u: f32, v: f32) -> Vec4 {
        match *self {
            Self::Constant => Vec4::ONE,
            Self::Rgba8 { data, dims } => {
                let (x0, y0, x1, y1, frac_x, frac_y) = bilinear_coords(u, v, dims);
                let c00 = rgba8_texel(data, dims.width, x0, y0);
                let c10 = rgba8_texel(data, dims.width, x1, y0);
                let c01 = rgba8_texel(data, dims.width, x0, y1);
                let c11 = rgba8_texel(data, dims.width, x1, y1);
                bilinear_mix(c00, c10, c01, c11, frac_x, frac_y)
            }
            Self::Rgb8 { data, dims } => {
                let (x0, y0, x1, y1, frac_x, frac_y) = bilinear_coords(u, v, dims);
                let c00 = rgb8_texel(data, dims.width, x0, y0);
                let c10 = rgb8_texel(data, dims.width, x1, y0);
                let c01 = rgb8_texel(data, dims.width, x0, y1);
                let c11 = rgb8_texel(data, dims.width, x1, y1);
                bilinear_mix(c00, c10, c01, c11, frac_x, frac_y)
            }
            Self::R8 { data, dims } => {
                let (x0, y0, x1, y1, frac_x, frac_y) = bilinear_coords(u, v, dims);
                let c00 = r8_texel(data, dims.width, x0, y0);
                let c10 = r8_texel(data, dims.width, x1, y0);
                let c01 = r8_texel(data, dims.width, x0, y1);
                let c11 = r8_texel(data, dims.width, x1, y1);
                bilinear_mix(c00, c10, c01, c11, frac_x, frac_y)
            }
        }
    }
}

/// Computes the four wrapped texel coordinates and the fractional weights.
#[inline(always)]
fn bilinear_coords(u: f32, v: f32, dims: TexDims) -> (u32, u32, u32, u32, f32, f32) {
    // Match `Texture::sample_bilinear`: non-finite coordinates sample at 0.
    let u = if u.is_finite() { u } else { 0.0 };
    let v = if v.is_finite() { v } else { 0.0 };

    let u_wrapped = u.rem_euclid(1.0);
    let v_wrapped = v.rem_euclid(1.0);

    let fx = u_wrapped * dims.width_f - 0.5;
    let fy = v_wrapped * dims.height_f - 0.5;

    let x0 = (fx.floor() as i64).rem_euclid(dims.width_i) as u32;
    let y0 = (fy.floor() as i64).rem_euclid(dims.height_i) as u32;
    let x1 = (x0 + 1) % dims.width;
    let y1 = (y0 + 1) % dims.height;

    let frac_x = fx - fx.floor();
    let frac_y = fy - fy.floor();

    (x0, y0, x1, y1, frac_x, frac_y)
}

/// Reads one RGBA8 texel exactly like `Texture::get_pixel_vec4`.
#[inline(always)]
fn rgba8_texel(data: &[u8], width: u32, x: u32, y: u32) -> Vec4 {
    let idx = (y * width + x) as usize;
    let offset = idx * 4;
    if offset + 3 < data.len() {
        Vec4::new(
            data[offset] as f32 / 255.0,
            data[offset + 1] as f32 / 255.0,
            data[offset + 2] as f32 / 255.0,
            data[offset + 3] as f32 / 255.0,
        )
    } else {
        Vec4::ONE
    }
}

/// Reads one RGB8 texel exactly like `Texture::get_pixel_vec4`.
#[inline(always)]
fn rgb8_texel(data: &[u8], width: u32, x: u32, y: u32) -> Vec4 {
    let idx = (y * width + x) as usize;
    let offset = idx * 3;
    if offset + 2 < data.len() {
        Vec4::new(
            data[offset] as f32 / 255.0,
            data[offset + 1] as f32 / 255.0,
            data[offset + 2] as f32 / 255.0,
            1.0,
        )
    } else {
        Vec4::ONE
    }
}

/// Reads one R8 texel exactly like `Texture::get_pixel_vec4`.
#[inline(always)]
fn r8_texel(data: &[u8], width: u32, x: u32, y: u32) -> Vec4 {
    let idx = (y * width + x) as usize;
    if idx < data.len() {
        let val = data[idx] as f32 / 255.0;
        Vec4::new(val, val, val, 1.0)
    } else {
        Vec4::ONE
    }
}

#[inline(always)]
fn bilinear_mix(c00: Vec4, c10: Vec4, c01: Vec4, c11: Vec4, frac_x: f32, frac_y: f32) -> Vec4 {
    let top = lerp_vec4(c00, c10, frac_x);
    let bottom = lerp_vec4(c01, c11, frac_x);
    lerp_vec4(top, bottom, frac_y)
}

#[inline(always)]
fn lerp_vec4(a: Vec4, b: Vec4, t: f32) -> Vec4 {
    Vec4::new(
        a.x + (b.x - a.x) * t,
        a.y + (b.y - a.y) * t,
        a.z + (b.z - a.z) * t,
        a.w + (b.w - a.w) * t,
    )
}

/// Per-fragment texturing for Phong shading. The implementation is chosen once
/// per triangle, so the fragment loop has no Option or texture-format branching.
trait PhongTexturing {
    /// Whether UV coordinates are consumed by this configuration.
    const ACTIVE: bool;

    fn apply(&self, uv: Vec2, normal: Vec3, base_color: Vec4) -> (Vec4, Vec3);
}

struct NoTexturing;

impl PhongTexturing for NoTexturing {
    const ACTIVE: bool = false;

    #[inline(always)]
    fn apply(&self, _uv: Vec2, normal: Vec3, base_color: Vec4) -> (Vec4, Vec3) {
        (base_color, normal)
    }
}

struct TextureOnly<'a>(BilinearSampler<'a>);

impl PhongTexturing for TextureOnly<'_> {
    const ACTIVE: bool = true;

    #[inline(always)]
    fn apply(&self, uv: Vec2, normal: Vec3, base_color: Vec4) -> (Vec4, Vec3) {
        let tex = self.0.sample_bilinear(uv.x, uv.y);
        (
            Vec4::new(
                base_color.x * tex.x,
                base_color.y * tex.y,
                base_color.z * tex.z,
                base_color.w * tex.w,
            ),
            normal,
        )
    }
}

struct NormalOnly<'a>(BilinearSampler<'a>);

impl PhongTexturing for NormalOnly<'_> {
    const ACTIVE: bool = true;

    #[inline(always)]
    fn apply(&self, uv: Vec2, normal: Vec3, base_color: Vec4) -> (Vec4, Vec3) {
        let n_sampled = self.0.sample_bilinear(uv.x, uv.y);
        let bump = Vec3::new(
            n_sampled.x * 2.0 - 1.0,
            n_sampled.y * 2.0 - 1.0,
            (n_sampled.z * 2.0 - 1.0).max(0.1),
        );
        (base_color, (normal + bump * 0.5).normalize())
    }
}

struct TextureAndNormal<'a> {
    texture: BilinearSampler<'a>,
    normal_map: BilinearSampler<'a>,
}

impl PhongTexturing for TextureAndNormal<'_> {
    const ACTIVE: bool = true;

    #[inline(always)]
    fn apply(&self, uv: Vec2, normal: Vec3, base_color: Vec4) -> (Vec4, Vec3) {
        let tex = self.texture.sample_bilinear(uv.x, uv.y);
        let base_color = Vec4::new(
            base_color.x * tex.x,
            base_color.y * tex.y,
            base_color.z * tex.z,
            base_color.w * tex.w,
        );
        let n_sampled = self.normal_map.sample_bilinear(uv.x, uv.y);
        let bump = Vec3::new(
            n_sampled.x * 2.0 - 1.0,
            n_sampled.y * 2.0 - 1.0,
            (n_sampled.z * 2.0 - 1.0).max(0.1),
        );
        (base_color, (normal + bump * 0.5).normalize())
    }
}

/// Linearly interpolates two TransformedVertices during near plane clipping.
fn lerp_transformed(a: &TransformedVertex, b: &TransformedVertex, t: f32) -> TransformedVertex {
    TransformedVertex {
        clip_pos: a.clip_pos + (b.clip_pos - a.clip_pos) * t,
        world_pos: a.world_pos.lerp(&b.world_pos, t),
        world_normal: a.world_normal.lerp(&b.world_normal, t).normalize(),
        uv: a.uv + (b.uv - a.uv) * t,
        color: a.color + (b.color - a.color) * t,
    }
}

/// Extracts camera eye position in world space from view matrix.
pub fn extract_camera_position(view_matrix: &Mat4) -> Vec3 {
    let m = &view_matrix.m;
    Vec3::new(
        -(m[0] * m[12] + m[1] * m[13] + m[2] * m[14]),
        -(m[4] * m[12] + m[5] * m[13] + m[6] * m[14]),
        -(m[8] * m[12] + m[9] * m[13] + m[10] * m[14]),
    )
}

/// Clips a depth-carrying line segment to the inclusive pixel rectangle
/// `0..=max_x` × `0..=max_y` (Liang-Barsky in f64).
///
/// Returns the clipped endpoints with their depth, or `None` when the segment
/// misses the rectangle. Endpoints already inside are returned unchanged, so
/// the common case is bit-exact.
#[allow(clippy::too_many_arguments)]
fn clip_line_to_rect(
    x0: i32,
    y0: i32,
    z0: f32,
    x1: i32,
    y1: i32,
    z1: f32,
    max_x: i32,
    max_y: i32,
) -> Option<(i32, i32, f32, i32, i32, f32)> {
    if max_x < 0 || max_y < 0 {
        return None;
    }
    let (dx, dy) = (x1 as f64 - x0 as f64, y1 as f64 - y0 as f64);
    let (mut t0, mut t1) = (0.0f64, 1.0f64);
    for (p, q) in [
        (-dx, x0 as f64),
        (dx, max_x as f64 - x0 as f64),
        (-dy, y0 as f64),
        (dy, max_y as f64 - y0 as f64),
    ] {
        if p == 0.0 {
            if q < 0.0 {
                return None;
            }
            continue;
        }
        let r = q / p;
        if p < 0.0 {
            t0 = t0.max(r);
        } else {
            t1 = t1.min(r);
        }
        if t0 > t1 {
            return None;
        }
    }
    let at = |t: f64| {
        (
            (x0 as f64 + dx * t).round() as i32,
            (y0 as f64 + dy * t).round() as i32,
            (z0 as f64 + (z1 as f64 - z0 as f64) * t) as f32,
        )
    };
    let (ax, ay, az) = at(t0);
    let (bx, by, bz) = at(t1);
    Some((ax, ay, az, bx, by, bz))
}

/// Bresenham line rasterization algorithm with depth interpolation.
#[allow(clippy::too_many_arguments)]
pub fn draw_bresenham_line(
    fb: &mut FrameBuffer,
    x0: i32,
    y0: i32,
    z0: f32,
    x1: i32,
    y1: i32,
    z1: f32,
    color: u32,
    stats: &mut RasterizerStats,
) {
    // Clip before walking: the loop is linear in the segment length, and
    // screen coordinates cast from huge projections saturate near i32::MAX,
    // i.e. billions of iterations per edge for pixels that are all off-screen.
    let Some((x0, y0, z0, x1, y1, z1)) = clip_line_to_rect(
        x0,
        y0,
        z0,
        x1,
        y1,
        z1,
        fb.width as i32 - 1,
        fb.height as i32 - 1,
    ) else {
        return;
    };
    let dx = (x1 - x0).abs();
    let dy = -(y1 - y0).abs();
    let sx = if x0 < x1 { 1 } else { -1 };
    let sy = if y0 < y1 { 1 } else { -1 };
    let mut err = dx + dy;

    let mut curr_x = x0;
    let mut curr_y = y0;
    let total_steps = dx.max(-dy);
    let mut step = 0;

    loop {
        let t = if total_steps > 0 { step as f32 / total_steps as f32 } else { 0.0 };
        let z = z0 + (z1 - z0) * t;

        if curr_x >= 0 && curr_x < fb.width as i32 && curr_y >= 0 && curr_y < fb.height as i32 {
            stats.fragments_processed += 1;
            // Bias depth slightly by -1e-4 so wireframe lines sit cleanly on top of triangle surfaces
            if z.is_finite() && fb.set_pixel(curr_x as u32, curr_y as u32, color, z - 0.0001) {
                stats.fragments_passed += 1;
            }
        }

        if curr_x == x1 && curr_y == y1 {
            break;
        }

        let e2 = 2 * err;
        if e2 >= dy {
            err += dy;
            curr_x += sx;
        }
        if e2 <= dx {
            err += dx;
            curr_y += sy;
        }
        step += 1;
    }
}

/// Software rasterization render pass implementing `crate::pass::RenderPass`.
pub struct SoftwareRasterPass {
    enabled: bool,
    framebuffer: RwLock<FrameBuffer>,
    rasterizer: RwLock<Rasterizer>,
}

impl SoftwareRasterPass {
    pub fn new(width: u32, height: u32) -> Self {
        Self {
            enabled: true,
            framebuffer: RwLock::new(FrameBuffer::new(width, height)),
            rasterizer: RwLock::new(Rasterizer::new()),
        }
    }

    pub fn new_with(framebuffer: FrameBuffer, rasterizer: Rasterizer) -> Self {
        Self {
            enabled: true,
            framebuffer: RwLock::new(framebuffer),
            rasterizer: RwLock::new(rasterizer),
        }
    }

    pub fn framebuffer(&self) -> &RwLock<FrameBuffer> {
        &self.framebuffer
    }

    pub fn rasterizer(&self) -> &RwLock<Rasterizer> {
        &self.rasterizer
    }

    /// Exports the current frame to disk as an uncompressed 24-bit BMP image.
    pub fn export_frame_bmp(&self, path: &Path) -> std::io::Result<()> {
        self.framebuffer.read().save_bmp(path)
    }

    /// Exports the current frame to disk as a binary PPM image.
    pub fn export_frame_ppm(&self, path: &Path) -> std::io::Result<()> {
        self.framebuffer.read().save_ppm(path)
    }

    /// Sets the active texture on the rasterizer.
    pub fn set_texture(&self, texture: Option<Texture>) {
        self.rasterizer.write().set_active_texture(texture);
    }

    /// Sets the active normal map on the rasterizer.
    pub fn set_normal_map(&self, normal_map: Option<Texture>) {
        self.rasterizer.write().set_active_normal_map(normal_map);
    }
}

impl RenderPass for SoftwareRasterPass {
    fn pass_type(&self) -> RenderPassType {
        RenderPassType::SoftwareRaster
    }

    fn is_enabled(&self) -> bool {
        self.enabled
    }

    fn set_enabled(&mut self, enabled: bool) {
        self.enabled = enabled;
    }

    fn execute(&self, renderer: &Renderer) {
        if !self.enabled {
            return;
        }

        // Retrieve camera or default
        let (view_matrix, proj_matrix) = if let Some(mut camera) = renderer.get_camera(0) {
            if camera.view_matrix == Mat4::identity() && camera.projection_matrix == Mat4::identity() {
                camera.update();
            }
            (camera.view_matrix, camera.projection_matrix)
        } else {
            let mut default_cam = Camera::new_perspective(
                Vec3::new(0.0, 0.0, -5.0),
                60.0f32.to_radians(),
                0.1,
                1000.0,
            );
            default_cam.update();
            (default_cam.view_matrix, default_cam.projection_matrix)
        };

        // Determine directional light
        let (light_dir, light_color) = renderer.with_lights(|lights| {
            let dir_light = lights.iter().find(|l| l.enabled && l.light_type == LightType::Directional);
            if let Some(light) = dir_light {
                (-light.direction, light.color * light.intensity)
            } else if let Some(light) = lights.first() {
                (-light.direction, light.color * light.intensity)
            } else {
                (Vec3::new(0.5, 1.0, 0.5).normalize(), Vec3::ONE)
            }
        });

        let clear_color = vec4_to_u32(renderer.get_config().clear_color);
        let mut fb = self.framebuffer.write();
        fb.clear(clear_color, 1.0);

        let mut rasterizer = self.rasterizer.write();
        renderer.for_each_mesh(|mesh| {
            rasterizer.draw_mesh(
                &mut fb,
                &mesh.vertex_buffer.vertices,
                &mesh.index_buffer.indices,
                &Mat4::identity(),
                &view_matrix,
                &proj_matrix,
                light_dir,
                light_color,
            );
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::camera::Camera;
    use crate::light::Light;
    use crate::mesh::{Mesh, Vertex};
    use crate::renderer::{RenderConfig, Renderer};
    use std::fs::File;
    use std::io::Read;

    #[test]
    fn test_framebuffer_creation_clear_and_pixels() {
        let mut fb = FrameBuffer::new(64, 32);
        assert_eq!(fb.width(), 64);
        assert_eq!(fb.height(), 32);

        let clear_color = rgba_to_u32(12, 34, 56, 255);
        fb.clear(clear_color, 0.75);

        assert_eq!(fb.get_pixel(0, 0), clear_color);
        assert_eq!(fb.get_pixel(63, 31), clear_color);
        assert!((fb.get_depth(0, 0) - 0.75).abs() < 1e-6);
        assert!((fb.get_depth(63, 31) - 0.75).abs() < 1e-6);

        // Out of bounds check
        assert_eq!(fb.get_pixel(100, 100), 0);
        assert_eq!(fb.get_depth(100, 100), f32::INFINITY);
        assert!(!fb.set_pixel(100, 100, 0xFFFFFFFF, 0.1));
    }

    #[test]
    fn test_depth_testing_less_and_less_equal() {
        let mut fb = FrameBuffer::new(10, 10);
        fb.clear(0, 1.0);
        fb.set_depth_test(DepthTest::Less);

        let red = rgba_to_u32(255, 0, 0, 255);
        let blue = rgba_to_u32(0, 0, 255, 255);

        // Initial write at z = 0.5 passes
        assert!(fb.set_pixel(5, 5, red, 0.5));
        assert_eq!(fb.get_pixel(5, 5), red);
        assert!((fb.get_depth(5, 5) - 0.5).abs() < 1e-6);

        // Deeper pixel at z = 0.8 fails
        assert!(!fb.set_pixel(5, 5, blue, 0.8));
        assert_eq!(fb.get_pixel(5, 5), red);

        // Equal pixel at z = 0.5 fails with DepthTest::Less
        assert!(!fb.set_pixel(5, 5, blue, 0.5));
        assert_eq!(fb.get_pixel(5, 5), red);

        // Switch to LessEqual: equal depth passes
        fb.set_depth_test(DepthTest::LessEqual);
        assert!(fb.set_pixel(5, 5, blue, 0.5));
        assert_eq!(fb.get_pixel(5, 5), blue);

        // Closer pixel at z = 0.2 passes
        let green = rgba_to_u32(0, 255, 0, 255);
        assert!(fb.set_pixel(5, 5, green, 0.2));
        assert_eq!(fb.get_pixel(5, 5), green);
        assert!((fb.get_depth(5, 5) - 0.2).abs() < 1e-6);
    }

    #[test]
    fn test_save_ppm_and_save_bmp_format() {
        let dir = std::env::temp_dir().join("ow_test_rasterizer_export");
        let ppm_path = dir.join("test_frame.ppm");
        let bmp_path = dir.join("test_frame.bmp");

        let mut fb = FrameBuffer::new(8, 4);
        fb.clear(rgba_to_u32(0, 0, 0, 255), 1.0);

        // Draw RGB pattern
        fb.set_pixel_no_depth(0, 0, rgba_to_u32(255, 0, 0, 255)); // Red
        fb.set_pixel_no_depth(1, 0, rgba_to_u32(0, 255, 0, 255)); // Green
        fb.set_pixel_no_depth(2, 0, rgba_to_u32(0, 0, 255, 255)); // Blue

        // Save PPM
        fb.save_ppm(&ppm_path).expect("Failed to save PPM");
        assert!(ppm_path.exists());

        let mut ppm_bytes = Vec::new();
        File::open(&ppm_path)
            .unwrap()
            .read_to_end(&mut ppm_bytes)
            .unwrap();
        assert!(ppm_bytes.starts_with(b"P6\n8 4\n255\n"));

        // Save BMP
        fb.save_bmp(&bmp_path).expect("Failed to save BMP");
        assert!(bmp_path.exists());

        let mut bmp_bytes = Vec::new();
        File::open(&bmp_path)
            .unwrap()
            .read_to_end(&mut bmp_bytes)
            .unwrap();

        // Check BMP file header
        assert_eq!(&bmp_bytes[0..2], b"BM");
        let expected_stride = (8 * 3 + 3) & !3; // 24 bytes
        let expected_size = 54 + expected_stride * 4;
        let file_size = u32::from_le_bytes(bmp_bytes[2..6].try_into().unwrap());
        assert_eq!(file_size, expected_size as u32);
        let offset = u32::from_le_bytes(bmp_bytes[10..14].try_into().unwrap());
        assert_eq!(offset, 54);

        // Clean up
        let _ = std::fs::remove_file(ppm_path);
        let _ = std::fs::remove_file(bmp_path);
        let _ = std::fs::remove_dir(dir);
    }

    #[test]
    fn bmp_rows_cover_all_padding_lengths_and_validate_before_truncation() {
        let path = std::env::temp_dir().join(format!("ow_bmp_rows_{}.bmp", std::process::id()));
        for width in 1..=4 {
            let mut fb = FrameBuffer::new(width, 2);
            fb.color_buffer[..width as usize].fill(rgba_to_u32(1, 2, 3, 255));
            fb.color_buffer[width as usize..].fill(rgba_to_u32(4, 5, 6, 255));
            fb.save_bmp(&path).unwrap();
            let bytes = std::fs::read(&path).unwrap();
            let mut expected = Vec::new();
            for bgr in [[6, 5, 4], [3, 2, 1]] {
                expected.extend(bgr.repeat(width as usize));
                while expected.len() % 4 != 0 {
                    expected.push(0);
                }
            }
            assert_eq!(&bytes[54..], expected);
        }
        let before = std::fs::read(&path).unwrap();
        let mut fb = FrameBuffer::new(1, 1);
        for (width, height) in [(0, 1), (2, 2), (65535, 65535), (u32::MAX, 1)] {
            fb.width = width;
            fb.height = height;
            assert_eq!(fb.save_bmp(&path).unwrap_err().kind(), std::io::ErrorKind::InvalidInput);
        }
        assert_eq!(std::fs::read(&path).unwrap(), before);
        std::fs::remove_file(path).unwrap();
    }

    /// The row-buffered BMP writer must produce exactly the bytes of the old
    /// per-pixel encoding: same header, bottom-up B,G,R rows, same padding.
    #[test]
    fn bmp_export_is_byte_identical_to_the_per_pixel_encoding() {
        let dir = std::env::temp_dir().join("ow_test_rasterizer_bmp_bytes");
        let bmp_path = dir.join("reference.bmp");

        // Width 5: 15 pixel bytes per row, padded to 16, so the row tail is
        // exercised; height 3 keeps top and bottom rows distinct.
        let mut fb = FrameBuffer::new(5, 3);
        for (i, pixel) in fb.color_buffer.iter_mut().enumerate() {
            let i = i as u32;
            *pixel = rgba_to_u32(
                (i * 7 % 256) as u8,
                (i * 13 % 256) as u8,
                (i * 29 % 256) as u8,
                255,
            );
        }

        fb.save_bmp(&bmp_path).expect("Failed to save BMP");
        let produced = std::fs::read(&bmp_path).unwrap();

        let width = fb.width as usize;
        let height = fb.height as usize;
        let row_stride = (width * 3 + 3) & !3;
        let padding = row_stride - width * 3;
        let image_size = (row_stride * height) as u32;

        // Independent reference encoder: the exact old per-pixel layout.
        let mut expected = Vec::new();
        expected.extend_from_slice(b"BM");
        expected.extend_from_slice(&(54 + image_size).to_le_bytes());
        expected.extend_from_slice(&0u16.to_le_bytes());
        expected.extend_from_slice(&0u16.to_le_bytes());
        expected.extend_from_slice(&54u32.to_le_bytes());
        expected.extend_from_slice(&40u32.to_le_bytes());
        expected.extend_from_slice(&(fb.width as i32).to_le_bytes());
        expected.extend_from_slice(&(fb.height as i32).to_le_bytes());
        expected.extend_from_slice(&1u16.to_le_bytes());
        expected.extend_from_slice(&24u16.to_le_bytes());
        expected.extend_from_slice(&0u32.to_le_bytes());
        expected.extend_from_slice(&image_size.to_le_bytes());
        expected.extend_from_slice(&2835i32.to_le_bytes());
        expected.extend_from_slice(&2835i32.to_le_bytes());
        expected.extend_from_slice(&0u32.to_le_bytes());
        expected.extend_from_slice(&0u32.to_le_bytes());
        for y in (0..height).rev() {
            for x in 0..width {
                let (r, g, b, _a) = u32_to_rgba(fb.color_buffer[y * width + x]);
                expected.extend_from_slice(&[b, g, r]);
            }
            expected.extend(std::iter::repeat_n(0u8, padding));
        }

        assert_eq!(produced, expected);

        let _ = std::fs::remove_file(bmp_path);
        let _ = std::fs::remove_dir(dir);
    }

    /// The row-buffered PPM writer must produce exactly the bytes of the old
    /// whole-image encoding: same header, same top-down R,G,B order, no padding.
    #[test]
    fn ppm_export_is_byte_identical_to_the_whole_image_encoding() {
        let dir = std::env::temp_dir().join("ow_test_rasterizer_ppm_bytes");
        let ppm_path = dir.join("reference.ppm");

        // Width 5 keeps the row buffer from lining up with any power of two,
        // and height 3 keeps every row distinct.
        let mut fb = FrameBuffer::new(5, 3);
        for (i, pixel) in fb.color_buffer.iter_mut().enumerate() {
            let i = i as u32;
            *pixel = rgba_to_u32(
                (i * 7 % 256) as u8,
                (i * 13 % 256) as u8,
                (i * 29 % 256) as u8,
                255,
            );
        }

        fb.save_ppm(&ppm_path).expect("Failed to save PPM");
        let produced = std::fs::read(&ppm_path).unwrap();

        // Independent reference encoder: the exact old per-pixel layout.
        let mut expected = Vec::new();
        expected.extend_from_slice(b"P6\n5 3\n255\n");
        for &pixel in &fb.color_buffer {
            let (r, g, b, _a) = u32_to_rgba(pixel);
            expected.extend_from_slice(&[r, g, b]);
        }

        assert_eq!(produced, expected);

        let _ = std::fs::remove_file(ppm_path);
        let _ = std::fs::remove_dir(dir);
    }

    /// A short buffer or an impossible size must be rejected before the
    /// destination file is touched, exactly like the BMP writer.
    #[test]
    fn ppm_export_validates_before_truncation() {
        let path = std::env::temp_dir().join(format!("ow_ppm_valid_{}.ppm", std::process::id()));
        let mut fb = FrameBuffer::new(2, 2);
        fb.color_buffer.fill(rgba_to_u32(9, 8, 7, 255));
        fb.save_ppm(&path).unwrap();
        let before = std::fs::read(&path).unwrap();
        assert!(before.starts_with(b"P6\n2 2\n255\n"));
        // Top-down rows: the first pixel is the first colour byte triple.
        assert_eq!(&before[11..], &[9, 8, 7, 9, 8, 7, 9, 8, 7, 9, 8, 7]);

        let mut fb = FrameBuffer::new(1, 1);
        for (width, height) in [(0, 1), (1, 0), (2, 2), (65535, 65535), (u32::MAX, 1)] {
            fb.width = width;
            fb.height = height;
            assert_eq!(
                fb.save_ppm(&path).unwrap_err().kind(),
                std::io::ErrorKind::InvalidInput,
                "{width}x{height} must be rejected"
            );
        }
        assert_eq!(std::fs::read(&path).unwrap(), before);
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn test_single_triangle_rasterization() {
        let mut fb = FrameBuffer::new(100, 100);
        fb.clear(rgba_to_u32(0, 0, 0, 255), 1.0);

        let mut rasterizer = Rasterizer::new();
        rasterizer.shading_model = ShadingModel::Flat;
        rasterizer.cull_mode = CullMode::None;

        let vertices = vec![
            Vertex::new(Vec3::new(0.0, 0.5, 0.0)).with_color(Vec4::new(1.0, 0.0, 0.0, 1.0)),
            Vertex::new(Vec3::new(-0.5, -0.5, 0.0)).with_color(Vec4::new(1.0, 0.0, 0.0, 1.0)),
            Vertex::new(Vec3::new(0.5, -0.5, 0.0)).with_color(Vec4::new(1.0, 0.0, 0.0, 1.0)),
        ];
        let indices = vec![0, 1, 2];

        // Orthographic projection mapping [-1, 1] to view
        let ortho = Mat4::orthographic(-1.0, 1.0, -1.0, 1.0, -1.0, 1.0);

        rasterizer.draw_mesh(
            &mut fb,
            &vertices,
            &indices,
            &Mat4::identity(),
            &Mat4::identity(),
            &ortho,
            Vec3::new(0.0, 0.0, 1.0),
            Vec3::ONE,
        );

        assert_eq!(rasterizer.stats().triangles_rendered, 1);
        assert!(rasterizer.stats().fragments_processed > 0);
        assert!(rasterizer.stats().fragments_passed > 0);

        // Center pixel (50, 50) must be inside the triangle and shaded
        let center_pixel = fb.get_pixel(50, 50);
        assert_ne!(center_pixel, rgba_to_u32(0, 0, 0, 255));
        // Corner pixel (5, 5) must be outside the triangle
        let corner_pixel = fb.get_pixel(5, 5);
        assert_eq!(corner_pixel, rgba_to_u32(0, 0, 0, 255));
    }

    #[test]
    fn test_depth_buffering_triangle_occlusion() {
        let mut fb = FrameBuffer::new(100, 100);
        fb.clear(rgba_to_u32(0, 0, 0, 255), 1.0);

        let mut rasterizer = Rasterizer::new();
        rasterizer.shading_model = ShadingModel::Flat;
        rasterizer.cull_mode = CullMode::None;

        // Front triangle at Z = -0.2 (red)
        let front_vertices = vec![
            Vertex::new(Vec3::new(0.0, 0.5, -0.2)).with_color(Vec4::new(1.0, 0.0, 0.0, 1.0)),
            Vertex::new(Vec3::new(-0.5, -0.5, -0.2)).with_color(Vec4::new(1.0, 0.0, 0.0, 1.0)),
            Vertex::new(Vec3::new(0.5, -0.5, -0.2)).with_color(Vec4::new(1.0, 0.0, 0.0, 1.0)),
        ];

        // Back triangle at Z = -0.8 (blue)
        let back_vertices = vec![
            Vertex::new(Vec3::new(0.0, 0.5, -0.8)).with_color(Vec4::new(0.0, 0.0, 1.0, 1.0)),
            Vertex::new(Vec3::new(-0.5, -0.5, -0.8)).with_color(Vec4::new(0.0, 0.0, 1.0, 1.0)),
            Vertex::new(Vec3::new(0.5, -0.5, -0.8)).with_color(Vec4::new(0.0, 0.0, 1.0, 1.0)),
        ];

        let ortho = Mat4::orthographic(-1.0, 1.0, -1.0, 1.0, -1.0, 1.0);

        // Draw back triangle first, then front triangle
        rasterizer.draw_mesh(
            &mut fb,
            &back_vertices,
            &[0, 1, 2],
            &Mat4::identity(),
            &Mat4::identity(),
            &ortho,
            Vec3::new(0.0, 0.0, 1.0),
            Vec3::ONE,
        );


        rasterizer.draw_mesh(
            &mut fb,
            &front_vertices,
            &[0, 1, 2],
            &Mat4::identity(),
            &Mat4::identity(),
            &ortho,
            Vec3::new(0.0, 0.0, 1.0),
            Vec3::ONE,
        );

        let center = fb.get_pixel(50, 50);
        let (r, _g, b, _a) = u32_to_rgba(center);
        assert!(r > b, "Red front triangle should dominate: r={}, b={}", r, b);

        // Now test the reverse order on a new framebuffer: draw front first, then back
        let mut fb2 = FrameBuffer::new(100, 100);
        fb2.clear(rgba_to_u32(0, 0, 0, 255), 1.0);
        rasterizer.reset_stats();

        rasterizer.draw_mesh(
            &mut fb2,
            &front_vertices,
            &[0, 1, 2],
            &Mat4::identity(),
            &Mat4::identity(),
            &ortho,
            Vec3::new(0.0, 0.0, 1.0),
            Vec3::ONE,
        );

        let pass_count_after_front = rasterizer.stats().fragments_passed;

        rasterizer.draw_mesh(
            &mut fb2,
            &back_vertices,
            &[0, 1, 2],
            &Mat4::identity(),
            &Mat4::identity(),
            &ortho,
            Vec3::new(0.0, 0.0, 1.0),
            Vec3::ONE,
        );

        // Back triangle fragments should be rejected by depth test
        assert_eq!(
            rasterizer.stats().fragments_passed,
            pass_count_after_front,
            "Back triangle fragments should be occluded by depth test"
        );
        let center2 = fb2.get_pixel(50, 50);
        let (r2, _g2, b2, _a2) = u32_to_rgba(center2);
        assert!(r2 > b2, "Red front triangle must remain visible");
    }

    /// GL interpolates window depth linearly in window space
    /// (`z_w = b0*z0 + b1*z1 + b2*z2`), unlike attributes, which are
    /// perspective-correct. Interpolating depth as `(z/w)*w` is wrong away from
    /// the vertices: it weights each vertex by `b_i/w_i` and can leave [0, 1]
    /// even when every vertex depth is inside it.
    #[test]
    fn window_depth_is_affine_in_window_space() {
        const SIZE: u32 = 64;
        let mut fb = FrameBuffer::new(SIZE, SIZE);
        fb.clear(0, 1.0);
        // `Always` writes every covered pixel, so the assertions below check
        // the interpolated value itself and not the depth test.
        fb.set_depth_test(DepthTest::Always);

        let mut rasterizer = Rasterizer::new();
        rasterizer.shading_model = ShadingModel::Flat;
        rasterizer.cull_mode = CullMode::None;

        let vertex = |clip_pos: Vec4| TransformedVertex {
            clip_pos,
            world_pos: Vec3::ZERO,
            world_normal: Vec3::new(0.0, 0.0, 1.0),
            uv: Vec2::ZERO,
            color: Vec4::ONE,
        };
        // Strong perspective: w spans 0.5..4.0 (8x), and the window depths are
        // 0.9, 0.2 and 0.5, so the two interpolation forms disagree strongly
        // in the interior.
        let verts = [
            vertex(Vec4::new(-0.5, 0.5, 0.4, 0.5)),
            vertex(Vec4::new(2.0, -2.0, -2.4, 4.0)),
            vertex(Vec4::new(-2.0, -2.0, 0.0, 4.0)),
        ];

        let light = LightSetup::new(Vec3::new(0.0, 0.0, 1.0), Vec3::ONE, 0.1);
        let mut stats = RasterizerStats::default();
        assert!(rasterizer.rasterize_triangle(
            &mut fb,
            &verts[0],
            &verts[1],
            &verts[2],
            &light,
            Vec3::ZERO,
            None,
            None,
            &mut stats,
            TileBounds::full(SIZE, SIZE),
        ));

        let sv: Vec<ScreenVertex> = verts
            .iter()
            .map(|v| rasterizer.to_screen(v, SIZE as f32, SIZE as f32))
            .collect();
        let area = (sv[1].screen.x - sv[0].screen.x) * (sv[2].screen.y - sv[0].screen.y)
            - (sv[1].screen.y - sv[0].screen.y) * (sv[2].screen.x - sv[0].screen.x);
        assert!(area.abs() > 1.0);

        let mut covered = 0u32;
        let mut max_gap = 0.0f32;
        for y in 0..SIZE {
            for x in 0..SIZE {
                // The vertex depths are all < 1, so a pixel still holding the
                // clear value was not covered by this triangle.
                let depth = fb.get_depth(x, y);
                if depth == 1.0 {
                    continue;
                }
                covered += 1;

                let px = x as f32 + 0.5;
                let py = y as f32 + 0.5;
                // Window-space barycentrics, recomputed here from the
                // projected vertices (same edge convention as the rasterizer).
                let e0 = (sv[2].screen.x - sv[1].screen.x) * (py - sv[1].screen.y)
                    - (sv[2].screen.y - sv[1].screen.y) * (px - sv[1].screen.x);
                let e1 = (sv[0].screen.x - sv[2].screen.x) * (py - sv[2].screen.y)
                    - (sv[0].screen.y - sv[2].screen.y) * (px - sv[2].screen.x);
                let e2 = (sv[1].screen.x - sv[0].screen.x) * (py - sv[0].screen.y)
                    - (sv[1].screen.y - sv[0].screen.y) * (px - sv[0].screen.x);
                let (b0, b1, b2) = (e0 / area, e1 / area, e2 / area);

                // What GL specifies: affine in window space.
                let affine = b0 * sv[0].screen.z + b1 * sv[1].screen.z + b2 * sv[2].screen.z;
                // What perspective-correct interpolation would give.
                let inv_w = b0 * sv[0].inv_w + b1 * sv[1].inv_w + b2 * sv[2].inv_w;
                let perspective = (b0 * sv[0].screen.z * sv[0].inv_w
                    + b1 * sv[1].screen.z * sv[1].inv_w
                    + b2 * sv[2].screen.z * sv[2].inv_w)
                    / inv_w;
                max_gap = max_gap.max((perspective - affine).abs());

                assert!(
                    (depth - affine).abs() < 1e-4,
                    "window depth at ({x}, {y}) is {depth}, GL affine value is {affine}"
                );
            }
        }

        assert!(covered > 100, "triangle covered only {covered} pixels");
        // Without a large gap the pin would pass on the perspective form too.
        assert!(
            max_gap > 0.1,
            "perspective and affine depth differ by only {max_gap}"
        );
    }

    #[test]
    fn test_shading_models_and_wireframe() {
        let vertices = vec![
            Vertex::new(Vec3::new(0.0, 0.5, 0.0))
                .with_normal(Vec3::new(0.0, 0.0, 1.0))
                .with_color(Vec4::new(1.0, 1.0, 1.0, 1.0)),
            Vertex::new(Vec3::new(-0.5, -0.5, 0.0))
                .with_normal(Vec3::new(-1.0, 0.0, 1.0).normalize())
                .with_color(Vec4::new(1.0, 0.0, 0.0, 1.0)),
            Vertex::new(Vec3::new(0.5, -0.5, 0.0))
                .with_normal(Vec3::new(1.0, 0.0, 1.0).normalize())
                .with_color(Vec4::new(0.0, 0.0, 1.0, 1.0)),
        ];
        let ortho = Mat4::orthographic(-1.0, 1.0, -1.0, 1.0, -1.0, 1.0);

        for model in [
            ShadingModel::Flat,
            ShadingModel::Gouraud,
            ShadingModel::Phong,
            ShadingModel::Wireframe,
        ] {
            let mut fb = FrameBuffer::new(60, 60);
            fb.clear(0, 1.0);

            let mut rasterizer = Rasterizer::new();
            rasterizer.shading_model = model;
            rasterizer.cull_mode = CullMode::None;

            rasterizer.draw_mesh(
                &mut fb,
                &vertices,
                &[0, 1, 2],
                &Mat4::identity(),
                &Mat4::identity(),
                &ortho,
                Vec3::new(0.0, 1.0, 1.0),
                Vec3::ONE,
            );

            assert_eq!(rasterizer.stats().triangles_rendered, 1);
            assert!(rasterizer.stats().fragments_passed > 0);
        }
    }

    #[test]
    fn test_near_plane_clipping() {
        let mut fb = FrameBuffer::new(80, 80);
        fb.clear(0, 1.0);

        let mut rasterizer = Rasterizer::new();
        rasterizer.shading_model = ShadingModel::Flat;
        rasterizer.cull_mode = CullMode::None;

        // Perspective camera looking at (0, 0, 0) from (0, 0, 2)
        let view = Mat4::look_at(Vec3::new(0.0, 0.0, 2.0), Vec3::ZERO, Vec3::UP);
        let proj = Mat4::perspective(60.0f32.to_radians(), 1.0, 0.5, 100.0);

        // Triangle spanning across near plane:
        // Vertex 0 is in front of camera (Z = 0, distance 2), vertex 1 & 2 are behind camera (Z = 4, distance -2)
        let vertices = vec![
            Vertex::new(Vec3::new(0.0, 1.0, 0.0)),
            Vertex::new(Vec3::new(-1.0, -1.0, 4.0)),
            Vertex::new(Vec3::new(1.0, -1.0, 4.0)),
        ];

        rasterizer.draw_mesh(
            &mut fb,
            &vertices,
            &[0, 1, 2],
            &Mat4::identity(),
            &view,
            &proj,
            Vec3::new(0.0, 1.0, 1.0),
            Vec3::ONE,
        );

        // Clipped triangle must render without panicking or creating NaN/infinite coords
        assert!(rasterizer.stats().triangles_rendered > 0);
    }

    #[test]
    fn test_software_raster_pass_integration() {
        let config = RenderConfig {
            width: 80,
            height: 60,
            clear_color: Vec4::new(0.1, 0.1, 0.1, 1.0),
            ..Default::default()
        };
        let renderer = Renderer::new(config);

        // Add perspective camera looking towards origin from (0, 0, -3)
        let mut cam = Camera::new_perspective(
            Vec3::new(0.0, 0.0, -3.0),
            60.0f32.to_radians(),
            0.1,
            100.0,
        );
        cam.update();
        renderer.add_camera(cam);

        // Add directional light
        let light = Light::new("Sun", LightType::Directional)
            .with_direction(Vec3::new(0.0, -1.0, -1.0))
            .with_color(Vec3::ONE)
            .with_intensity(1.0);
        renderer.add_light(light);

        // Register 3D triangle mesh
        let mesh = Mesh::new("TestTriangle")
            .with_vertices(vec![
                Vertex::new(Vec3::new(0.0, 0.8, 0.0)).with_color(Vec4::new(1.0, 0.0, 0.0, 1.0)),
                Vertex::new(Vec3::new(-0.8, -0.8, 0.0)).with_color(Vec4::new(0.0, 1.0, 0.0, 1.0)),
                Vertex::new(Vec3::new(0.8, -0.8, 0.0)).with_color(Vec4::new(0.0, 0.0, 1.0, 1.0)),
            ])
            .with_indices(vec![0, 1, 2]);
        renderer.register_mesh(mesh);

        // Setup software raster pass
        let pass = SoftwareRasterPass::new(80, 60);
        assert_eq!(pass.pass_type(), RenderPassType::SoftwareRaster);
        assert!(pass.is_enabled());

        pass.execute(&renderer);

        let fb = pass.framebuffer().read();
        assert_eq!(fb.width(), 80);
        assert_eq!(fb.height(), 60);

        // Center should have rendered triangle pixel
        let center_color = fb.get_pixel(40, 30);
        assert_ne!(center_color, vec4_to_u32(Vec4::new(0.1, 0.1, 0.1, 1.0)));

        // Test export frame
        let temp_bmp = std::env::temp_dir().join("ow_pass_test.bmp");
        pass.export_frame_bmp(&temp_bmp).expect("Export failed");
        assert!(temp_bmp.exists());
        let _ = std::fs::remove_file(temp_bmp);
    }

    #[test]
    fn test_draw_mesh_reuses_scratch_buffer() {
        let mut rasterizer = Rasterizer::new();
        rasterizer.shading_model = ShadingModel::Flat;
        let mut fb = FrameBuffer::new(32, 32);
        let ortho = Mat4::orthographic(-1.0, 1.0, -1.0, 1.0, -1.0, 1.0);
        let vertices = vec![
            Vertex::new(Vec3::new(0.0, 0.5, 0.0)),
            Vertex::new(Vec3::new(-0.5, -0.5, 0.0)),
            Vertex::new(Vec3::new(0.5, -0.5, 0.0)),
        ];

        rasterizer.draw_mesh(
            &mut fb,
            &vertices,
            &[0, 1, 2],
            &Mat4::identity(),
            &Mat4::identity(),
            &ortho,
            Vec3::new(0.0, 0.0, 1.0),
            Vec3::ONE,
        );
        let capacity_after_first = rasterizer.scratch.capacity();
        assert!(capacity_after_first >= vertices.len());

        rasterizer.draw_mesh(
            &mut fb,
            &vertices,
            &[0, 1, 2],
            &Mat4::identity(),
            &Mat4::identity(),
            &ortho,
            Vec3::new(0.0, 0.0, 1.0),
            Vec3::ONE,
        );

        // The scratch buffer must be reused instead of reallocated.
        assert_eq!(rasterizer.scratch.capacity(), capacity_after_first);
        assert_eq!(rasterizer.stats().triangles_rendered, 2);
    }

    #[test]
    fn test_specialized_bilinear_sampler_matches_texture_sampler() {
        let mut rng = Lcg::seeded(0xC0FF_EE00_1234_5678);
        for _ in 0..200 {
            let texture = random_texture(&mut rng, true);
            let sampler = BilinearSampler::from_texture(&texture);
            for _ in 0..50 {
                let u = rng.range(-3.0, 3.0);
                let v = rng.range(-3.0, 3.0);
                assert_eq!(
                    sampler.sample_bilinear(u, v),
                    texture.sample_bilinear(u, v),
                    "sampler mismatch for {:?} {}x{} at ({u}, {v})",
                    texture.format,
                    texture.width,
                    texture.height
                );
            }
        }
    }

    // ---- Reference implementation -------------------------------------------
    // Direct per-pixel evaluation of the same coverage rule as the optimized
    // path (the pre-canonical rule is kept for the mutation control), used to
    // prove the optimized incremental path produces identical output.

    /// Which shared-edge rule the reference implementation applies.
    #[derive(Clone, Copy, PartialEq, Eq)]
    enum EdgeRule {
        /// The production rule: one canonical evaluation per edge.
        Canonical,
        /// The pre-canonical rule: each triangle evaluates its own edge.
        Legacy,
    }

    #[allow(clippy::too_many_arguments)]
    fn rasterize_triangle_reference(
        rasterizer: &Rasterizer,
        fb: &mut FrameBuffer,
        v0: &TransformedVertex,
        v1: &TransformedVertex,
        v2: &TransformedVertex,
        light_dir: Vec3,
        light_color: Vec3,
        cam_pos: Vec3,
        stats: &mut RasterizerStats,
        rule: EdgeRule,
    ) {
        let sv0 = rasterizer.to_screen(v0, fb.width as f32, fb.height as f32);
        let mut sv1 = rasterizer.to_screen(v1, fb.width as f32, fb.height as f32);
        let mut sv2 = rasterizer.to_screen(v2, fb.width as f32, fb.height as f32);

        if !finite_vec3(sv0.screen) || !finite_vec3(sv1.screen) || !finite_vec3(sv2.screen) {
            return;
        }

        let mut area = (sv1.screen.x - sv0.screen.x) * (sv2.screen.y - sv0.screen.y)
            - (sv1.screen.y - sv0.screen.y) * (sv2.screen.x - sv0.screen.x);

        if !area.is_finite() || area.abs() < 1e-6 {
            return;
        }

        // Handle culling modes
        match rasterizer.cull_mode {
            CullMode::Back => {
                if area <= 0.0 {
                    return;
                }
            }
            CullMode::Front => {
                if area >= 0.0 {
                    return;
                }
                std::mem::swap(&mut sv1, &mut sv2);
                area = -area;
            }
            CullMode::None => {
                if area < 0.0 {
                    std::mem::swap(&mut sv1, &mut sv2);
                    area = -area;
                }
            }
        }

        let is_wireframe_only = rasterizer.shading_model == ShadingModel::Wireframe;
        if rasterizer.wireframe || is_wireframe_only {
            let p0 = (
                sv0.screen.x.round() as i32,
                sv0.screen.y.round() as i32,
                sv0.screen.z,
            );
            let p1 = (
                sv1.screen.x.round() as i32,
                sv1.screen.y.round() as i32,
                sv1.screen.z,
            );
            let p2 = (
                sv2.screen.x.round() as i32,
                sv2.screen.y.round() as i32,
                sv2.screen.z,
            );
            draw_bresenham_line(
                fb,
                p0.0,
                p0.1,
                p0.2,
                p1.0,
                p1.1,
                p1.2,
                rasterizer.wireframe_color,
                stats,
            );
            draw_bresenham_line(
                fb,
                p1.0,
                p1.1,
                p1.2,
                p2.0,
                p2.1,
                p2.2,
                rasterizer.wireframe_color,
                stats,
            );
            draw_bresenham_line(
                fb,
                p2.0,
                p2.1,
                p2.2,
                p0.0,
                p0.1,
                p0.2,
                rasterizer.wireframe_color,
                stats,
            );
            if is_wireframe_only {
                stats.triangles_rendered += 1;
                return;
            }
        }

        // Screen-space bounding box
        let min_x = (sv0.screen.x.min(sv1.screen.x).min(sv2.screen.x).floor() as i32)
            .max(0)
            .min(fb.width as i32 - 1) as u32;
        let max_x = (sv0.screen.x.max(sv1.screen.x).max(sv2.screen.x).ceil() as i32)
            .max(0)
            .min(fb.width as i32 - 1) as u32;
        let min_y = (sv0.screen.y.min(sv1.screen.y).min(sv2.screen.y).floor() as i32)
            .max(0)
            .min(fb.height as i32 - 1) as u32;
        let max_y = (sv0.screen.y.max(sv1.screen.y).max(sv2.screen.y).ceil() as i32)
            .max(0)
            .min(fb.height as i32 - 1) as u32;

        if min_x > max_x || min_y > max_y {
            return;
        }

        let inv_area = 1.0 / area;
        if !inv_area.is_finite() {
            return;
        }
        let dx12 = sv2.screen.x - sv1.screen.x;
        let dy12 = sv2.screen.y - sv1.screen.y;
        let dx20 = sv0.screen.x - sv2.screen.x;
        let dy20 = sv0.screen.y - sv2.screen.y;
        let dx01 = sv1.screen.x - sv0.screen.x;
        let dy01 = sv1.screen.y - sv0.screen.y;
        if ![dx12, dy12, dx20, dy20, dx01, dy01]
            .iter()
            .all(|delta| delta.is_finite())
        {
            return;
        }
        let top_left0 = is_top_left_edge(dx12, dy12);
        let top_left1 = is_top_left_edge(dx20, dy20);
        let top_left2 = is_top_left_edge(dx01, dy01);
        // Same canonical edge setups the production path builds, so both
        // rules can be evaluated directly per pixel below.
        let edge0 = canonical_edge(sv1.screen, sv2.screen);
        let edge1 = canonical_edge(sv2.screen, sv0.screen);
        let edge2 = canonical_edge(sv0.screen, sv1.screen);

        // Precompute Gouraud vertex colors if requested
        let (color0, color1, color2) = if rasterizer.shading_model == ShadingModel::Gouraud {
            (
                shade_fragment_reference(
                    rasterizer,
                    sv0.world_pos,
                    sv0.world_normal,
                    sv0.color,
                    light_dir,
                    light_color,
                    cam_pos,
                ),
                shade_fragment_reference(
                    rasterizer,
                    sv1.world_pos,
                    sv1.world_normal,
                    sv1.color,
                    light_dir,
                    light_color,
                    cam_pos,
                ),
                shade_fragment_reference(
                    rasterizer,
                    sv2.world_pos,
                    sv2.world_normal,
                    sv2.color,
                    light_dir,
                    light_color,
                    cam_pos,
                ),
            )
        } else {
            (sv0.color, sv1.color, sv2.color)
        };

        // Precompute Flat shading color if requested
        let flat_color = if rasterizer.shading_model == ShadingModel::Flat {
            let edge1 = sv1.world_pos - sv0.world_pos;
            let edge2 = sv2.world_pos - sv0.world_pos;
            let face_normal = {
                let cross = edge1.cross(edge2);
                if cross.length_squared() > 1e-6 {
                    cross.normalize()
                } else {
                    sv0.world_normal
                }
            };
            let avg_pos = (sv0.world_pos + sv1.world_pos + sv2.world_pos) * (1.0 / 3.0);
            let avg_col = (sv0.color + sv1.color + sv2.color) * (1.0 / 3.0);
            shade_fragment_reference(
                rasterizer,
                avg_pos,
                face_normal,
                avg_col,
                light_dir,
                light_color,
                cam_pos,
            )
        } else {
            Vec4::ZERO
        };

        for y in min_y..=max_y {
            let py = y as f32 + 0.5;
            for x in min_x..=max_x {
                let px = x as f32 + 0.5;

                // Barycentric edge functions. Each is the difference of two
                // products; keep them separate for the per-edge tolerance.
                let t0 = dx12 * (py - sv1.screen.y);
                let t1 = dx20 * (py - sv2.screen.y);
                let t2 = dx01 * (py - sv0.screen.y);
                let u0 = dy12 * (px - sv1.screen.x);
                let u1 = dy20 * (px - sv2.screen.x);
                let u2 = dy01 * (px - sv0.screen.x);
                let w0 = t0 - u0;
                let w1 = t1 - u1;
                let w2 = t2 - u2;

                // Sub-pixel barycentric check. `Canonical` evaluates each edge
                // once in the top-left direction (identical for both triangles
                // sharing it); `Legacy` evaluates this triangle's own edge.
                let covered = if rule == EdgeRule::Canonical {
                    let ct0 = edge0.dx * (py - edge0.oy);
                    let cu0 = edge0.dy * (px - edge0.ox);
                    let ct1 = edge1.dx * (py - edge1.oy);
                    let cu1 = edge1.dy * (px - edge1.ox);
                    let ct2 = edge2.dx * (py - edge2.oy);
                    let cu2 = edge2.dy * (px - edge2.ox);
                    canonical_edge_covers(ct0 - cu0, edge_epsilon(ct0, cu0), edge0.owns)
                        && canonical_edge_covers(ct1 - cu1, edge_epsilon(ct1, cu1), edge1.owns)
                        && canonical_edge_covers(ct2 - cu2, edge_epsilon(ct2, cu2), edge2.owns)
                } else {
                    edge_covers(w0, edge_epsilon(t0, u0), top_left0)
                        && edge_covers(w1, edge_epsilon(t1, u1), top_left1)
                        && edge_covers(w2, edge_epsilon(t2, u2), top_left2)
                };
                if !covered {
                    continue;
                }

                stats.fragments_processed += 1;

                let lambda0 = w0 * inv_area;
                let lambda1 = w1 * inv_area;
                let lambda2 = w2 * inv_area;

                // Perspective-correct interpolation: 1/w
                let inv_w = lambda0 * sv0.inv_w + lambda1 * sv1.inv_w + lambda2 * sv2.inv_w;
                if !inv_w.is_finite() || inv_w <= 0.0 {
                    continue;
                }
                let w = 1.0 / inv_w;

                // Window depth is affine in window space (GL), while the
                // attributes below stay perspective-correct.
                let depth =
                    lambda0 * sv0.screen.z + lambda1 * sv1.screen.z + lambda2 * sv2.screen.z;
                if !depth.is_finite() {
                    continue;
                }

                // Early depth rejection test
                if !fb.test_depth(x, y, depth) {
                    continue;
                }

                let final_color = match rasterizer.shading_model {
                    ShadingModel::Flat => flat_color,
                    ShadingModel::Gouraud => {
                        let c_over_w = color0 * (sv0.inv_w * lambda0)
                            + color1 * (sv1.inv_w * lambda1)
                            + color2 * (sv2.inv_w * lambda2);
                        c_over_w * w
                    }
                    ShadingModel::Phong => {
                        let n_over_w = sv0.world_normal * (sv0.inv_w * lambda0)
                            + sv1.world_normal * (sv1.inv_w * lambda1)
                            + sv2.world_normal * (sv2.inv_w * lambda2);
                        let mut normal = (n_over_w * w).normalize();

                        let p_over_w = sv0.world_pos * (sv0.inv_w * lambda0)
                            + sv1.world_pos * (sv1.inv_w * lambda1)
                            + sv2.world_pos * (sv2.inv_w * lambda2);
                        let world_pos = p_over_w * w;

                        let c_over_w = sv0.color * (sv0.inv_w * lambda0)
                            + sv1.color * (sv1.inv_w * lambda1)
                            + sv2.color * (sv2.inv_w * lambda2);
                        let mut base_color = c_over_w * w;

                        if rasterizer.active_texture.is_some()
                            || rasterizer.active_normal_map.is_some()
                        {
                            let uv_over_w = sv0.uv * (sv0.inv_w * lambda0)
                                + sv1.uv * (sv1.inv_w * lambda1)
                                + sv2.uv * (sv2.inv_w * lambda2);
                            let uv = uv_over_w * w;

                            if let Some(tex) = &rasterizer.active_texture {
                                let tex_sample = tex.sample_bilinear(uv.x, uv.y);
                                base_color = Vec4::new(
                                    base_color.x * tex_sample.x,
                                    base_color.y * tex_sample.y,
                                    base_color.z * tex_sample.z,
                                    base_color.w * tex_sample.w,
                                );
                            }
                            if let Some(nmap) = &rasterizer.active_normal_map {
                                let n_sampled = nmap.sample_bilinear(uv.x, uv.y);
                                let bump = Vec3::new(
                                    n_sampled.x * 2.0 - 1.0,
                                    n_sampled.y * 2.0 - 1.0,
                                    (n_sampled.z * 2.0 - 1.0).max(0.1),
                                );
                                normal = (normal + bump * 0.5).normalize();
                            }
                        }

                        shade_fragment_reference(
                            rasterizer,
                            world_pos,
                            normal,
                            base_color,
                            light_dir,
                            light_color,
                            cam_pos,
                        )
                    }
                    ShadingModel::Wireframe => unreachable!(),
                };

                let pixel_color = vec4_to_u32(final_color);
                if fb.set_pixel(x, y, pixel_color, depth) {
                    stats.fragments_passed += 1;
                }
            }
        }

        stats.triangles_rendered += 1;
    }

    #[allow(clippy::too_many_arguments)]
    fn shade_fragment_reference(
        rasterizer: &Rasterizer,
        world_pos: Vec3,
        normal: Vec3,
        base_color: Vec4,
        light_dir: Vec3,
        light_color: Vec3,
        cam_pos: Vec3,
    ) -> Vec4 {
        let n = if normal.length_squared() > 1e-6 {
            normal.normalize()
        } else {
            Vec3::UP
        };

        let l = if light_dir.length_squared() > 1e-6 {
            light_dir.normalize()
        } else {
            Vec3::new(0.5, 1.0, 0.5).normalize()
        };

        let v = {
            let diff = cam_pos - world_pos;
            if diff.length_squared() > 1e-6 {
                diff.normalize()
            } else {
                Vec3::new(0.0, 0.0, 1.0)
            }
        };

        // Ambient component
        let ambient = light_color * rasterizer.ambient_intensity;

        // Diffuse component: (N · L)
        let n_dot_l = n.dot(&l).max(0.0);
        let diffuse = light_color * (n_dot_l * (1.0 - rasterizer.ambient_intensity));

        // Specular component (Blinn-Phong): (N · H)^shininess
        let mut specular = Vec3::ZERO;
        if n_dot_l > 0.0 {
            let h = (l + v).normalize();
            let n_dot_h = n.dot(&h).max(0.0);
            let spec_factor =
                n_dot_h.powf(rasterizer.specular_power) * rasterizer.specular_intensity;
            specular = light_color * spec_factor;
        }

        let surf_rgb = base_color.xyz();
        let r = (ambient.x + diffuse.x) * surf_rgb.x + specular.x;
        let g = (ambient.y + diffuse.y) * surf_rgb.y + specular.y;
        let b = (ambient.z + diffuse.z) * surf_rgb.z + specular.z;

        Vec4::new(
            r.clamp(0.0, 1.0),
            g.clamp(0.0, 1.0),
            b.clamp(0.0, 1.0),
            base_color.w.clamp(0.0, 1.0),
        )
    }

    // ---- Random equivalence test --------------------------------------------

    /// Small deterministic LCG so the equivalence test is reproducible.
    struct Lcg(u64);

    impl Lcg {
        fn seeded(seed: u64) -> Self {
            Self(seed)
        }

        fn next_u32(&mut self) -> u32 {
            self.0 = self
                .0
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            (self.0 >> 32) as u32
        }

        fn unit(&mut self) -> f32 {
            (self.next_u32() >> 8) as f32 / ((1u32 << 24) as f32)
        }

        fn range(&mut self, lo: f32, hi: f32) -> f32 {
            lo + (hi - lo) * self.unit()
        }

        fn below(&mut self, n: u32) -> u32 {
            self.next_u32() % n
        }

        fn chance(&mut self) -> bool {
            self.next_u32() & 1 == 1
        }
    }

    fn random_texture(rng: &mut Lcg, allow_empty: bool) -> Texture {
        const FORMATS: [TextureFormat; 4] = [
            TextureFormat::RGBA8,
            TextureFormat::RGB8,
            TextureFormat::R8,
            TextureFormat::RGBA16F,
        ];
        let format = FORMATS[rng.below(FORMATS.len() as u32) as usize];
        let width = 1 + rng.below(8);
        let height = 1 + rng.below(8);
        let bpp = match format {
            TextureFormat::RGBA8 => 4,
            TextureFormat::RGB8 => 3,
            TextureFormat::R8 => 1,
            _ => 8,
        };
        let max_len = (width * height * bpp) as usize;
        // Include truncated and empty data to exercise the bounds checks.
        let len = if allow_empty && rng.chance() {
            0
        } else {
            rng.below(max_len as u32 + 1) as usize
        };
        let mut data = Vec::with_capacity(len);
        for _ in 0..len {
            data.push(rng.next_u32() as u8);
        }
        Texture::new("random", width, height, format).with_data(data)
    }

    fn random_vertex(rng: &mut Lcg, extreme: bool) -> TransformedVertex {
        // Extreme vertices use a tiny (but still positive) w with |ndc| far
        // beyond the screen. The incremental edge accumulator is exact only
        // while coordinates stay in f32 range, so this pins it against direct
        // evaluation at the extremes as well. Kept opt-in because the
        // wireframe Bresenham walk is linear in the on-screen segment length,
        // which is huge for these coordinates.
        let clip_pos = if extreme {
            Vec4::new(
                rng.range(-1.0e4, 1.0e4),
                rng.range(-1.0e4, 1.0e4),
                rng.range(-1.0, 1.0),
                rng.range(0.001, 0.01),
            )
        } else {
            Vec4::new(
                rng.range(-2.0, 2.0),
                rng.range(-2.0, 2.0),
                rng.range(-1.0, 1.0),
                rng.range(0.2, 4.0),
            )
        };
        TransformedVertex {
            clip_pos,
            world_pos: Vec3::new(
                rng.range(-3.0, 3.0),
                rng.range(-3.0, 3.0),
                rng.range(-3.0, 3.0),
            ),
            world_normal: Vec3::new(
                rng.range(-1.0, 1.0),
                rng.range(-1.0, 1.0),
                rng.range(-1.0, 1.0),
            ),
            uv: Vec2::new(rng.range(-3.0, 3.0), rng.range(-3.0, 3.0)),
            color: Vec4::new(
                rng.range(0.0, 1.0),
                rng.range(0.0, 1.0),
                rng.range(0.0, 1.0),
                rng.range(0.0, 1.0),
            ),
        }
    }

    // ---- Performance benchmark ----------------------------------------------

    fn benchmark_texture(width: u32, height: u32, seed: u32) -> Texture {
        let mut data = Vec::with_capacity((width * height * 4) as usize);
        for y in 0..height {
            for x in 0..width {
                let checker = ((x / 4 + y / 4) & 1) as u8;
                let wave = ((x * 13 + y * 7 + seed) & 0xFF) as u8;
                data.extend_from_slice(&[checker * 255, wave, 255 - checker * 255, 255]);
            }
        }
        Texture::new("bench", width, height, TextureFormat::RGBA8).with_data(data)
    }

    fn benchmark_mesh(grid: u32) -> (Vec<Vertex>, Vec<u32>) {
        let mut vertices = Vec::new();
        for gy in 0..=grid {
            for gx in 0..=grid {
                let x = gx as f32 / grid as f32 * 2.0 - 1.0;
                let y = gy as f32 / grid as f32 * 2.0 - 1.0;
                let z = 0.15 + 0.7 * (((gx * 7 + gy * 13) % 17) as f32 / 17.0);
                vertices.push(
                    Vertex::new(Vec3::new(x, y, z))
                        .with_normal(Vec3::new(0.0, 0.0, 1.0))
                        .with_uv(Vec2::new(x * 2.0, y * 2.0))
                        .with_color(Vec4::new(0.9, 0.8, 0.7, 1.0)),
                );
            }
        }
        let mut indices = Vec::new();
        for gy in 0..grid {
            for gx in 0..grid {
                let i = gy * (grid + 1) + gx;
                indices.extend_from_slice(&[
                    i,
                    i + 1,
                    i + grid + 1,
                    i + 1,
                    i + grid + 2,
                    i + grid + 1,
                ]);
            }
        }
        (vertices, indices)
    }

    #[test]
    #[ignore = "performance benchmark; run with --release --ignored --nocapture"]
    fn bench_rasterizer_640x480() {
        use std::time::Instant;

        let (width, height) = (640u32, 480u32);
        let (vertices, indices) = benchmark_mesh(48);
        let tri_count = indices.len() / 3;

        let mut rasterizer = Rasterizer::new();
        rasterizer.shading_model = ShadingModel::Phong;
        rasterizer.cull_mode = CullMode::None;
        rasterizer.active_texture = Some(benchmark_texture(64, 64, 1));
        rasterizer.active_normal_map = Some(benchmark_texture(32, 32, 2));

        let ortho = Mat4::orthographic(-1.0, 1.0, -1.0, 1.0, -1.0, 1.0);
        let near_model = Mat4::translation(Vec3::new(0.0, 0.0, -0.2));
        let light_dir = Vec3::new(0.3, 0.5, 1.0);
        let mut fb = FrameBuffer::new(width, height);

        let draw_frame = |rasterizer: &mut Rasterizer, fb: &mut FrameBuffer| {
            fb.clear(rgba_to_u32(0, 0, 0, 255), 1.0);
            for model in [Mat4::identity(), near_model] {
                rasterizer.draw_mesh(
                    fb,
                    &vertices,
                    &indices,
                    &model,
                    &Mat4::identity(),
                    &ortho,
                    light_dir,
                    Vec3::ONE,
                );
            }
        };

        // Warm up caches and the scratch buffer.
        for _ in 0..2 {
            draw_frame(&mut rasterizer, &mut fb);
        }

        let frames = 10;
        let start = Instant::now();
        for _ in 0..frames {
            draw_frame(&mut rasterizer, &mut fb);
        }
        let elapsed = start.elapsed();
        let ms_per_frame = elapsed.as_secs_f64() * 1000.0 / frames as f64;
        let stats = rasterizer.stats();
        println!(
            "bench 640x480: {} tris/frame ({} passes), {:.2} ms/frame parallel, {} fragments, {} passed",
            tri_count * 2,
            2,
            ms_per_frame,
            stats.fragments_processed / (frames as u64 + 2),
            stats.fragments_passed / (frames as u64 + 2),
        );

        // Same workload with threading disabled, to separate the fragment-loop
        // optimizations from the parallel speedup.
        rasterizer.parallel = false;
        rasterizer.reset_stats();
        for _ in 0..2 {
            draw_frame(&mut rasterizer, &mut fb);
        }
        let start = Instant::now();
        for _ in 0..frames {
            draw_frame(&mut rasterizer, &mut fb);
        }
        let elapsed = start.elapsed();
        println!(
            "bench 640x480: {:.2} ms/frame serial",
            elapsed.as_secs_f64() * 1000.0 / frames as f64
        );
    }

    #[test]
    fn test_optimized_rasterizer_matches_reference_on_random_triangles() {
        let mut rng = Lcg::seeded(0x5EED_1234_ABCD_0001);
        let shading_models = [
            ShadingModel::Flat,
            ShadingModel::Gouraud,
            ShadingModel::Phong,
            ShadingModel::Wireframe,
        ];
        let cull_modes = [CullMode::None, CullMode::Back, CullMode::Front];
        let resolutions = [(17u32, 13u32), (64, 48), (101, 77)];

        for &(width, height) in &resolutions {
            for _ in 0..12 {
                let mut rasterizer = Rasterizer::new();
                rasterizer.shading_model =
                    shading_models[rng.below(shading_models.len() as u32) as usize];
                rasterizer.cull_mode = cull_modes[rng.below(cull_modes.len() as u32) as usize];
                rasterizer.ambient_intensity = rng.range(0.0, 0.8);
                rasterizer.specular_power = rng.range(1.0, 64.0);
                rasterizer.specular_intensity = rng.range(0.0, 1.0);
                rasterizer.active_texture = if rng.chance() {
                    Some(random_texture(&mut rng, true))
                } else {
                    None
                };
                rasterizer.active_normal_map = if rng.chance() {
                    Some(random_texture(&mut rng, true))
                } else {
                    None
                };

                let mut fb_reference = FrameBuffer::new(width, height);
                fb_reference.clear(rng.next_u32(), rng.range(0.5, 1.5));
                // Every depth mode, including the fused colour-only `None`
                // path, must agree with the reference `set_pixel` semantics.
                fb_reference.set_depth_test(
                    [
                        DepthTest::Less,
                        DepthTest::LessEqual,
                        DepthTest::Always,
                        DepthTest::None,
                    ][rng.below(4) as usize],
                );
                let mut fb_optimized = fb_reference.clone();

                let cam_pos = Vec3::new(
                    rng.range(-4.0, 4.0),
                    rng.range(-4.0, 4.0),
                    rng.range(-4.0, 4.0),
                );
                let light_dir = Vec3::new(
                    rng.range(-1.0, 1.0),
                    rng.range(-1.0, 1.0),
                    rng.range(-1.0, 1.0),
                );
                let light_color = Vec3::new(
                    rng.range(0.0, 1.5),
                    rng.range(0.0, 1.5),
                    rng.range(0.0, 1.5),
                );
                let light = LightSetup::new(light_dir, light_color, rasterizer.ambient_intensity);
                let texture = rasterizer.active_texture.clone();
                let normal_map = rasterizer.active_normal_map.clone();

                for triangle in 0..8 {
                    // Combined wireframe + filled output is a separate code
                    // path from wireframe-only shading, so it is randomized.
                    // Extreme coordinates are drawn without wireframe: the
                    // Bresenham walk is linear in the off-screen segment
                    // length, and the line drawing is shared by both paths.
                    let extreme = triangle >= 4
                        && rasterizer.shading_model != ShadingModel::Wireframe;
                    rasterizer.wireframe = !extreme && rng.chance();
                    let v0 = random_vertex(&mut rng, extreme);
                    let v1 = random_vertex(&mut rng, extreme);
                    let v2 = random_vertex(&mut rng, extreme);

                    let mut optimized_stats = RasterizerStats::default();
                    let mut reference_stats = RasterizerStats::default();
                    rasterize_triangle_reference(
                        &rasterizer,
                        &mut fb_reference,
                        &v0,
                        &v1,
                        &v2,
                        light_dir,
                        light_color,
                        cam_pos,
                        &mut reference_stats,
                        EdgeRule::Canonical,
                    );
                    rasterizer.rasterize_triangle(
                        &mut fb_optimized,
                        &v0,
                        &v1,
                        &v2,
                        &light,
                        cam_pos,
                        texture.as_ref(),
                        normal_map.as_ref(),
                        &mut optimized_stats,
                        TileBounds::full(width, height),
                    );

                    assert_eq!(
                        optimized_stats, reference_stats,
                        "stats mismatch for {width}x{height}"
                    );
                }

                assert_eq!(
                    fb_reference.color_buffer, fb_optimized.color_buffer,
                    "color buffer mismatch for {width}x{height}"
                );
                assert_eq!(
                    fb_reference.depth_buffer, fb_optimized.depth_buffer,
                    "depth buffer mismatch for {width}x{height}"
                );
            }
        }
    }

    // ---- Parallel equivalence test ------------------------------------------

    /// Random grid mesh with jittered positions so triangles overlap in depth.
    fn random_mesh(rng: &mut Lcg, grid: u32) -> (Vec<Vertex>, Vec<u32>) {
        let mut vertices = Vec::new();
        for gy in 0..=grid {
            for gx in 0..=grid {
                vertices.push(
                    Vertex::new(Vec3::new(
                        gx as f32 / grid as f32 * 2.0 - 1.0 + rng.range(-0.05, 0.05),
                        gy as f32 / grid as f32 * 2.0 - 1.0 + rng.range(-0.05, 0.05),
                        rng.range(-0.8, 0.8),
                    ))
                    .with_normal(Vec3::new(
                        rng.range(-1.0, 1.0),
                        rng.range(-1.0, 1.0),
                        rng.range(-1.0, 1.0),
                    ))
                    .with_uv(Vec2::new(rng.range(-2.0, 2.0), rng.range(-2.0, 2.0)))
                    .with_color(Vec4::new(
                        rng.range(0.0, 1.0),
                        rng.range(0.0, 1.0),
                        rng.range(0.0, 1.0),
                        rng.range(0.0, 1.0),
                    )),
                );
            }
        }
        let mut indices = Vec::new();
        for gy in 0..grid {
            for gx in 0..grid {
                let i = gy * (grid + 1) + gx;
                indices.extend_from_slice(&[
                    i,
                    i + 1,
                    i + grid + 1,
                    i + 1,
                    i + grid + 2,
                    i + grid + 1,
                ]);
            }
        }
        (vertices, indices)
    }

    #[test]
    fn test_parallel_draw_mesh_matches_serial_on_random_meshes() {
        let mut rng = Lcg::seeded(0xF00D_1234_5678_9ABC);
        let shading_models = [
            ShadingModel::Flat,
            ShadingModel::Gouraud,
            ShadingModel::Phong,
        ];
        let depth_tests = [
            DepthTest::Less,
            DepthTest::LessEqual,
            DepthTest::Always,
            DepthTest::None,
        ];
        let resolutions = [(96u32, 72u32), (160, 120)];

        for &(width, height) in &resolutions {
            for _ in 0..4 {
                let (vertices, indices) = random_mesh(&mut rng, 10); // 200 triangles
                let mut serial = Rasterizer::new();
                serial.parallel = false;
                serial.shading_model =
                    shading_models[rng.below(shading_models.len() as u32) as usize];
                serial.cull_mode =
                    [CullMode::None, CullMode::Back, CullMode::Front][rng.below(3) as usize];
                serial.ambient_intensity = rng.range(0.0, 0.8);
                serial.specular_power = rng.range(1.0, 64.0);
                serial.specular_intensity = rng.range(0.0, 1.0);
                serial.active_texture = if rng.chance() {
                    Some(random_texture(&mut rng, true))
                } else {
                    None
                };
                serial.active_normal_map = if rng.chance() {
                    Some(random_texture(&mut rng, true))
                } else {
                    None
                };
                let mut parallel = serial.clone();
                parallel.parallel = true;

                let mut fb_serial = FrameBuffer::new(width, height);
                fb_serial.clear(rng.next_u32(), rng.range(0.5, 1.5));
                fb_serial.set_depth_test(depth_tests[rng.below(depth_tests.len() as u32) as usize]);
                let mut fb_parallel = fb_serial.clone();

                // Alternate orthographic (no clipping) with a perspective
                // camera placed inside the mesh so triangles cross the near
                // plane, exercising the multi-sub-triangle clipping path.
                let (view, proj) = if rng.chance() {
                    (
                        Mat4::identity(),
                        Mat4::orthographic(-1.0, 1.0, -1.0, 1.0, -1.0, 1.0),
                    )
                } else {
                    (
                        Mat4::look_at(Vec3::new(0.0, 0.0, 0.3), Vec3::ZERO, Vec3::UP),
                        Mat4::perspective(
                            60.0f32.to_radians(),
                            width as f32 / height as f32,
                            0.5,
                            100.0,
                        ),
                    )
                };
                let light_dir = Vec3::new(
                    rng.range(-1.0, 1.0),
                    rng.range(-1.0, 1.0),
                    rng.range(-1.0, 1.0),
                );
                let light_color = Vec3::new(
                    rng.range(0.0, 1.5),
                    rng.range(0.0, 1.5),
                    rng.range(0.0, 1.5),
                );

                // Two overlapping passes exercise depth ordering across passes.
                for _ in 0..2 {
                    let model = Mat4::translation(Vec3::new(
                        rng.range(-0.1, 0.1),
                        rng.range(-0.1, 0.1),
                        rng.range(-0.1, 0.1),
                    ));
                    serial.draw_mesh(
                        &mut fb_serial,
                        &vertices,
                        &indices,
                        &model,
                        &view,
                        &proj,
                        light_dir,
                        light_color,
                    );
                    parallel.draw_mesh(
                        &mut fb_parallel,
                        &vertices,
                        &indices,
                        &model,
                        &view,
                        &proj,
                        light_dir,
                        light_color,
                    );
                }

                assert_eq!(
                    fb_serial.color_buffer, fb_parallel.color_buffer,
                    "parallel color mismatch for {width}x{height} {:?}",
                    serial.shading_model
                );
                assert_eq!(
                    fb_serial.depth_buffer, fb_parallel.depth_buffer,
                    "parallel depth mismatch for {width}x{height} {:?}",
                    serial.shading_model
                );
                assert_eq!(
                    serial.stats, parallel.stats,
                    "parallel stats mismatch for {width}x{height} cull={:?} shading={:?} depth={:?} tris={}",
                    serial.cull_mode,
                    serial.shading_model,
                    fb_serial.depth_test,
                    indices.len() / 3
                );
            }
        }
    }

    // ---- Near-plane clipping equivalence ------------------------------------

    /// Reference near-plane clipping: verbatim copy of `process_triangle`'s
    /// splitting, with each sub-triangle sent to the reference rasterizer.
    #[allow(clippy::too_many_arguments)]
    fn process_triangle_reference(
        rasterizer: &Rasterizer,
        fb: &mut FrameBuffer,
        v0: &TransformedVertex,
        v1: &TransformedVertex,
        v2: &TransformedVertex,
        light_dir: Vec3,
        light_color: Vec3,
        cam_pos: Vec3,
        stats: &mut RasterizerStats,
    ) {
        let near_eps = 0.001f32;
        let in0 = v0.clip_pos.w >= near_eps;
        let in1 = v1.clip_pos.w >= near_eps;
        let in2 = v2.clip_pos.w >= near_eps;
        match (in0 as u8) + (in1 as u8) + (in2 as u8) {
            0 => {}
            3 => rasterize_triangle_reference(
                rasterizer,
                fb,
                v0,
                v1,
                v2,
                light_dir,
                light_color,
                cam_pos,
                stats,
                EdgeRule::Canonical,
            ),
            1 => {
                let (v_in, v_out1, v_out2) = if in0 {
                    (v0, v1, v2)
                } else if in1 {
                    (v1, v2, v0)
                } else {
                    (v2, v0, v1)
                };
                let t1 = (near_eps - v_in.clip_pos.w) / (v_out1.clip_pos.w - v_in.clip_pos.w);
                let t2 = (near_eps - v_in.clip_pos.w) / (v_out2.clip_pos.w - v_in.clip_pos.w);
                let new_v1 = lerp_transformed(v_in, v_out1, t1);
                let new_v2 = lerp_transformed(v_in, v_out2, t2);
                rasterize_triangle_reference(
                    rasterizer,
                    fb,
                    v_in,
                    &new_v1,
                    &new_v2,
                    light_dir,
                    light_color,
                    cam_pos,
                    stats,
                    EdgeRule::Canonical,
                );
            }
            2 => {
                let (v_in1, v_in2, v_out) = if !in0 {
                    (v1, v2, v0)
                } else if !in1 {
                    (v2, v0, v1)
                } else {
                    (v0, v1, v2)
                };
                let t1 = (near_eps - v_in1.clip_pos.w) / (v_out.clip_pos.w - v_in1.clip_pos.w);
                let t2 = (near_eps - v_in2.clip_pos.w) / (v_out.clip_pos.w - v_in2.clip_pos.w);
                let new_v1 = lerp_transformed(v_in1, v_out, t1);
                let new_v2 = lerp_transformed(v_in2, v_out, t2);
                rasterize_triangle_reference(
                    rasterizer,
                    fb,
                    v_in1,
                    v_in2,
                    &new_v2,
                    light_dir,
                    light_color,
                    cam_pos,
                    stats,
                    EdgeRule::Canonical,
                );
                rasterize_triangle_reference(
                    rasterizer,
                    fb,
                    v_in1,
                    &new_v2,
                    &new_v1,
                    light_dir,
                    light_color,
                    cam_pos,
                    stats,
                    EdgeRule::Canonical,
                );
            }
            _ => unreachable!(),
        }
    }

    fn random_clip_vertex(rng: &mut Lcg) -> TransformedVertex {
        TransformedVertex {
            // w spans both sides of the near plane so 1- and 2-vertex
            // clipping cases occur.
            clip_pos: Vec4::new(
                rng.range(-2.0, 2.0),
                rng.range(-2.0, 2.0),
                rng.range(-1.0, 1.0),
                rng.range(-2.0, 2.0),
            ),
            world_pos: Vec3::new(
                rng.range(-3.0, 3.0),
                rng.range(-3.0, 3.0),
                rng.range(-3.0, 3.0),
            ),
            world_normal: Vec3::new(
                rng.range(-1.0, 1.0),
                rng.range(-1.0, 1.0),
                rng.range(-1.0, 1.0),
            ),
            uv: Vec2::new(rng.range(-3.0, 3.0), rng.range(-3.0, 3.0)),
            color: Vec4::new(
                rng.range(0.0, 1.0),
                rng.range(0.0, 1.0),
                rng.range(0.0, 1.0),
                rng.range(0.0, 1.0),
            ),
        }
    }

    #[test]
    fn test_optimized_clipping_matches_reference_on_near_plane_triangles() {
        let mut rng = Lcg::seeded(0xC11F_1234_5678_9ABC);
        let shading_models = [
            ShadingModel::Flat,
            ShadingModel::Gouraud,
            ShadingModel::Phong,
        ];
        let depth_tests = [
            DepthTest::Less,
            DepthTest::LessEqual,
            DepthTest::Always,
            DepthTest::None,
        ];
        let (width, height) = (37u32, 29u32);
        let mut clipped_triangles = 0;

        for _ in 0..24 {
            let mut rasterizer = Rasterizer::new();
            rasterizer.parallel = false;
            rasterizer.shading_model = shading_models[rng.below(3) as usize];
            rasterizer.cull_mode = [CullMode::None, CullMode::Back, CullMode::Front]
                [rng.below(3) as usize];
            rasterizer.ambient_intensity = rng.range(0.0, 0.8);
            rasterizer.active_texture = if rng.chance() {
                Some(random_texture(&mut rng, true))
            } else {
                None
            };
            rasterizer.active_normal_map = if rng.chance() {
                Some(random_texture(&mut rng, true))
            } else {
                None
            };

            let mut fb_reference = FrameBuffer::new(width, height);
            fb_reference.clear(rng.next_u32(), rng.range(0.5, 1.5));
            fb_reference.set_depth_test(depth_tests[rng.below(4) as usize]);
            let mut fb_optimized = fb_reference.clone();

            let cam_pos = Vec3::new(
                rng.range(-4.0, 4.0),
                rng.range(-4.0, 4.0),
                rng.range(-4.0, 4.0),
            );
            let light_dir = Vec3::new(
                rng.range(-1.0, 1.0),
                rng.range(-1.0, 1.0),
                rng.range(-1.0, 1.0),
            );
            let light_color = Vec3::new(
                rng.range(0.0, 1.5),
                rng.range(0.0, 1.5),
                rng.range(0.0, 1.5),
            );
            let light = LightSetup::new(light_dir, light_color, rasterizer.ambient_intensity);

            for _ in 0..8 {
                let v0 = random_clip_vertex(&mut rng);
                let v1 = random_clip_vertex(&mut rng);
                let v2 = random_clip_vertex(&mut rng);
                let in_count = [&v0, &v1, &v2]
                    .iter()
                    .filter(|v| v.clip_pos.w >= 0.001)
                    .count();
                if in_count == 1 || in_count == 2 {
                    clipped_triangles += 1;
                }

                let mut reference_stats = RasterizerStats::default();
                let mut optimized_stats = RasterizerStats::default();
                process_triangle_reference(
                    &rasterizer,
                    &mut fb_reference,
                    &v0,
                    &v1,
                    &v2,
                    light_dir,
                    light_color,
                    cam_pos,
                    &mut reference_stats,
                );
                rasterizer.process_triangle(
                    &mut fb_optimized,
                    &v0,
                    &v1,
                    &v2,
                    &light,
                    cam_pos,
                    rasterizer.active_texture.as_ref(),
                    rasterizer.active_normal_map.as_ref(),
                    &mut optimized_stats,
                    TileBounds::full(width, height),
                );
                assert_eq!(
                    optimized_stats, reference_stats,
                    "clipping stats mismatch for {width}x{height}"
                );
            }

            assert_eq!(
                fb_reference.color_buffer, fb_optimized.color_buffer,
                "clipping color mismatch for {width}x{height}"
            );
            assert_eq!(
                fb_reference.depth_buffer, fb_optimized.depth_buffer,
                "clipping depth mismatch for {width}x{height}"
            );
        }

        assert!(
            clipped_triangles > 0,
            "the test must exercise near-plane clipping"
        );
    }

    // ---- Non-finite coordinate rejection ------------------------------------

    #[test]
    fn non_finite_screen_coordinates_are_rejected() {
        let mut rasterizer = Rasterizer::new();
        rasterizer.shading_model = ShadingModel::Flat;
        rasterizer.cull_mode = CullMode::None;
        let light = LightSetup::new(Vec3::UP, Vec3::ONE, 0.2);
        // w == 0 makes 1/w infinite and every NDC component 0 * inf = NaN.
        let vertex = TransformedVertex {
            clip_pos: Vec4::new(0.0, 0.0, 0.0, 0.0),
            world_pos: Vec3::ZERO,
            world_normal: Vec3::UP,
            uv: Vec2::ZERO,
            color: Vec4::ONE,
        };
        assert!(
            !finite_vec3(rasterizer.to_screen(&vertex, 8.0, 8.0).screen),
            "the test vertex must produce non-finite screen coordinates"
        );

        for depth_test in [
            DepthTest::Less,
            DepthTest::LessEqual,
            DepthTest::Always,
            DepthTest::None,
        ] {
            let mut fb = FrameBuffer::new(8, 8);
            fb.clear(rgba_to_u32(1, 2, 3, 255), 0.5);
            fb.set_depth_test(depth_test);
            let color_before = fb.color_buffer.clone();
            let depth_before = fb.depth_buffer.clone();
            let mut stats = RasterizerStats::default();
            rasterizer.rasterize_triangle(
                &mut fb,
                &vertex,
                &vertex,
                &vertex,
                &light,
                Vec3::ZERO,
                None,
                None,
                &mut stats,
                TileBounds::full(8, 8),
            );
            assert_eq!(fb.color_buffer, color_before, "color written: {depth_test:?}");
            assert_eq!(fb.depth_buffer, depth_before, "depth written: {depth_test:?}");
            assert_eq!(stats.fragments_processed, 0, "fragment accepted: {depth_test:?}");
            assert_eq!(stats.triangles_rendered, 0, "triangle counted: {depth_test:?}");
        }
    }

    // ---- Shared-edge ownership (OpenGL top-left rule) ----------------------

    #[test]
    fn shared_edge_pixels_are_owned_by_exactly_one_triangle() {
        // Screen (sx, sy) for an 8x8 target, y pointing down, maps to clip
        // space with w = 1: the rasterizer's own y-flip is exercised too.
        let vertex = |sx: f32, sy: f32, color: Vec4| TransformedVertex {
            clip_pos: Vec4::new(2.0 * sx / 8.0 - 1.0, 1.0 - 2.0 * sy / 8.0, 0.0, 1.0),
            world_pos: Vec3::ZERO,
            world_normal: Vec3::UP,
            uv: Vec2::ZERO,
            color,
        };
        let red = Vec4::new(1.0, 0.0, 0.0, 1.0);
        let green = Vec4::new(0.0, 1.0, 0.0, 1.0);
        let background = rgba_to_u32(0, 0, 255, 255);

        let mut rasterizer = Rasterizer::new();
        rasterizer.parallel = false;
        rasterizer.shading_model = ShadingModel::Flat;
        rasterizer.cull_mode = CullMode::None;
        let light = LightSetup::new(Vec3::UP, Vec3::ONE, 0.2);
        let draw = |rasterizer: &mut Rasterizer, fb: &mut FrameBuffer, tri: &[TransformedVertex; 3]| {
            let mut stats = RasterizerStats::default();
            rasterizer.rasterize_triangle(
                fb,
                &tri[0],
                &tri[1],
                &tri[2],
                &light,
                Vec3::ZERO,
                None,
                None,
                &mut stats,
                TileBounds::full(8, 8),
            );
        };

        // Square (0,0)-(8,8) split along the main diagonal. In screen space
        // (y down, positive area after normalisation) the top-right triangle's
        // diagonal edge runs (8,8)->(0,0): dy < 0, a left edge, which OpenGL
        // owns. The bottom-left triangle's diagonal edge runs (0,0)->(8,8):
        // neither top nor left, so it must reject the shared pixels.
        let top_right = [vertex(0.0, 0.0, red), vertex(8.0, 0.0, red), vertex(8.0, 8.0, red)];
        let bottom_left =
            [vertex(0.0, 0.0, green), vertex(8.0, 8.0, green), vertex(0.0, 8.0, green)];

        for order in [[&top_right, &bottom_left], [&bottom_left, &top_right]] {
            let mut fb = FrameBuffer::new(8, 8);
            fb.clear(background, 1.0);
            for triangle in order {
                draw(&mut rasterizer, &mut fb, triangle);
            }
            for i in 0..8 {
                let (r, g, _b, _a) = u32_to_rgba(fb.get_pixel(i, i));
                assert!(
                    r > g,
                    "pixel ({i},{i}) on the shared diagonal must belong to the top-right \
                     triangle, got r={r} g={g}"
                );
            }
        }

        // Per-triangle coverage is a partition of the square: no pixel is
        // covered twice and none is missed.
        let mut fb_top = FrameBuffer::new(8, 8);
        fb_top.clear(background, 1.0);
        let mut fb_bottom = fb_top.clone();
        draw(&mut rasterizer, &mut fb_top, &top_right);
        draw(&mut rasterizer, &mut fb_bottom, &bottom_left);
        let covered = |fb: &FrameBuffer, x: u32, y: u32| fb.get_pixel(x, y) != background;
        for y in 0..8 {
            for x in 0..8 {
                assert!(
                    covered(&fb_top, x, y) ^ covered(&fb_bottom, x, y),
                    "pixel ({x},{y}) must be covered by exactly one triangle"
                );
            }
        }

        // Horizontal shared edge at y = 4.5: the below triangle's edge runs
        // (0,4.5)->(8,4.5), dx > 0 with dy == 0, i.e. a top edge, so it owns
        // the row; the above triangle's edge runs the other way (not owned).
        let above = [
            vertex(0.0, 0.0, red),
            vertex(8.0, 4.5, red),
            vertex(0.0, 4.5, red),
        ];
        let below = [
            vertex(0.0, 4.5, green),
            vertex(8.0, 4.5, green),
            vertex(0.0, 8.0, green),
        ];
        for order in [[&above, &below], [&below, &above]] {
            let mut fb = FrameBuffer::new(8, 8);
            fb.clear(background, 1.0);
            for triangle in order {
                draw(&mut rasterizer, &mut fb, triangle);
            }
            for x in 0..8 {
                let (r, g, _b, _a) = u32_to_rgba(fb.get_pixel(x, 4));
                assert!(
                    g > r,
                    "pixel ({x},4) on the shared horizontal edge must belong to the below \
                     triangle, got r={r} g={g}"
                );
            }
        }
    }

    /// Draws two triangles sharing the edge A-B (one on each side) into
    /// separate framebuffers and reports whether each covers the pixel centre
    /// at `p`. The shared edge is directed A->B in the first triangle and
    /// B->A in the second, so the OpenGL top-left owner is the B->A one when
    /// A->B runs down (`dy > 0`) and the A->B one otherwise.
    fn shared_edge_coverage(
        a: (f32, f32),
        b: (f32, f32),
        p: (f32, f32),
        size: u32,
    ) -> (bool, bool) {
        let (w, h) = (size as f32, size as f32);
        let vertex = |sx: f32, sy: f32, color: Vec4| TransformedVertex {
            clip_pos: Vec4::new(2.0 * sx / w - 1.0, 1.0 - 2.0 * sy / h, 0.0, 1.0),
            world_pos: Vec3::ZERO,
            world_normal: Vec3::UP,
            uv: Vec2::ZERO,
            color,
        };
        let red = Vec4::new(1.0, 0.0, 0.0, 1.0);
        let green = Vec4::new(0.0, 1.0, 0.0, 1.0);
        let background = rgba_to_u32(0, 0, 255, 255);

        let mut rasterizer = Rasterizer::new();
        rasterizer.parallel = false;
        rasterizer.shading_model = ShadingModel::Flat;
        rasterizer.cull_mode = CullMode::None;
        let light = LightSetup::new(Vec3::UP, Vec3::ONE, 0.2);
        let draw = |rasterizer: &mut Rasterizer, fb: &mut FrameBuffer, tri: &[TransformedVertex; 3]| {
            let mut stats = RasterizerStats::default();
            rasterizer.rasterize_triangle(
                fb,
                &tri[0],
                &tri[1],
                &tri[2],
                &light,
                Vec3::ZERO,
                None,
                None,
                &mut stats,
                TileBounds::full(size, size),
            );
        };

        // Midpoint and a perpendicular offset put each triangle on one side
        // of AB.
        let m = ((a.0 + b.0) * 0.5, (a.1 + b.1) * 0.5);
        let (nx, ny) = (a.1 - b.1, b.0 - a.0);
        let len = (nx * nx + ny * ny).sqrt();
        let (nx, ny) = (nx / len * 20.0, ny / len * 20.0);
        let c = (m.0 + nx, m.1 + ny);
        let d = (m.0 - nx, m.1 - ny);

        // A->B keeps a positive area in the first triangle, B->A in the second.
        let first = [vertex(a.0, a.1, red), vertex(b.0, b.1, red), vertex(c.0, c.1, red)];
        let second = [vertex(b.0, b.1, green), vertex(a.0, a.1, green), vertex(d.0, d.1, green)];

        let mut fb_first = FrameBuffer::new(size, size);
        fb_first.clear(background, 1.0);
        let mut fb_second = fb_first.clone();
        draw(&mut rasterizer, &mut fb_first, &first);
        draw(&mut rasterizer, &mut fb_second, &second);

        let (x, y) = (p.0 as u32, p.1 as u32);
        (
            fb_first.get_pixel(x, y) != background,
            fb_second.get_pixel(x, y) != background,
        )
    }

    #[test]
    fn shared_edge_at_large_coordinates_is_owned_by_exactly_one_triangle() {
        // Wave-10 counterexample coordinates: A=(582.544,443.643),
        // B=(856.656,782.699), P=(780.5,688.5) at ~1024 scale. The f32
        // cancellation in the edge function is far larger than an absolute
        // 1e-5 epsilon, so the tolerance band must scale with the products.
        let (first, second) = shared_edge_coverage(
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
        let (first, second) = shared_edge_coverage(
            (422.00635, 1191.2214),
            (1135.2972, 27.283276),
            (778.5, 609.5),
            1200,
        );
        // A->B runs up (dy < 0): the top-left owner.
        assert!(first, "the top-left owner must cover the shared-edge pixel");
        assert!(!second, "the non-owner must not cover the shared-edge pixel");
    }

    // ---- Overflow past the non-finite guard --------------------------------

    fn overflow_vertex(x: f32, y: f32) -> TransformedVertex {
        TransformedVertex {
            clip_pos: Vec4::new(x, y, 0.0, 0.001),
            world_pos: Vec3::ZERO,
            world_normal: Vec3::UP,
            uv: Vec2::ZERO,
            color: Vec4::ONE,
        }
    }

    fn in_range_vertex(x: f32, y: f32) -> TransformedVertex {
        TransformedVertex {
            clip_pos: Vec4::new(x, y, 0.0, 0.8),
            world_pos: Vec3::ZERO,
            world_normal: Vec3::UP,
            uv: Vec2::ZERO,
            color: Vec4::ONE,
        }
    }

    #[test]
    fn overflowing_projection_never_poisons_the_framebuffer() {
        let mut rasterizer = Rasterizer::new();
        rasterizer.parallel = false;
        rasterizer.shading_model = ShadingModel::Flat;
        rasterizer.cull_mode = CullMode::None;
        let light = LightSetup::new(Vec3::UP, Vec3::ONE, 0.2);

        // Finite clip coordinates with a tiny w project to screen coordinates
        // around 4e20: still finite, so the screen-coordinate guard passes,
        // but area and edge terms overflow f32 downstream.
        let huge_x = overflow_vertex(1.0e17, 0.0);
        let huge_y = overflow_vertex(0.0, 1.0e17);
        let huge_both = overflow_vertex(1.0e17, 1.0e17);
        let small_a = in_range_vertex(-0.5, -0.5);
        let small_b = in_range_vertex(0.5, -0.5);
        let cases = [
            [huge_x, huge_y, small_a],
            [huge_x, small_a, huge_y],
            [small_a, huge_x, huge_y],
            [huge_x, huge_y, huge_both],
            [huge_x, small_a, small_b],
            [huge_y, small_a, small_b],
        ];

        for (case_index, [v0, v1, v2]) in cases.into_iter().enumerate() {
            for depth_test in [
                DepthTest::Less,
                DepthTest::LessEqual,
                DepthTest::Always,
                DepthTest::None,
            ] {
                let mut fb = FrameBuffer::new(8, 8);
                fb.clear(rgba_to_u32(10, 20, 30, 255), 0.5);
                fb.set_depth_test(depth_test);
                let mut stats = RasterizerStats::default();
                rasterizer.rasterize_triangle(
                    &mut fb,
                    &v0,
                    &v1,
                    &v2,
                    &light,
                    Vec3::ZERO,
                    None,
                    None,
                    &mut stats,
                    TileBounds::full(8, 8),
                );

                assert!(
                    fb.depth_buffer.iter().all(|depth| depth.is_finite()),
                    "non-finite depth written for case {case_index} under {depth_test:?}"
                );
                // The NaN colour cast rounds to a fully transparent black, which
                // an opaque shaded fragment can never produce.
                assert!(
                    fb.color_buffer.iter().all(|&color| color != 0),
                    "NaN-cast colour written for case {case_index} under {depth_test:?}"
                );
            }

            // Wireframe walks the same saturated coordinates with Bresenham;
            // it must stay finite and touch no pixel outside the target.
            // Wireframe-only shading returns right after the edges, so the
            // fragment count measures the walk alone.
            rasterizer.shading_model = ShadingModel::Wireframe;
            let mut fb = FrameBuffer::new(8, 8);
            fb.clear(rgba_to_u32(10, 20, 30, 255), 0.5);
            fb.set_depth_test(DepthTest::Always);
            let mut stats = RasterizerStats::default();
            rasterizer.rasterize_triangle(
                &mut fb,
                &v0,
                &v1,
                &v2,
                &light,
                Vec3::ZERO,
                None,
                None,
                &mut stats,
                TileBounds::full(8, 8),
            );
            rasterizer.shading_model = ShadingModel::Flat;
            assert!(
                fb.depth_buffer.iter().all(|depth| depth.is_finite()),
                "non-finite wireframe depth for case {case_index}"
            );
            assert!(
                stats.fragments_processed <= 3 * (8 + 8) as u64,
                "wireframe walk was not clipped to the target: {} fragments for case {case_index}",
                stats.fragments_processed
            );
        }
    }

    #[test]
    fn wireframe_segments_are_clipped_to_the_framebuffer_before_walking() {
        // i32::MAX is what a 4e20 screen coordinate saturates to.
        let far = i32::MAX;
        let (ax, ay, _, bx, by, _) = clip_line_to_rect(far, 4, 0.5, 2, 6, 0.9, 7, 7)
            .expect("a crossing segment must be clipped, not dropped");
        for (x, y) in [(ax, ay), (bx, by)] {
            assert!(
                (0..=7).contains(&x) && (0..=7).contains(&y),
                "endpoint ({x}, {y}) outside the framebuffer"
            );
        }
        let walk = (bx - ax).abs().max((by - ay).abs());
        assert!(
            walk <= 14,
            "clipped walk must be bounded by the framebuffer, got {walk}"
        );

        // In-bounds segments are returned bit-exactly.
        assert_eq!(
            clip_line_to_rect(1, 2, 0.25, 6, 5, 0.75, 7, 7),
            Some((1, 2, 0.25, 6, 5, 0.75))
        );
        // A segment that misses the rectangle is dropped.
        assert_eq!(clip_line_to_rect(-10, -10, 0.0, -1, -1, 1.0, 7, 7), None);
        // A zero-sized target draws nothing.
        assert_eq!(clip_line_to_rect(0, 0, 0.0, 5, 5, 1.0, -1, 7), None);
    }

    // ---- Panic-safe draw state ----------------------------------------------

    #[test]
    fn test_draw_mesh_restores_state_when_rasterization_panics() {
        let mut rasterizer = Rasterizer::new();
        rasterizer.parallel = false;
        rasterizer.shading_model = ShadingModel::Flat;
        rasterizer.cull_mode = CullMode::None;
        rasterizer.active_texture = Some(Texture::new("panic-tex", 4, 4, TextureFormat::RGBA8));
        rasterizer.active_normal_map =
            Some(Texture::new("panic-normal", 4, 4, TextureFormat::RGBA8));

        let ortho = Mat4::orthographic(-1.0, 1.0, -1.0, 1.0, -1.0, 1.0);
        let vertices = vec![
            Vertex::new(Vec3::new(0.0, 0.5, 0.0)),
            Vertex::new(Vec3::new(-0.5, -0.5, 0.0)),
            Vertex::new(Vec3::new(0.5, -0.5, 0.0)),
        ];
        let mut fb = FrameBuffer::new(16, 16);
        rasterizer.draw_mesh(
            &mut fb,
            &vertices,
            &[0, 1, 2],
            &Mat4::identity(),
            &Mat4::identity(),
            &ortho,
            Vec3::UP,
            Vec3::ONE,
        );
        let scratch_capacity = rasterizer.scratch.capacity();
        assert!(scratch_capacity >= vertices.len());

        // The framebuffer fields are public, so a short buffer is constructible;
        // writing a fragment then panics mid-draw.
        let mut short = FrameBuffer::new(16, 16);
        short.color_buffer.clear();
        short.depth_buffer.clear();
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            rasterizer.draw_mesh(
                &mut short,
                &vertices,
                &[0, 1, 2],
                &Mat4::identity(),
                &Mat4::identity(),
                &ortho,
                Vec3::UP,
                Vec3::ONE,
            );
        }));
        assert!(result.is_err(), "the short framebuffer must panic");
        assert!(
            rasterizer.active_texture.is_some(),
            "active texture lost during unwind"
        );
        assert!(
            rasterizer.active_normal_map.is_some(),
            "active normal map lost during unwind"
        );
        assert_eq!(
            rasterizer.scratch.capacity(),
            scratch_capacity,
            "scratch buffer lost during unwind"
        );

        // The restored state must still be usable for the next draw.
        rasterizer.draw_mesh(
            &mut fb,
            &vertices,
            &[0, 1, 2],
            &Mat4::identity(),
            &Mat4::identity(),
            &ortho,
            Vec3::UP,
            Vec3::ONE,
        );
        assert_eq!(rasterizer.stats().triangles_rendered, 2);
    }

    // ---- Watertight quad rasterization --------------------------------------

    /// The two triangulations of a quad whose corners are ordered
    /// bottom-left, bottom-right, top-left, top-right: the anti-diagonal
    /// (0-3) and the main diagonal (1-2).
    const QUAD_TRIANGULATIONS: [[[usize; 3]; 2]; 2] =
        [[[0, 1, 3], [0, 3, 2]], [[0, 1, 2], [2, 1, 3]]];

    fn quad_vertices(corners: [Vec3; 4], view: &Mat4, proj: &Mat4) -> [TransformedVertex; 4] {
        corners.map(|corner| {
            let view_pos = view.transform_point(corner);
            TransformedVertex {
                clip_pos: *proj * Vec4::new(view_pos.x, view_pos.y, view_pos.z, 1.0),
                world_pos: corner,
                world_normal: Vec3::UP,
                uv: Vec2::ZERO,
                color: Vec4::ONE,
            }
        })
    }

    /// Rasterizes both triangles of the quad with `draw`, each into its own
    /// framebuffer, and returns how many of them covered each pixel. The
    /// framebuffers are cleared to depth 1.0 and every quad fragment is
    /// nearer than that, so a depth other than the clear value marks
    /// coverage.
    fn quad_coverage(
        width: u32,
        height: u32,
        vertices: &[TransformedVertex; 4],
        triangles: [[usize; 3]; 2],
        mut draw: impl FnMut(&mut FrameBuffer, [&TransformedVertex; 3]),
    ) -> Vec<u8> {
        let mut coverage = vec![0u8; (width * height) as usize];
        for tri in triangles {
            let mut fb = FrameBuffer::new(width, height);
            fb.clear(0, 1.0);
            draw(&mut fb, [&vertices[tri[0]], &vertices[tri[1]], &vertices[tri[2]]]);
            for (count, &depth) in coverage.iter_mut().zip(&fb.depth_buffer) {
                if depth != 1.0 {
                    *count += 1;
                }
            }
        }
        coverage
    }

    /// Pixels whose centre lies at least `margin` pixels inside the projected
    /// quad; `screen` is indexed by corner and the perimeter order is
    /// `0, 1, 3, 2`.
    fn quad_interior(width: u32, height: u32, screen: [(f32, f32); 4], margin: f32) -> Vec<bool> {
        const PERIMETER: [usize; 4] = [0, 1, 3, 2];
        let mut area = 0.0f64;
        for k in 0..4 {
            let (x0, y0) = screen[PERIMETER[k]];
            let (x1, y1) = screen[PERIMETER[(k + 1) % 4]];
            area += x0 as f64 * y1 as f64 - x1 as f64 * y0 as f64;
        }
        let sign = if area >= 0.0 { 1.0f32 } else { -1.0 };
        let mut interior = vec![false; (width * height) as usize];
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
                interior[(y * width + x) as usize] = inside;
            }
        }
        interior
    }

    fn screen_positions(
        rasterizer: &Rasterizer,
        vertices: &[TransformedVertex; 4],
        width: u32,
        height: u32,
    ) -> [(f32, f32); 4] {
        vertices.map(|v| {
            let sv = rasterizer.to_screen(&v, width as f32, height as f32);
            (sv.screen.x, sv.screen.y)
        })
    }

    /// Runs the quad sweep and returns `(bad, interior)` counts, summed over
    /// every configuration: `bad` pixels covered twice or (when inside) not
    /// at all, and `interior` pixels checked. `rule` selects the rule the
    /// test-only reference implementation applies; `None` uses the
    /// production rasterizer.
    fn sweep_quads(rule: Option<EdgeRule>) -> (usize, usize) {
        let mut rasterizer = Rasterizer::new();
        rasterizer.parallel = false;
        rasterizer.shading_model = ShadingModel::Flat;
        rasterizer.cull_mode = CullMode::None;
        let light = LightSetup::new(Vec3::UP, Vec3::ONE, 0.2);

        let mut bad = 0usize;
        let mut interior_total = 0usize;
        for &(width, height) in &[(64u32, 64u32), (100, 100), (97, 61), (37, 53)] {
            let proj = Mat4::perspective(
                60.0f32.to_radians(),
                width as f32 / height as f32,
                0.1,
                100.0,
            );
            for &half in &[0.3f32, 0.75, 1.0, 2.5] {
                for &depth in &[1.7f32, 2.0, 3.0, 4.3, 7.9] {
                    for &(cx, cy) in &[(0.0f32, 0.0f32), (0.37, -0.21), (-0.8, 0.55)] {
                        for &angle in &[0.0f32, 0.5, 1.1] {
                            let (sin, cos) = angle.sin_cos();
                            let corner = |x: f32, y: f32| {
                                Vec3::new(cx + x * cos - y * sin, cy + x * sin + y * cos, -depth)
                            };
                            let corners = [
                                corner(-half, -half),
                                corner(half, -half),
                                corner(-half, half),
                                corner(half, half),
                            ];
                            let vertices = quad_vertices(corners, &Mat4::identity(), &proj);
                            let screen = screen_positions(&rasterizer, &vertices, width, height);
                            let interior = quad_interior(width, height, screen, 1.0);
                            for triangles in QUAD_TRIANGULATIONS {
                                let mut draw = |fb: &mut FrameBuffer, tri: [&TransformedVertex; 3]| {
                                    let mut stats = RasterizerStats::default();
                                    match rule {
                                        None => {
                                            rasterizer.rasterize_triangle(
                                                fb,
                                                tri[0],
                                                tri[1],
                                                tri[2],
                                                &light,
                                                Vec3::ZERO,
                                                None,
                                                None,
                                                &mut stats,
                                                TileBounds::full(width, height),
                                            );
                                        }
                                        Some(rule) => rasterize_triangle_reference(
                                            &rasterizer,
                                            fb,
                                            tri[0],
                                            tri[1],
                                            tri[2],
                                            Vec3::UP,
                                            Vec3::ONE,
                                            Vec3::ZERO,
                                            &mut stats,
                                            rule,
                                        ),
                                    }
                                };
                                let coverage =
                                    quad_coverage(width, height, &vertices, triangles, &mut draw);
                                for (&count, &inside) in coverage.iter().zip(&interior) {
                                    if count > 1 {
                                        bad += 1;
                                    }
                                    if inside {
                                        interior_total += 1;
                                        if count != 1 {
                                            bad += 1;
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
        (bad, interior_total)
    }

    /// The reported case (found while pinning particle instancing): at 64x64
    /// with fov 60, a centred quad of size 2 at z = 2 (camera at (0, 0, -1), so
    /// 3 units in front) split like `ParticleInstance::QUAD_INDICES`
    /// (`[0, 1, 3]`, `[0, 3, 2]`): pixel (14, 49) on the shared diagonal was
    /// covered by neither triangle.
    #[test]
    fn quad_diagonal_pixel_is_covered_by_exactly_one_triangle() {
        const SIZE: u32 = 64;
        const PIXEL: (u32, u32) = (14, 49);

        let proj = Mat4::perspective(60.0f32.to_radians(), 1.0, 0.1, 100.0);
        let view = Mat4::look_at(Vec3::new(0.0, 0.0, -1.0), Vec3::ZERO, Vec3::UP);
        let corners = [
            Vec3::new(-1.0, -1.0, 2.0),
            Vec3::new(1.0, -1.0, 2.0),
            Vec3::new(-1.0, 1.0, 2.0),
            Vec3::new(1.0, 1.0, 2.0),
        ];
        let vertices = quad_vertices(corners, &view, &proj);
        let mut rasterizer = Rasterizer::new();
        rasterizer.parallel = false;
        rasterizer.shading_model = ShadingModel::Flat;
        rasterizer.cull_mode = CullMode::None;
        let light = LightSetup::new(Vec3::UP, Vec3::ONE, 0.2);

        // Fingerprint of the reported case: the canonical shared edge at the
        // pixel centre evaluates to w = -6.866455e-5 with epsilon
        // 4.4365144e-5 (reported as -6.87e-5 and 4.44e-5), so the tolerance
        // band rejected it from both sides.
        let screen = screen_positions(&rasterizer, &vertices, SIZE, SIZE);
        let edge = canonical_edge(
            Vec3::new(screen[0].0, screen[0].1, 0.0),
            Vec3::new(screen[3].0, screen[3].1, 0.0),
        );
        let (px, py) = (PIXEL.0 as f32 + 0.5, PIXEL.1 as f32 + 0.5);
        let t = edge.dx * (py - edge.oy);
        let u = edge.dy * (px - edge.ox);
        let (w, eps) = (t - u, edge_epsilon(t, u));
        assert!(
            (w - -6.87e-5).abs() <= 1e-7 && (eps - 4.44e-5).abs() <= 1e-7,
            "case fingerprint changed: w = {w:e}, eps = {eps:e}"
        );

        let coverage = quad_coverage(SIZE, SIZE, &vertices, QUAD_TRIANGULATIONS[0], |fb, tri| {
            let mut stats = RasterizerStats::default();
            rasterizer.rasterize_triangle(
                fb,
                tri[0],
                tri[1],
                tri[2],
                &light,
                Vec3::ZERO,
                None,
                None,
                &mut stats,
                TileBounds::full(SIZE, SIZE),
            );
        });
        assert_eq!(
            coverage[(PIXEL.1 * SIZE + PIXEL.0) as usize], 1,
            "pixel {PIXEL:?} must be covered by exactly one triangle"
        );

        // Mutation control: the pre-canonical rule drops the pixel.
        let legacy = quad_coverage(SIZE, SIZE, &vertices, QUAD_TRIANGULATIONS[0], |fb, tri| {
            let mut stats = RasterizerStats::default();
            rasterize_triangle_reference(
                &rasterizer,
                fb,
                tri[0],
                tri[1],
                tri[2],
                Vec3::UP,
                Vec3::ONE,
                Vec3::ZERO,
                &mut stats,
                EdgeRule::Legacy,
            );
        });
        assert_eq!(
            legacy[(PIXEL.1 * SIZE + PIXEL.0) as usize], 0,
            "the legacy rule was expected to drop pixel {PIXEL:?}"
        );
    }

    /// Sweeps quads over sizes, depths, centres, viewports, rotations and both
    /// triangulations: every pixel with its centre clearly inside the quad is
    /// covered exactly once and no pixel is ever covered twice.
    #[test]
    fn quad_sweep_has_no_cracks_or_double_coverage() {
        let (bad, interior) = sweep_quads(None);
        assert_eq!(bad, 0, "{bad} pixels were cracked or double-covered");
        assert!(
            interior > 100_000,
            "the sweep checked only {interior} interior pixels"
        );
    }

    /// Mutation control for the sweep: the pre-canonical rule over the same
    /// configurations must be caught with cracks or double coverage, while
    /// the canonical rule through the same reference path stays clean. That
    /// proves the sweep discriminates the rule and not the drawing path.
    #[test]
    fn quad_sweep_detects_the_legacy_shared_edge_rule() {
        let (legacy_bad, _) = sweep_quads(Some(EdgeRule::Legacy));
        assert!(
            legacy_bad > 0,
            "the sweep did not detect the legacy shared-edge rule"
        );
        let (canonical_bad, _) = sweep_quads(Some(EdgeRule::Canonical));
        assert_eq!(
            canonical_bad, 0,
            "the reference canonical rule must pass the sweep"
        );
    }
}
