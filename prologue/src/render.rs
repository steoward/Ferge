//! OpenGL render pipeline for the Prologue.
//!
//! Mirrors the engine's existing PBR / sky / ground-shadow programs, but keeps the
//! static level in one immutable buffer built at load time and only rebuilds the
//! dynamic actor buffer each frame.

// The raw GL entry points below require a current context; that contract is
// documented once here.
#![allow(clippy::missing_safety_doc)]

use ow_math::{Mat4, Vec2, Vec3, Vec4};
use ow_platform::{gl, GlProgram};
use ow_render::mesh::Vertex;
use ow_render::gpu_deferred::{GpuCascade, GpuDeferred, GpuLighting, GpuMaterial, GpuObject};
use ow_render::pass::ShadowPass;
use ow_render::{
    GROUND_SHADOW_FRAGMENT_SHADER, GROUND_SHADOW_VERTEX_SHADER, PBR_FRAGMENT_SHADER,
    PBR_VERTEX_SHADER, SKY_DOME_FRAGMENT_SHADER, SKY_DOME_VERTEX_SHADER,
};
use ow_world::WaterBody;

use crate::geom::MeshBuf;
use crate::level::{Level, TextureSlot};

// ---------------------------------------------------------------------------
// Material parameters shared by the forward and deferred paths
// ---------------------------------------------------------------------------

// Both renderers describe the same scene, so they must agree on the surface
// parameters of each static group. Keep the numbers here instead of inlining
// them in the two code paths.

const STREET_METALLIC: f32 = 0.02;
const STREET_ROUGHNESS: f32 = 0.92;
const BANK_METALLIC: f32 = 0.12;
const BANK_ROUGHNESS: f32 = 0.70;
const REALBANK_METALLIC: f32 = 0.10;
const REALBANK_ROUGHNESS: f32 = 0.70;
const PROPS_METALLIC: f32 = 0.45;
const PROPS_ROUGHNESS: f32 = 0.45;
const ACTOR_METALLIC: f32 = 0.10;
const ACTOR_ROUGHNESS: f32 = 0.55;

// ---------------------------------------------------------------------------
// Camera and shadow cascades
// ---------------------------------------------------------------------------

/// Camera near plane. Shared by the projection and the cascade split scheme so
/// the fitted shadow slices match what is on screen.
const CAMERA_NEAR: f32 = 0.08;
/// Camera far plane, also covering the sky dome distance.
const CAMERA_FAR: f32 = 900.0;
/// Directional shadow cascades fitted every frame.
///
/// `ow-render` renders two or more cascades as a depth texture array; zero or
/// one keeps the legacy single shadow map. This is the value a future
/// `video.shadow_cascades` setting would drive through
/// [`Renderer::set_shadow_cascade_count`].
const SHADOW_CASCADE_COUNT: u32 = 4;
/// Resolution of the directional shadow map allocated by [`GpuDeferred`].
const SHADOW_MAP_SIZE: u32 = 1024;
// CSM only engages on the GPU with two or more cascades.
const _: () = assert!(SHADOW_CASCADE_COUNT >= 2);

// ---------------------------------------------------------------------------
// Water surface
// ---------------------------------------------------------------------------

/// Water sits just above the snow ground mesh (y = -0.02) and below the kerb
/// top, so the street stays dry while the bank reads as a shallow shore.
const WATER_LEVEL: f32 = 0.03;
/// Peak wave displacement. Kept below the freeboard to the opaque snow mesh
/// (`WATER_LEVEL - -0.02`), so a wave trough can never sink under the snow and
/// erase the river.
const WATER_WAVE_AMPLITUDE: f32 = 0.025;
// The trough must stay above the walkable ground; the snow mesh is another
// 2 cm lower, so this also keeps the river visible for every wave phase.
const _: () = assert!(WATER_LEVEL - WATER_WAVE_AMPLITUDE >= 0.0);
/// Grid spacing of the water mesh, in metres.
const WATER_CELL: f32 = 2.0;
/// Water depth at which the surface reaches its full deep-water shade.
const WATER_DEPTH_FALLOFF: f32 = 2.4;
/// Shallow band on both sides of the waterline fed to the shore
/// classification.
const WATER_SHORE_WIDTH: f32 = 1.0;
/// Width of the shoreline foam band, measured horizontally from the shore.
const WATER_FOAM_WIDTH: f32 = 2.2;
/// Alpha fade over the outer metres of the basin so the plane does not end on
/// a hard rectangle.
const WATER_EDGE_FADE: f32 = 3.0;
/// Depth of the river channel below the surrounding terrain.
const RIVER_CHANNEL_DEPTH: f32 = 2.2;
/// Inset from the basin edge over which the channel reaches full depth.
const RIVER_CHANNEL_WIDTH: f32 = 16.0;

const WATER_SHALLOW: Vec3 = Vec3::new(0.42, 0.50, 0.56);
const WATER_DEEP: Vec3 = Vec3::new(0.05, 0.11, 0.16);
const WATER_FOAM: Vec3 = Vec3::new(0.92, 0.95, 0.98);
const WATER_FOAM_BEACH: Vec3 = Vec3::new(0.84, 0.87, 0.92);

/// The water body: a river along the west side of the escape road that runs
/// under the railway at the far end.
fn water_bounds() -> (Vec2, Vec2) {
    let min = Vec2::new(
        -(crate::level::ROAD_HALF_WIDTH + 58.0),
        crate::level::ROAD_END_Z + 12.0,
    );
    let max = Vec2::new(-(crate::level::ROAD_HALF_WIDTH + 1.5), -8.0);
    (min, max)
}

/// River parameters shared by every vertex: level, downstream flow and a
/// gentle wave field travelling with the current.
fn river_water() -> WaterBody {
    let mut water = WaterBody::river(WATER_LEVEL, Vec3::new(0.0, 0.0, -1.0), 0.6);
    water.wave_amplitude = WATER_WAVE_AMPLITUDE;
    water.wave_length = 7.0;
    water.wave_speed = 0.9;
    water.wave_direction = Vec3::new(0.0, 0.0, -1.0);
    water.shoreline_width = WATER_SHORE_WIDTH;
    water
}

fn smoothstep(edge0: f32, edge1: f32, x: f32) -> f32 {
    let t = ((x - edge0) / (edge1 - edge0).max(1e-6)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// One water grid vertex before animation.
#[derive(Clone, Copy, Debug)]
struct WaterVertexBase {
    x: f32,
    z: f32,
    /// Level heightfield height under the vertex (the bank or bed).
    terrain: f32,
    /// Modelled river bed: the terrain incised by the channel.
    bed: f32,
    /// Horizontal distance in metres to the nearest shore (basin edge,
    /// terrain above the waterline, or an obstacle footprint).
    shore_inset: f32,
    /// Extra foam from geometry crossing the surface.
    splat_foam: f32,
}

/// Shading of one water vertex at a point in time.
#[derive(Clone, Copy, Debug)]
struct WaterShade {
    /// Animated surface height.
    surface: f32,
    /// Signed vertical distance from the surface to the bed (positive in water).
    shore_distance: f32,
    /// 0 on the shore, 1 in open water: drives colour absorption and opacity.
    depth: f32,
    /// Shoreline foam weight.
    foam: f32,
}

/// Opacity of the water surface for a depth/foam pair.
fn water_alpha(depth: f32, foam: f32) -> f32 {
    (0.28 + 0.52 * depth + 0.18 * foam).min(0.96)
}

/// Final colour and opacity for one shaded vertex. The foam tint is blended
/// continuously across the waterline instead of stepping with the shore zone.
fn water_surface_color(shade: &WaterShade, shore_inset: f32) -> (Vec3, f32) {
    let beach_mix = 1.0 - smoothstep(-0.6, 0.6, shade.shore_distance);
    let foam_color = WATER_FOAM.lerp(&WATER_FOAM_BEACH, beach_mix);
    let color = WATER_SHALLOW
        .lerp(&WATER_DEEP, shade.depth)
        .lerp(&foam_color, shade.foam);
    let edge_fade = smoothstep(0.0, WATER_EDGE_FADE, shore_inset);
    (color, water_alpha(shade.depth, shade.foam) * edge_fade)
}

/// Animated water plane.
///
/// The grid and its bed field are built once per level upload; the vertices
/// are re-emitted every frame from the [`WaterBody`], and the wave normal is
/// combined with a procedural normal map in the PBR pass.
struct WaterSurface {
    water: WaterBody,
    min: Vec2,
    max: Vec2,
    cols: usize,
    rows: usize,
    base: Vec<WaterVertexBase>,
    verts: Vec<Vertex>,
    indices: Vec<u32>,
}

impl WaterSurface {
    fn new(min: Vec2, max: Vec2) -> Self {
        let cols = (((max.x - min.x) / WATER_CELL).ceil() as usize).max(1);
        let rows = (((max.y - min.y) / WATER_CELL).ceil() as usize).max(1);

        let mut base = Vec::with_capacity((cols + 1) * (rows + 1));
        for row in 0..=rows {
            let z = min.y + (max.y - min.y) * row as f32 / rows as f32;
            for col in 0..=cols {
                let x = min.x + (max.x - min.x) * col as f32 / cols as f32;
                base.push(WaterVertexBase {
                    x,
                    z,
                    terrain: 0.0,
                    bed: 0.0,
                    shore_inset: 0.0,
                    splat_foam: 0.0,
                });
            }
        }

        let mut indices = Vec::with_capacity(cols * rows * 6);
        for row in 0..rows {
            for col in 0..cols {
                let a = (row * (cols + 1) + col) as u32;
                let b = a + 1;
                let d = a + (cols + 1) as u32;
                let e = d + 1;
                // Counter-clockwise seen from above (+Y).
                indices.extend_from_slice(&[a, d, b, b, d, e]);
            }
        }

        Self {
            water: river_water(),
            min,
            max,
            cols,
            rows,
            base,
            verts: Vec::with_capacity((cols + 1) * (rows + 1)),
            indices,
        }
    }

    fn apply_level(&mut self, level: &Level) {
        self.sample_bed(level);
        self.sample_shore_inset(level);
        self.splat_obstacle_foam(level);
        self.animate(0.0);
    }

    /// Samples the level heightfield under every vertex and models the river
    /// bed. The heightfield only knows the flat snow plane (plus the kerb and
    /// building floors), so the channel cross-section is incised into it:
    /// depth grows from the waterline at the basin banks towards the thalweg.
    ///
    /// Also clears the obstacle foam so a re-uploaded level cannot keep foam
    /// from geometry that no longer exists.
    fn sample_bed(&mut self, level: &Level) {
        for v in &mut self.base {
            let terrain = level.terrain_height(v.x, v.z).unwrap_or(self.water.level);
            let inset = (v.x - self.min.x)
                .min(self.max.x - v.x)
                .min(v.z - self.min.y)
                .min(self.max.y - v.z)
                .max(0.0);
            v.terrain = terrain;
            v.bed = terrain - RIVER_CHANNEL_DEPTH * smoothstep(0.0, RIVER_CHANNEL_WIDTH, inset);
            v.shore_inset = 0.0;
            v.splat_foam = 0.0;
        }
    }

    /// Horizontal distance from every vertex to the nearest shore, in metres.
    ///
    /// The shore is the basin edge, terrain rising above the waterline (the
    /// kerb/promenade on the east side), or a collider that pierces the
    /// surface. This is the distance foam and the edge fade are measured
    /// against; the vertical depth is only used for colour absorption.
    fn sample_shore_inset(&mut self, level: &Level) {
        /// Terrain march step, in metres.
        const MARCH_STEP: f32 = 1.0;

        for v in &mut self.base {
            let mut inset = (v.x - self.min.x)
                .min(self.max.x - v.x)
                .min(v.z - self.min.y)
                .min(self.max.y - v.z)
                .max(0.0);

            // Walk outward along the axes until the ground rises out of the
            // water. A vertex already on dry land has no waterline distance.
            if v.terrain > self.water.level {
                inset = 0.0;
            } else {
                for (dx, dz) in [(1.0, 0.0), (-1.0, 0.0), (0.0, 1.0), (0.0, -1.0)] {
                    let mut d = 0.0;
                    while d < inset {
                        d += MARCH_STEP;
                        if level
                            .terrain_height(v.x + dx * d, v.z + dz * d)
                            .is_some_and(|h| h > self.water.level)
                        {
                            inset = inset.min(d);
                            break;
                        }
                    }
                }
            }

            // Obstacles standing in the water are shores too.
            for c in &level.colliders {
                let (min, max) = (c.min(), c.max());
                if min.y > WATER_LEVEL || max.y <= WATER_LEVEL + 0.01 {
                    continue;
                }
                let dx = (min.x - v.x).max(0.0).max(v.x - max.x);
                let dz = (min.z - v.z).max(0.0).max(v.z - max.z);
                inset = inset.min((dx * dx + dz * dz).sqrt());
            }
            v.shore_inset = inset;
        }
    }

    /// Foam where geometry crosses the surface: box colliders that pierce it
    /// and thin static mesh detail (rails, sleepers, snow banks, guard-rail
    /// posts) whose colliders either do not exist or only cover the large
    /// structures.
    fn splat_obstacle_foam(&mut self, level: &Level) {
        // At least one grid cell, so a thin obstacle between vertices still
        // produces a continuous foam line instead of dots.
        const SPLAT_RADIUS: f32 = 2.0;

        for vertex in &mut self.base {
            for c in &level.colliders {
                let (min, max) = (c.min(), c.max());
                if min.y > WATER_LEVEL || max.y <= WATER_LEVEL + 0.01 {
                    continue;
                }
                let dx = (min.x - vertex.x).max(0.0).max(vertex.x - max.x);
                let dz = (min.z - vertex.z).max(0.0).max(vertex.z - max.z);
                let distance = (dx * dx + dz * dz).sqrt();
                if distance < SPLAT_RADIUS {
                    vertex.splat_foam = vertex.splat_foam.max(1.0 - distance / SPLAT_RADIUS);
                }
            }
        }

        let cell_x = (self.max.x - self.min.x) / self.cols as f32;
        let cell_z = (self.max.y - self.min.y) / self.rows as f32;
        for batch in &level.batches {
            for vertex in &batch.mesh.verts {
                let p = vertex.position;
                // Only geometry poking up through the surface contributes.
                if p.y < WATER_LEVEL + 0.01 || p.y > WATER_LEVEL + 0.6 {
                    continue;
                }
                if p.x < self.min.x
                    || p.x > self.max.x
                    || p.z < self.min.y
                    || p.z > self.max.y
                {
                    continue;
                }
                let col_f = (p.x - self.min.x) / cell_x;
                let row_f = (p.z - self.min.y) / cell_z;
                let span = SPLAT_RADIUS.max(cell_x).max(cell_z);
                let col0 = ((col_f - span / cell_x).floor().max(0.0)) as usize;
                let row0 = ((row_f - span / cell_z).floor().max(0.0)) as usize;
                let col1 = ((col_f + span / cell_x).ceil() as usize).min(self.cols);
                let row1 = ((row_f + span / cell_z).ceil() as usize).min(self.rows);
                for row in row0..=row1 {
                    for col in col0..=col1 {
                        let dx = (col as f32 - col_f) * cell_x;
                        let dz = (row as f32 - row_f) * cell_z;
                        let distance = (dx * dx + dz * dz).sqrt();
                        if distance >= SPLAT_RADIUS {
                            continue;
                        }
                        let weight = 1.0 - distance / SPLAT_RADIUS;
                        let target = &mut self.base[row * (self.cols + 1) + col];
                        target.splat_foam = target.splat_foam.max(weight);
                    }
                }
            }
        }
    }

    /// Water depth and foam at one vertex for `time`.
    fn shade(&self, base: &WaterVertexBase, time: f32) -> WaterShade {
        let pos = Vec3::new(base.x, 0.0, base.z);
        let surface = self.water.surface_height(pos, time);
        let shore_distance = self.water.shore_distance(pos, base.bed, time);
        let depth = smoothstep(0.0, WATER_DEPTH_FALLOFF, shore_distance.max(0.0));

        // Foam is a horizontal band around the shoreline, not a vertical
        // depth: a depth-based band would be many metres wide because the bed
        // drops slowly near the banks.
        let foam = (1.0 - smoothstep(0.0, WATER_FOAM_WIDTH, base.shore_inset))
            .max(base.splat_foam)
            .clamp(0.0, 1.0);

        WaterShade {
            surface,
            shore_distance,
            depth,
            foam,
        }
    }

    /// Rebuilds the vertices for `time` seconds.
    fn animate(&mut self, time: f32) {
        self.verts.clear();
        let flow = self.water.flow_velocity();
        for base in &self.base {
            let shade = self.shade(base, time);
            let (color, alpha) = water_surface_color(&shade, base.shore_inset);
            let uv = Vec2::new(
                base.x * 0.045 + flow.x * time * 0.02,
                base.z * 0.045 + flow.z * time * 0.02,
            );
            let pos = Vec3::new(base.x, shade.surface, base.z);
            let normal = self.water.surface_normal(pos, time);
            self.verts.push(
                Vertex::new(pos)
                    .with_normal(normal)
                    .with_uv(uv)
                    .with_color(Vec4::new(color.x, color.y, color.z, alpha)),
            );
        }
    }

    fn is_empty(&self) -> bool {
        self.verts.is_empty() || self.indices.is_empty()
    }
}


// ---------------------------------------------------------------------------
// Environment presets
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Env {
    /// Warm blizzard dusk on the street (mission intro and getaway).
    BlizzardDusk = 0,
    /// Cold, flat daylight blizzard.
    BlizzardDay = 1,
    /// Bank vault interior lighting.
    VaultInterior = 2,
}

#[derive(Clone, Copy)]
pub struct EnvParams {
    pub sun_dir: Vec3,
    pub sun_color: Vec3,
    pub sun_intensity: f32,
    pub ambient_sky: Vec3,
    pub ambient_ground: Vec3,
    pub fog_density: f32,
    pub fog_color: Vec3,
    pub clear_color: Vec4,
}

impl Env {
    pub fn params(self) -> EnvParams {
        match self {
            Env::VaultInterior => EnvParams {
                sun_dir: Vec3::new(0.20, 0.95, 0.25).normalize(),
                sun_color: Vec3::new(1.0, 0.97, 0.88),
                sun_intensity: 2.6,
                ambient_sky: Vec3::new(0.52, 0.52, 0.55),
                ambient_ground: Vec3::new(0.36, 0.35, 0.38),
                fog_density: 0.0012,
                fog_color: Vec3::new(0.33, 0.33, 0.38),
                clear_color: Vec4::new(0.10, 0.10, 0.12, 1.0),
            },
            Env::BlizzardDay => EnvParams {
                sun_dir: Vec3::new(0.35, 0.80, -0.50).normalize(),
                sun_color: Vec3::new(0.88, 0.92, 1.0),
                sun_intensity: 1.9,
                ambient_sky: Vec3::new(0.56, 0.61, 0.72),
                ambient_ground: Vec3::new(0.44, 0.48, 0.58),
                fog_density: 0.0060,
                fog_color: Vec3::new(0.76, 0.80, 0.88),
                clear_color: Vec4::new(0.72, 0.76, 0.84, 1.0),
            },
            Env::BlizzardDusk => EnvParams {
                sun_dir: Vec3::new(0.42, 0.32, -0.85).normalize(),
                sun_color: Vec3::new(1.0, 0.70, 0.46),
                sun_intensity: 1.6,
                ambient_sky: Vec3::new(0.34, 0.38, 0.52),
                ambient_ground: Vec3::new(0.24, 0.26, 0.34),
                fog_density: 0.0052,
                fog_color: Vec3::new(0.52, 0.52, 0.62),
                clear_color: Vec4::new(0.36, 0.38, 0.48, 1.0),
            },
        }
    }
}

// ---------------------------------------------------------------------------
// Renderer
// ---------------------------------------------------------------------------

pub struct Renderer {
    pub pbr: GlProgram,
    pub sky: GlProgram,
    pub shadow: GlProgram,

    pub sky_verts: Vec<Vertex>,
    pub sky_indices: Vec<u32>,
    pub shadow_verts: Vec<Vertex>,
    pub shadow_indices: Vec<u32>,

    pub width: i32,
    pub height: i32,

    /// Static level geometry, rebuilt only when the level changes.
    bank_static: MeshBuf,
    street_static: MeshBuf,
    props_static: MeshBuf,
    realbank_static: MeshBuf,

    /// Per-frame dynamic buffers.
    pub dyn_actors: MeshBuf,
    /// Textured dynamic actors: one vertex array with per-material index ranges.
    pub dyn_textured: TexturedBatch,
    pub dyn_emissive: MeshBuf,
    pub dyn_particles: MeshBuf,

    /// Frame statistics.
    pub draw_calls: u32,
    pub triangles: u32,

    /// Optional GPU deferred path (OpenGL-backed).
    pub gpu_deferred: Option<GpuDeferred>,
    pub use_gpu_deferred: bool,
    /// Submit skinned meshes as bind-pose vertices plus a bone palette
    /// instead of CPU-deformed vertices (only valid with the deferred path).
    pub use_gpu_skinning: bool,
    /// Temporal anti-aliasing requested for the deferred path.
    taa: bool,
    /// Per-frame cascaded shadow fitting for the GPU deferred path.
    shadow_pass: ShadowPass,
    /// World bounds of the loaded level, used to fit the GPU light volume.
    scene_bounds: (Vec3, Vec3),

    /// Animated river along the west side of the escape road.
    water: WaterSurface,
    /// Procedural normal map used by the water pass.
    water_normal_tex: u32,
    /// Seconds of simulated time, advanced once per frame; drives the water.
    elapsed: f32,
}

impl Renderer {
    pub fn new(width: u32, height: u32, level: &Level) -> Result<Self, String> {
        let pbr = GlProgram::from_source_with_attribs(
            PBR_VERTEX_SHADER,
            PBR_FRAGMENT_SHADER,
            &[
                (0, "in_position"),
                (1, "in_normal"),
                (2, "in_color"),
                (3, "in_uv0"),
                (4, "in_tangent"),
                (5, "in_bitangent"),
            ],
        )
        .map_err(|e| format!("PBR shader: {e}"))?;
        let sky = GlProgram::from_source(SKY_DOME_VERTEX_SHADER, SKY_DOME_FRAGMENT_SHADER)
            .map_err(|e| format!("sky shader: {e}"))?;
        let shadow = GlProgram::from_source(GROUND_SHADOW_VERTEX_SHADER, GROUND_SHADOW_FRAGMENT_SHADER)
            .map_err(|e| format!("shadow shader: {e}"))?;

        let (sky_verts, sky_indices) = build_sky_dome(16, 24, 600.0, -40.0);
        let (shadow_verts, shadow_indices) = build_ground_shadow(1.35, 2.65);

        let (water_min, water_max) = water_bounds();
        // The shore field is filled by `upload_level`, just below.
        let water = WaterSurface::new(water_min, water_max);
        let water_normal =
            crate::assets::AssetLibrary::water_normal_texture(128, 0.55);
        let water_normal_tex = crate::assets::upload_texture_gl(&water_normal, true);

        let mut r = Self {
            pbr,
            sky,
            shadow,
            sky_verts,
            sky_indices,
            shadow_verts,
            shadow_indices,
            width: width as i32,
            height: height as i32,
            bank_static: MeshBuf::new(),
            street_static: MeshBuf::new(),
            props_static: MeshBuf::new(),
            realbank_static: MeshBuf::new(),
            dyn_actors: MeshBuf::with_capacity(64_000, 128_000),
            dyn_textured: TexturedBatch::default(),
            dyn_emissive: MeshBuf::with_capacity(4_000, 8_000),
            dyn_particles: MeshBuf::with_capacity(12_000, 24_000),
            draw_calls: 0,
            triangles: 0,
            gpu_deferred: match GpuDeferred::new(width, height) {
                Ok(gpu) => Some(gpu),
                Err(e) => {
                    eprintln!("[RENDER] GPU deferred path unavailable: {e}");
                    None
                }
            },
            use_gpu_deferred: false,
            use_gpu_skinning: false,
            taa: false,
            shadow_pass: ShadowPass::new(SHADOW_MAP_SIZE, SHADOW_CASCADE_COUNT),
            scene_bounds: (Vec3::splat(-100.0), Vec3::splat(100.0)),
            water,
            water_normal_tex,
            elapsed: 0.0,
        };
        r.upload_level(level);

        unsafe {
            gl::glViewport(0, 0, r.width, r.height);
            gl::glEnable(gl::GL_DEPTH_TEST);
            gl::glDepthFunc(gl::GL_LEQUAL);
            gl::glEnable(gl::GL_CULL_FACE);
            gl::glCullFace(gl::GL_BACK);
            gl::glShadeModel(gl::GL_SMOOTH);
        }
        Ok(r)
    }

    pub fn upload_level(&mut self, level: &Level) {
        self.scene_bounds = (
            level.bounds_min - Vec3::splat(10.0),
            level.bounds_max + Vec3::splat(10.0),
        );
        // Cascade fitting clips against the scene AABB, so a level swap must
        // rebuild the pass with the new bounds; the cached matrices belong to
        // the old level and are refitted from the camera on the next frame.
        let cascade_count = self.shadow_pass.cascade_count();
        self.shadow_pass = ShadowPass::new(SHADOW_MAP_SIZE, cascade_count)
            .with_scene_bounds(self.scene_bounds.0, self.scene_bounds.1);
        self.bank_static.clear();
        self.street_static.clear();
        self.props_static.clear();
        self.realbank_static.clear();
        for b in &level.batches {
            let dst = match b.texture {
                TextureSlot::Bank if b.name.contains("bank") => &mut self.bank_static,
                TextureSlot::Bank => &mut self.props_static,
                TextureSlot::Snow => &mut self.street_static,
                TextureSlot::RealBank => &mut self.realbank_static,
            };
            let base = dst.verts.len() as u32;
            dst.verts.extend_from_slice(&b.mesh.verts);
            dst.indices.extend(b.mesh.indices.iter().map(|i| i + base));
        }
        self.water.apply_level(level);
    }

    /// Resizes the viewport and rebuilds the size-dependent deferred targets.
    ///
    /// The old pipeline is only replaced once the new one has been created, so
    /// a failed recreation keeps the working pipeline instead of leaving the
    /// renderer without one.
    ///
    /// `app.rs::present` must call this when the window's client size changes;
    /// it currently reads `client_size()` for overlays but never resizes the
    /// renderer, so a resized window still stretches the deferred image.
    pub fn resize(&mut self, width: u32, height: u32) {
        let width = width.max(1);
        let height = height.max(1);
        if self.width == width as i32 && self.height == height as i32 {
            return;
        }
        self.width = width as i32;
        self.height = height as i32;
        unsafe { gl::glViewport(0, 0, self.width, self.height) };

        // The deferred G-buffer, lighting and post targets are sized when the
        // pipeline is created, so a window resize must rebuild them; otherwise
        // the deferred image would be stretched into the new viewport.
        if self
            .gpu_deferred
            .as_ref()
            .is_some_and(|gpu| gpu.width() == width && gpu.height() == height)
        {
            return;
        }
        match GpuDeferred::new(width, height) {
            // A fresh pipeline starts with TAA off, but `render` re-applies
            // `self.taa` before every frame, so no restore is needed here.
            Ok(gpu) => self.gpu_deferred = Some(gpu),
            Err(e) => eprintln!(
                "[RENDER] GPU deferred resize failed, keeping the old pipeline: {e}"
            ),
        }
    }

    /// Enables temporal anti-aliasing on the deferred path.
    ///
    /// The pipeline restarts its jitter sequence and drops the history when
    /// the value changes, so a toggle resolves to the current image instead of
    /// ghosting; calling it with the current value is a no-op.
    pub fn set_taa_enabled(&mut self, enabled: bool) {
        self.taa = enabled;
        if let Some(gpu) = self.gpu_deferred.as_ref() {
            gpu.set_taa_enabled(enabled);
        }
    }

    pub fn aspect(&self) -> f32 {
        self.width as f32 / self.height.max(1) as f32
    }

    /// Number of directional shadow cascades fitted per frame.
    ///
    /// Zero or one keeps the GPU's legacy single shadow map; two or more use
    /// the cascade depth array.
    pub fn shadow_cascade_count(&self) -> u32 {
        self.shadow_pass.cascade_count()
    }

    /// Sets the cascade count; the next frame refits with the new splits.
    ///
    /// Counts above [`ow_render::shadow_map::MAX_CASCADES`] are capped by the
    /// shadow pass. This is the hook a `video.shadow_cascades` setting calls.
    pub fn set_shadow_cascade_count(&mut self, cascade_count: u32) {
        self.shadow_pass.set_cascade_count(cascade_count);
    }

    /// Refits the cascaded shadow maps from the frame camera and converts
    /// them into the GPU inputs.
    ///
    /// The returned list is empty until a cascade has been fitted, which keeps
    /// the GPU's legacy single-shadow-map path; two or more entries enable its
    /// texture-array cascade path.
    fn update_shadow_cascades(
        &mut self,
        view: &Mat4,
        fov_deg: f32,
        aspect: f32,
        near: f32,
        far: f32,
        light_direction: Vec3,
    ) -> Vec<GpuCascade> {
        self.shadow_pass.update_cascades(
            view,
            fov_deg.to_radians(),
            aspect,
            near,
            far,
            light_direction,
        );
        GpuCascade::from_shadow_pass(&self.shadow_pass)
    }

    pub fn begin_frame(&mut self) {
        self.dyn_actors.clear();
        self.dyn_textured.clear();
        // GPU skinning only makes sense when the deferred pipeline consumes
        // the batch; the forward path expects CPU-deformed vertices.
        self.dyn_textured.gpu_skinning = self.use_gpu_skinning && self.use_gpu_deferred;
        self.dyn_emissive.clear();
        self.dyn_particles.clear();
        self.draw_calls = 0;
        self.triangles = 0;

        // The app runs a fixed 60 Hz simulation, so frame count and game time
        // agree; advancing here keeps the water in step with the mission.
        self.elapsed += crate::FIXED_DT;
        self.water.animate(self.elapsed);
    }

    /// Builds the 3Ã—3 rotation+scale part used for shadows under a footprint.
    pub fn ground_shadow_matrix(pos: Vec3, yaw: f32, scale: Vec3) -> Mat4 {
        Mat4::IDENTITY
            .translate(Vec3::new(pos.x, 0.03, pos.z))
            .rotate(ow_math::Quat::from_axis_angle(Vec3::UP, yaw))
            .scale(scale)
    }

    /// Full frame submission.
    ///
    /// `env` selects lighting; `bank_texture`/`snow_texture` are GL texture ids.
    #[allow(clippy::too_many_arguments)]
    pub fn render(
        &mut self,
        camera: &CameraView,
        env: Env,
        bank_tex: u32,
        snow_tex: u32,
        realbank_tex: u32,
    ) {
        // Keep the deferred pipeline in sync with the TAA setting. The setter
        // is idempotent and only drops history when the value actually
        // changes, so applying it every frame is cheap.
        if let Some(gpu) = self.gpu_deferred.as_ref() {
            gpu.set_taa_enabled(self.taa);
        }

        let p = env.params();
        let proj = Mat4::perspective(
            camera.fov_deg.to_radians(),
            self.aspect(),
            CAMERA_NEAR,
            CAMERA_FAR,
        );
        let view = Mat4::look_at(camera.pos, camera.look, Vec3::UP);

        // Refit the cascades from this frame's camera once. The GPU deferred
        // path below consumes them; the forward path ignores them.
        let shadow_cascades = self.update_shadow_cascades(
            &view,
            camera.fov_deg,
            self.aspect(),
            CAMERA_NEAR,
            CAMERA_FAR,
            -p.sun_dir,
        );

        // Optional GPU deferred path: the same opaque scene through the
        // G-buffer/lighting/post pipeline in `ow-render::gpu_deferred`.
        if self.use_gpu_deferred {
            unsafe {
                gl::glViewport(0, 0, self.width, self.height);
                gl::glClearColor(p.clear_color.x, p.clear_color.y, p.clear_color.z, 1.0);
                gl::glClear(gl::GL_COLOR_BUFFER_BIT | gl::GL_DEPTH_BUFFER_BIT);
                self.draw_sky(&proj, &view, env);
            }
            if let Some(gpu) = self.gpu_deferred.as_ref() {
                {
                    let identity = Mat4::IDENTITY;
                    let mut objects: Vec<GpuObject> =
                        Vec::with_capacity(6 + self.dyn_textured.ranges.len());
                    objects.push(GpuObject {
                        vertices: &self.street_static.verts,
                        indices: &self.street_static.indices,
                        model: identity,
                        bones: None,
                        bone_count: 0,
                        material: GpuMaterial { albedo: snow_tex, ..GpuMaterial::flat(STREET_ROUGHNESS, STREET_METALLIC) },
                    });
                    objects.push(GpuObject {
                        vertices: &self.bank_static.verts,
                        indices: &self.bank_static.indices,
                        model: identity,
                        bones: None,
                        bone_count: 0,
                        material: GpuMaterial { albedo: bank_tex, ..GpuMaterial::flat(BANK_ROUGHNESS, BANK_METALLIC) },
                    });
                    objects.push(GpuObject {
                        vertices: &self.realbank_static.verts,
                        indices: &self.realbank_static.indices,
                        model: identity,
                        bones: None,
                        bone_count: 0,
                        material: GpuMaterial { albedo: realbank_tex, ..GpuMaterial::flat(REALBANK_ROUGHNESS, REALBANK_METALLIC) },
                    });
                    objects.push(GpuObject {
                        vertices: &self.props_static.verts,
                        indices: &self.props_static.indices,
                        model: identity,
                        bones: None,
                        bone_count: 0,
                        material: GpuMaterial { albedo: realbank_tex, ..GpuMaterial::flat(PROPS_ROUGHNESS, PROPS_METALLIC) },
                    });
                    objects.push(GpuObject {
                        vertices: &self.dyn_actors.verts,
                        indices: &self.dyn_actors.indices,
                        model: identity,
                        bones: None,
                        bone_count: 0,
                        material: GpuMaterial { albedo: snow_tex, ..GpuMaterial::flat(ACTOR_ROUGHNESS, ACTOR_METALLIC) },
                    });
                    for (range_index, (material, start, count)) in
                        self.dyn_textured.ranges.iter().enumerate()
                    {
                        let start = *start as usize;
                        let end = (start + *count as usize).min(self.dyn_textured.indices.len());
                        if start < end {
                            let skin = self
                                .dyn_textured
                                .range_skins
                                .get(range_index)
                                .copied()
                                .unwrap_or_default();
                            let bones = if skin.bone_count > 0 {
                                let bone_start = skin.bone_start as usize;
                                let bone_end = (bone_start + skin.bone_count as usize)
                                    .min(self.dyn_textured.bone_palettes.len());
                                (bone_start < bone_end)
                                    .then(|| &self.dyn_textured.bone_palettes[bone_start..bone_end])
                            } else {
                                None
                            };
                            objects.push(GpuObject {
                                vertices: &self.dyn_textured.verts,
                                indices: &self.dyn_textured.indices[start..end],
                                model: skin.model,
                                // The forward shader samples this texture as a scalar
                                // specular intensity (`texture(...).r`), while the deferred
                                // G-buffer reads a surface map as packed roughness (r) /
                                // metallic (g). GTA-derived specular maps are largely
                                // greyscale, so passing them here would turn gloss into
                                // full metal. Leave the deferred surface map unset and
                                // fall back to the shared actor constants; the forward
                                // path keeps its specular map.
                                material: GpuMaterial { albedo: material.diffuse, normal: material.normal, surface: 0, ..GpuMaterial::flat(ACTOR_ROUGHNESS, ACTOR_METALLIC) },
                                bone_count: bones.map_or(0, |bones| bones.len() as u32),
                                bones,
                            });
                        }
                    }

                    let light_direction = -p.sun_dir;
                    let light_color = p.sun_color * p.sun_intensity;
                    let background =
                        Vec3::new(p.clear_color.x, p.clear_color.y, p.clear_color.z);
                    let lighting = GpuLighting {
                        fog_color: p.fog_color,
                        fog_density: p.fog_density,
                        ..GpuLighting::new(light_direction, light_color, camera.pos, background)
                    }
                    // Empty (or a single cascade) keeps the legacy single
                    // shadow map inside the GPU pipeline.
                    .with_cascades(&shadow_cascades);
                    gpu.render_with_bounds(&objects, &view, &proj, &lighting, self.scene_bounds);
                    self.draw_calls += objects.len() as u32;
                    self.triangles += objects
                        .iter()
                        .map(|object| object.indices.len() as u32 / 3)
                        .sum::<u32>();
                }
                unsafe {
                    self.pbr.bind();
                    // Overlay draws need the camera/light block even when the
                    // water (which uploads it itself) is empty.
                    self.upload_scene_uniforms(&proj, &view, env, camera.pos);
                    self.draw_ground_shadows(&proj, &view);
                    self.draw_emissive();
                    self.draw_water(&proj, &view, env, camera.pos);
                    self.draw_particles();
                    gl::glDepthMask(1);
                    GlProgram::unbind();
                }
                return;
            }
        }

        unsafe {
            gl::glViewport(0, 0, self.width, self.height);
            gl::glClearColor(p.clear_color.x, p.clear_color.y, p.clear_color.z, 1.0);
            gl::glClear(gl::GL_COLOR_BUFFER_BIT | gl::GL_DEPTH_BUFFER_BIT);

            // ---- Sky dome ----
            self.draw_sky(&proj, &view, env);

            // ---- PBR ----
            self.pbr.bind();
            self.upload_scene_uniforms(&proj, &view, env, camera.pos);
            self.pbr.set_uniform_1i("u_has_texture", 1);
            self.pbr.set_uniform_4f("u_base_color", 1.0, 1.0, 1.0, 1.0);
            self.pbr.set_uniform_1f("u_alpha", 1.0);
            self.pbr.set_uniform_3f("u_emissive", 0.0, 0.0, 0.0);

            // Street (snow suite)
            self.pbr.set_uniform_1f("u_metallic", STREET_METALLIC);
            self.pbr.set_uniform_1f("u_roughness", STREET_ROUGHNESS);
            bind_texture(snow_tex);
            draw_static_mesh(&self.street_static, &mut self.draw_calls, &mut self.triangles);

            // Bank interior / props (vault suite)
            self.pbr.set_uniform_1f("u_metallic", BANK_METALLIC);
            self.pbr.set_uniform_1f("u_roughness", BANK_ROUGHNESS);
            bind_texture(bank_tex);
            draw_static_mesh(&self.bank_static, &mut self.draw_calls, &mut self.triangles);

            // Real GTA V cash depot (own atlas)
            self.pbr.set_uniform_1f("u_metallic", REALBANK_METALLIC);
            self.pbr.set_uniform_1f("u_roughness", REALBANK_ROUGHNESS);
            bind_texture(realbank_tex);
            draw_static_mesh(&self.realbank_static, &mut self.draw_calls, &mut self.triangles);

            if !self.props_static.is_empty() {
                self.pbr.set_uniform_1f("u_metallic", PROPS_METALLIC);
                self.pbr.set_uniform_1f("u_roughness", PROPS_ROUGHNESS);
                draw_static_mesh(&self.props_static, &mut self.draw_calls, &mut self.triangles);
            }

            // ---- Ground contact shadows (blended, no depth write) ----
            self.draw_ground_shadows(&proj, &view);

            // ---- Actors (characters, vehicles) ----
            self.pbr.bind();
            self.pbr.set_uniform_mat4("u_model", &Mat4::IDENTITY);
            self.pbr.set_uniform_1i("u_has_texture", 1);
            self.pbr.set_uniform_4f("u_base_color", 1.0, 1.0, 1.0, 1.0);
            self.pbr.set_uniform_1f("u_metallic", ACTOR_METALLIC);
            self.pbr.set_uniform_1f("u_roughness", ACTOR_ROUGHNESS);
            bind_texture(snow_tex);
            let (verts, indices) = (&self.dyn_actors.verts, &self.dyn_actors.indices);
            if !indices.is_empty() {
                draw_mesh(verts, indices);
                self.draw_calls += 1;
                self.triangles += indices.len() as u32 / 3;
            }
            if !self.dyn_textured.indices.is_empty() {
                draw_textured(&self.dyn_textured, &self.pbr);
                self.draw_calls += self.dyn_textured.ranges.len().max(1) as u32;
                self.triangles += self.dyn_textured.indices.len() as u32 / 3;
            }

            // ---- Emissive (C4 LED, headlights, muzzle flashes) ----
            self.draw_emissive();

            // ---- Water (blended, depth-tested, no depth write) ----
            self.draw_water(&proj, &view, env, camera.pos);

            // ---- Blended particles + snow (depth-tested, no depth write) ----
            self.draw_particles();

            gl::glDepthMask(1);
            GlProgram::unbind();
        }
    }

    /// Uploads the per-frame scene uniforms shared by every PBR pass.
    ///
    /// The deferred path never uploads these for its overlay passes, so they
    /// would otherwise be the GL defaults (or last frame's camera) when the
    /// water is empty and does not upload them itself.
    fn upload_scene_uniforms(&self, proj: &Mat4, view: &Mat4, env: Env, camera_pos: Vec3) {
        let p = env.params();
        self.pbr.set_uniform_mat4("u_proj", proj);
        self.pbr.set_uniform_mat4("u_view", view);
        self.pbr.set_uniform_mat4("u_model", &Mat4::IDENTITY);
        self.pbr.set_uniform_vec3("u_cam_pos", camera_pos);
        self.pbr.set_uniform_vec3("u_sun_dir", p.sun_dir);
        self.pbr.set_uniform_vec3("u_sun_color", p.sun_color);
        self.pbr.set_uniform_1f("u_sun_intensity", p.sun_intensity);
        self.pbr.set_uniform_3f("u_ambient_sky", p.ambient_sky.x, p.ambient_sky.y, p.ambient_sky.z);
        self.pbr.set_uniform_3f(
            "u_ambient_ground",
            p.ambient_ground.x,
            p.ambient_ground.y,
            p.ambient_ground.z,
        );
        self.pbr.set_uniform_1f("u_fog_density", p.fog_density);
        self.pbr.set_uniform_3f("u_fog_color", p.fog_color.x, p.fog_color.y, p.fog_color.z);
        self.pbr.set_uniform_1i("u_env_mode", env as i32);
    }

    /// Neutral PBR material state, re-applied after every blended pass so the
    /// next pass never inherits the previous one's texture flags.
    ///
    /// The program is bound first because uniforms are written to whatever
    /// program is current. Samplers keep their conventional units (albedo 0,
    /// normal 1, specular 2), so an enabled map flag can never sample another
    /// map's texture.
    fn reset_material_state(&self) {
        self.pbr.bind();
        self.pbr.set_uniform_1i("u_has_texture", 0);
        self.pbr.set_uniform_1i("u_albedo_map", 0);
        self.pbr.set_uniform_1i("u_normal_map", 1);
        self.pbr.set_uniform_1i("u_specular_map", 2);
        self.pbr.set_uniform_1i("u_has_normal_map", 0);
        self.pbr.set_uniform_1i("u_has_specular_map", 0);
        self.pbr.set_uniform_4f("u_base_color", 1.0, 1.0, 1.0, 1.0);
        self.pbr.set_uniform_1f("u_alpha", 1.0);
        self.pbr.set_uniform_1f("u_metallic", 0.0);
        self.pbr.set_uniform_1f("u_roughness", 0.5);
        self.pbr.set_uniform_3f("u_emissive", 0.0, 0.0, 0.0);
        self.pbr.set_uniform_1i("u_num_point_lights", 0);
    }

    /// Blended, depth-tested particles and snow.
    unsafe fn draw_particles(&mut self) {
        if self.dyn_particles.is_empty() {
            return;
        }
        self.pbr.bind();
        gl::glDisable(gl::GL_CULL_FACE);
        gl::glEnable(gl::GL_BLEND);
        gl::glBlendFunc(gl::GL_SRC_ALPHA, gl::GL_ONE_MINUS_SRC_ALPHA);
        gl::glDepthMask(0);
        self.pbr.set_uniform_1i("u_has_texture", 0);
        self.pbr.set_uniform_1i("u_has_normal_map", 0);
        self.pbr.set_uniform_1i("u_has_specular_map", 0);
        self.pbr.set_uniform_4f("u_base_color", 1.0, 1.0, 1.0, 1.0);
        self.pbr.set_uniform_1f("u_alpha", 1.0);
        self.pbr.set_uniform_1f("u_metallic", 0.0);
        self.pbr.set_uniform_1f("u_roughness", 0.95);
        self.pbr.set_uniform_3f("u_emissive", 0.45, 0.45, 0.48);
        draw_mesh(&self.dyn_particles.verts, &self.dyn_particles.indices);
        self.draw_calls += 1;
        self.triangles += self.dyn_particles.indices.len() as u32 / 3;
        self.reset_material_state();
        gl::glDepthMask(1);
        gl::glDisable(gl::GL_BLEND);
        gl::glEnable(gl::GL_CULL_FACE);
    }

    /// Unlit additive geometry (C4 LED, headlights, muzzle flashes).
    unsafe fn draw_emissive(&mut self) {
        if self.dyn_emissive.is_empty() {
            return;
        }
        self.pbr.bind();
        gl::glDisable(gl::GL_CULL_FACE);
        gl::glEnable(gl::GL_BLEND);
        gl::glBlendFunc(gl::GL_SRC_ALPHA, gl::GL_ONE);
        gl::glDepthMask(0);
        self.pbr.set_uniform_1i("u_has_texture", 0);
        self.pbr.set_uniform_1i("u_has_normal_map", 0);
        self.pbr.set_uniform_1i("u_has_specular_map", 0);
        self.pbr.set_uniform_1f("u_alpha", 1.0);
        self.pbr.set_uniform_1f("u_metallic", 0.0);
        self.pbr.set_uniform_1f("u_roughness", 0.25);
        self.pbr.set_uniform_3f("u_emissive", 2.4, 2.3, 2.1);
        draw_mesh(&self.dyn_emissive.verts, &self.dyn_emissive.indices);
        self.draw_calls += 1;
        self.triangles += self.dyn_emissive.indices.len() as u32 / 3;
        self.reset_material_state();
        gl::glDepthMask(1);
        gl::glDisable(gl::GL_BLEND);
        gl::glEnable(gl::GL_CULL_FACE);
    }

    /// Animated water surface drawn after the opaque scene.
    ///
    /// Blended with depth testing but no depth writes, so particles and snow
    /// still blend over it. The PBR program provides the fresnel sky
    /// reflection; the vertex colour carries the depth absorption and foam.
    unsafe fn draw_water(&mut self, proj: &Mat4, view: &Mat4, env: Env, camera_pos: Vec3) {
        if self.water.is_empty() {
            return;
        }
        let p = env.params();
        gl::glEnable(gl::GL_BLEND);
        gl::glBlendFunc(gl::GL_SRC_ALPHA, gl::GL_ONE_MINUS_SRC_ALPHA);
        gl::glDepthMask(0);
        gl::glDisable(gl::GL_CULL_FACE);

        self.pbr.bind();
        self.upload_scene_uniforms(proj, view, env, camera_pos);

        self.pbr.set_uniform_1i("u_has_texture", 0);
        self.pbr.set_uniform_1i("u_albedo_map", 0);
        // Reflection tint: pull the surface colour toward the sky/fog colour so
        // the water matches the current environment.
        let tint = p.fog_color * 0.6 + Vec3::splat(0.4);
        self.pbr.set_uniform_4f("u_base_color", tint.x, tint.y, tint.z, 1.0);
        self.pbr.set_uniform_1f("u_alpha", 1.0);
        self.pbr.set_uniform_1f("u_metallic", 0.0);
        // A near-mirror surface: the fresnel term then reflects the sky/fog
        // colour of the environment at grazing angles like real water.
        self.pbr.set_uniform_1f("u_roughness", 0.08);
        self.pbr.set_uniform_3f(
            "u_emissive",
            p.fog_color.x * 0.05,
            p.fog_color.y * 0.05,
            p.fog_color.z * 0.05,
        );
        self.pbr.set_uniform_1i("u_has_normal_map", 1);
        self.pbr.set_uniform_1i("u_normal_map", 1);
        self.pbr.set_uniform_1i("u_has_specular_map", 0);
        bind_texture_unit(1, self.water_normal_tex);

        draw_mesh(&self.water.verts, &self.water.indices);
        self.draw_calls += 1;
        self.triangles += self.water.indices.len() as u32 / 3;

        // Restore every material flag this pass changed, and make texture unit
        // 0 active again, so later passes never depend on the water having run.
        self.reset_material_state();
        gl::glActiveTexture(gl::GL_TEXTURE0);
        gl::glDepthMask(1);
        gl::glDisable(gl::GL_BLEND);
        gl::glEnable(gl::GL_CULL_FACE);
    }

    /// Soft ground-contact blobs under the actors.
    unsafe fn draw_ground_shadows(&mut self, proj: &Mat4, view: &Mat4) {
        self.shadow.bind();
        self.shadow.set_uniform_mat4("u_proj", proj);
        self.shadow.set_uniform_mat4("u_view", view);
        self.shadow.set_uniform_1f("u_shadow_intensity", 0.78);
        gl::glEnable(gl::GL_BLEND);
        gl::glBlendFunc(gl::GL_SRC_ALPHA, gl::GL_ONE_MINUS_SRC_ALPHA);
        gl::glDepthMask(0);
        self.shadow.set_uniform_1i("u_shadow_type", 0);
        self.shadow.set_uniform_mat4("u_model", &Mat4::IDENTITY);
        draw_mesh(&self.shadow_verts, &self.shadow_indices);
        self.draw_calls += 1;
        gl::glDepthMask(1);
        gl::glDisable(gl::GL_BLEND);
    }

    /// Sky dome gradient, drawn before the opaque scene.
    unsafe fn draw_sky(&mut self, proj: &Mat4, view: &Mat4, env: Env) {
        let p = env.params();
        gl::glDisable(gl::GL_CULL_FACE);
        gl::glDepthMask(0);
        self.sky.bind();
        let mut view_no_trans = *view;
        view_no_trans.m[12] = 0.0;
        view_no_trans.m[13] = 0.0;
        view_no_trans.m[14] = 0.0;
        self.sky.set_uniform_mat4("u_view_no_trans", &view_no_trans);
        self.sky.set_uniform_mat4("u_proj", proj);
        self.sky.set_uniform_vec3("u_sun_dir", p.sun_dir);
        self.sky.set_uniform_vec3("u_sun_color", p.sun_color);
        self.sky.set_uniform_1i("u_env_mode", env as i32);
        draw_mesh(&self.sky_verts, &self.sky_indices);
        self.draw_calls += 1;

        gl::glDepthMask(1);
        gl::glEnable(gl::GL_DEPTH_TEST);
        gl::glDepthFunc(gl::GL_LEQUAL);
        gl::glEnable(gl::GL_CULL_FACE);
        gl::glCullFace(gl::GL_BACK);
    }

    /// Draws camera-facing snow flakes as soft quads in the blended pass.
    pub fn build_snow(&mut self, flakes: &[[f32; 7]], cam_right: Vec3, cam_up: Vec3) {
        for f in flakes {
            let [x, y, z, size, r, g, b] = *f;
            let c = Vec3::new(x, y, z);
            let a = f[6];
            let color = Vec4::new(r, g, b, a);
            let h = cam_right * size;
            let v = cam_up * size;
            let base = self.dyn_particles.verts.len() as u32;
            self.dyn_particles
                .verts
                .push(Vertex::new(c - h - v).with_normal(cam_up).with_color(color));
            self.dyn_particles
                .verts
                .push(Vertex::new(c + h - v).with_normal(cam_up).with_color(color));
            self.dyn_particles
                .verts
                .push(Vertex::new(c + h + v).with_normal(cam_up).with_color(color));
            self.dyn_particles
                .verts
                .push(Vertex::new(c - h + v).with_normal(cam_up).with_color(color));
            self.dyn_particles
                .indices
                .extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
        }
    }


    /// Screen-space flash / vignette drawn after the 3D pass.
    pub fn draw_screen_flash(&self, alpha: f32, color: [f32; 4]) {
        if alpha <= 0.002 {
            return;
        }
        unsafe {
            gl::glDisable(gl::GL_DEPTH_TEST);
            gl::glEnable(gl::GL_BLEND);
            gl::glBlendFunc(gl::GL_SRC_ALPHA, gl::GL_ONE_MINUS_SRC_ALPHA);
            begin_2d(self.width as f32, self.height as f32);
            gl::glColor4f(color[0], color[1], color[2], color[3] * alpha.min(1.0));
            gl::glBegin(gl::GL_QUADS);
            gl::glVertex2f(0.0, 0.0);
            gl::glVertex2f(self.width as f32, 0.0);
            gl::glVertex2f(self.width as f32, self.height as f32);
            gl::glVertex2f(0.0, self.height as f32);
            gl::glEnd();
            end_2d();
            gl::glDisable(gl::GL_BLEND);
            gl::glEnable(gl::GL_DEPTH_TEST);
        }
    }
}

// ---------------------------------------------------------------------------
// Camera view
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug)]
pub struct CameraView {
    pub pos: Vec3,
    pub look: Vec3,
    pub fov_deg: f32,
}

impl Default for CameraView {
    fn default() -> Self {
        Self {
            pos: Vec3::new(0.0, 2.6, -2.0),
            look: Vec3::new(0.0, 1.4, 8.0),
            fov_deg: 58.0,
        }
    }
}

// ---------------------------------------------------------------------------
// 2D helpers shared with the HUD
// ---------------------------------------------------------------------------

pub unsafe fn begin_2d(width: f32, height: f32) {
    gl::glMatrixMode(gl::GL_PROJECTION);
    gl::glPushMatrix();
    gl::glLoadIdentity();
    let ortho = Mat4::orthographic(0.0, width, height, 0.0, -1.0, 1.0);
    gl::glLoadMatrixf(ortho.m.as_ptr());
    gl::glMatrixMode(gl::GL_MODELVIEW);
    gl::glPushMatrix();
    gl::glLoadIdentity();
}

pub unsafe fn end_2d() {
    gl::glMatrixMode(gl::GL_MODELVIEW);
    gl::glPopMatrix();
    gl::glMatrixMode(gl::GL_PROJECTION);
    gl::glPopMatrix();
    gl::glMatrixMode(gl::GL_MODELVIEW);
}

pub fn bind_texture(id: u32) {
    unsafe {
        gl::glActiveTexture(gl::GL_TEXTURE0);
        gl::glBindTexture(gl::GL_TEXTURE_2D, id);
    }
}

/// Binds a texture to one texture unit.
pub fn bind_texture_unit(unit: u32, id: u32) {
    unsafe {
        gl::glActiveTexture(gl::GL_TEXTURE0 + unit);
        gl::glBindTexture(gl::GL_TEXTURE_2D, id);
    }
}

/// Draws a static batch and folds it into the frame statistics.
fn draw_static_mesh(buf: &MeshBuf, draw_calls: &mut u32, triangles: &mut u32) {
    if buf.indices.is_empty() {
        return;
    }
    unsafe {
        draw_mesh(&buf.verts, &buf.indices);
    }
    *draw_calls += 1;
    *triangles += buf.indices.len() as u32 / 3;
}

/// Texture set of one ped material.
#[derive(Default, Clone, Copy, PartialEq, Eq)]
pub struct MaterialTextures {
    pub diffuse: u32,
    pub normal: u32,
    pub specular: u32,
}

/// GPU skinning metadata for one textured range.
#[derive(Clone, Copy)]
pub struct RangeSkin {
    /// First matrix in [`TexturedBatch::bone_palettes`].
    pub bone_start: u32,
    /// Number of matrices; zero means the range is already CPU-skinned.
    pub bone_count: u32,
    /// Model transform applied after skinning (actor world + ground clamp).
    pub model: Mat4,
}

impl Default for RangeSkin {
    fn default() -> Self {
        Self {
            bone_start: 0,
            bone_count: 0,
            model: Mat4::IDENTITY,
        }
    }
}

/// A dynamic mesh whose index buffer is grouped into per-material ranges.
///
/// The vertex array is submitted once; each range is drawn with its own
/// material textures bound, which is how a multi-material character is drawn
/// without duplicating vertices.
#[derive(Default, Clone)]
pub struct TexturedBatch {
    pub verts: Vec<Vertex>,
    pub indices: Vec<u32>,
    /// (material textures, first index, index count). A texture id of 0 falls
    /// back to vertex colour / a flat normal.
    pub ranges: Vec<(MaterialTextures, u32, u32)>,
    /// Parallel to `ranges`: GPU skinning state of each range.
    pub range_skins: Vec<RangeSkin>,
    /// Concatenated bone matrices referenced by `range_skins`.
    pub bone_palettes: Vec<Mat4>,
    /// When set, appends emit bind-pose vertices with bone attributes instead
    /// of CPU-deformed vertices. Configured per frame by the renderer.
    pub gpu_skinning: bool,
}

impl TexturedBatch {
    pub fn clear(&mut self) {
        self.verts.clear();
        self.indices.clear();
        self.ranges.clear();
        self.range_skins.clear();
        self.bone_palettes.clear();
        self.gpu_skinning = false;
    }

    pub fn is_empty(&self) -> bool {
        self.verts.is_empty() || self.indices.is_empty()
    }
}

/// Draws a [`TexturedBatch`]: attributes are bound once, then one indexed draw
/// per material range with that material's texture.
pub unsafe fn draw_textured(batch: &TexturedBatch, program: &GlProgram) {
    if batch.is_empty() {
        return;
    }
    let stride = std::mem::size_of::<Vertex>() as i32;
    let base = batch.verts.as_ptr() as *const u8;

    gl::glEnableVertexAttribArray(0);
    gl::glEnableVertexAttribArray(1);
    gl::glEnableVertexAttribArray(2);
    gl::glEnableVertexAttribArray(3);
    gl::glEnableVertexAttribArray(4);
    gl::glEnableVertexAttribArray(5);
    gl::glVertexAttribPointer(0, 3, gl::GL_FLOAT, false, stride, base as *const _);
    gl::glVertexAttribPointer(1, 3, gl::GL_FLOAT, false, stride, base.add(12) as *const _);
    gl::glVertexAttribPointer(2, 4, gl::GL_FLOAT, false, stride, base.add(48) as *const _);
    gl::glVertexAttribPointer(3, 2, gl::GL_FLOAT, false, stride, base.add(64) as *const _);
    gl::glVertexAttribPointer(4, 3, gl::GL_FLOAT, false, stride, base.add(24) as *const _);
    gl::glVertexAttribPointer(5, 3, gl::GL_FLOAT, false, stride, base.add(36) as *const _);

    for (material, start, count) in &batch.ranges {
        let Some(range) = batch.indices.get(*start as usize..) else {
            continue;
        };
        program.set_uniform_1i("u_has_texture", i32::from(material.diffuse != 0));
        program.set_uniform_1i("u_has_normal_map", i32::from(material.normal != 0));
        program.set_uniform_1i("u_has_specular_map", i32::from(material.specular != 0));
        program.set_uniform_1i("u_normal_map", 1);
        program.set_uniform_1i("u_specular_map", 2);
        bind_texture_unit(0, material.diffuse);
        bind_texture_unit(1, material.normal);
        bind_texture_unit(2, material.specular);
        gl::glDrawElements(
            gl::GL_TRIANGLES,
            *count as i32,
            gl::GL_UNSIGNED_INT,
            range.as_ptr() as *const _,
        );
    }

    // Leave the shared program on neutral material state and unit 0 active so
    // later passes do not inherit this batch's texture flags.
    program.set_uniform_1i("u_has_texture", 0);
    program.set_uniform_1i("u_has_normal_map", 0);
    program.set_uniform_1i("u_has_specular_map", 0);
    gl::glActiveTexture(gl::GL_TEXTURE0);

    gl::glDisableVertexAttribArray(5);
    gl::glDisableVertexAttribArray(4);
    gl::glDisableVertexAttribArray(3);
    gl::glDisableVertexAttribArray(2);
    gl::glDisableVertexAttribArray(1);
    gl::glDisableVertexAttribArray(0);
}

/// Hardware vertex submission for the engine's interleaved `Vertex` layout.
///
/// Attribute byte offsets: position 0, normal 12, colour 48, uv0 64.
pub unsafe fn draw_mesh(verts: &[Vertex], indices: &[u32]) {
    if verts.is_empty() || indices.is_empty() {
        return;
    }
    let stride = std::mem::size_of::<Vertex>() as i32;
    let base = verts.as_ptr() as *const u8;

    gl::glEnableVertexAttribArray(0);
    gl::glEnableVertexAttribArray(1);
    gl::glEnableVertexAttribArray(2);
    gl::glEnableVertexAttribArray(3);
    gl::glEnableVertexAttribArray(4);
    gl::glEnableVertexAttribArray(5);

    gl::glVertexAttribPointer(0, 3, gl::GL_FLOAT, false, stride, base as *const _);
    gl::glVertexAttribPointer(1, 3, gl::GL_FLOAT, false, stride, base.add(12) as *const _);
    gl::glVertexAttribPointer(2, 4, gl::GL_FLOAT, false, stride, base.add(48) as *const _);
    gl::glVertexAttribPointer(3, 2, gl::GL_FLOAT, false, stride, base.add(64) as *const _);
    gl::glVertexAttribPointer(4, 3, gl::GL_FLOAT, false, stride, base.add(24) as *const _);
    gl::glVertexAttribPointer(5, 3, gl::GL_FLOAT, false, stride, base.add(36) as *const _);

    gl::glDrawElements(
        gl::GL_TRIANGLES,
        indices.len() as i32,
        gl::GL_UNSIGNED_INT,
        indices.as_ptr() as *const _,
    );

    gl::glDisableVertexAttribArray(5);
    gl::glDisableVertexAttribArray(4);
    gl::glDisableVertexAttribArray(3);
    gl::glDisableVertexAttribArray(2);
    gl::glDisableVertexAttribArray(1);
    gl::glDisableVertexAttribArray(0);
}

// ---------------------------------------------------------------------------
// Mesh factories
// ---------------------------------------------------------------------------

fn build_sky_dome(rings: usize, sectors: usize, radius: f32, y_offset: f32) -> (Vec<Vertex>, Vec<u32>) {
    let mut verts = Vec::with_capacity((rings + 1) * (sectors + 1));
    let mut indices = Vec::with_capacity(rings * sectors * 6);

    for r in 0..=rings {
        let phi = (r as f32 / rings as f32) * (std::f32::consts::PI * 0.5);
        let y = phi.sin() * radius + y_offset;
        let rx = phi.cos() * radius;
        for s in 0..=sectors {
            let theta = (s as f32 / sectors as f32) * std::f32::consts::TAU;
            let p = Vec3::new(theta.cos() * rx, y, theta.sin() * rx);
            let n = Vec3::new(theta.cos() * phi.cos(), phi.sin(), theta.sin() * phi.cos());
            verts.push(
                Vertex::new(p)
                    .with_normal(n)
                    .with_uv(Vec2::new(s as f32 / sectors as f32, r as f32 / rings as f32))
                    .with_color(Vec4::ONE),
            );
        }
    }

    for r in 0..rings {
        for s in 0..sectors {
            let a = (r * (sectors + 1) + s) as u32;
            let b = a + 1;
            let c = a + (sectors + 1) as u32;
            let d = c + 1;
            indices.extend_from_slice(&[a, c, b, b, c, d]);
        }
    }
    (verts, indices)
}

fn build_ground_shadow(hw: f32, hl: f32) -> (Vec<Vertex>, Vec<u32>) {
    let y = 0.02f32;
    let verts = vec![
        Vertex::new(Vec3::new(-hw, y, -hl)).with_normal(Vec3::UP).with_uv(Vec2::new(0.0, 0.0)),
        Vertex::new(Vec3::new(hw, y, -hl)).with_normal(Vec3::UP).with_uv(Vec2::new(1.0, 0.0)),
        Vertex::new(Vec3::new(hw, y, hl)).with_normal(Vec3::UP).with_uv(Vec2::new(1.0, 1.0)),
        Vertex::new(Vec3::new(-hw, y, hl)).with_normal(Vec3::UP).with_uv(Vec2::new(0.0, 1.0)),
    ];
    (verts, vec![0, 1, 2, 0, 2, 3])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::level::BoxCollider;
    use ow_render::gpu_deferred::select_cascade_layer;

    fn vertex_index_at(surface: &WaterSurface, x: f32, z: f32) -> usize {
        let col = ((x - surface.min.x) / (surface.max.x - surface.min.x)
            * surface.cols as f32)
            .round() as usize;
        let row = ((z - surface.min.y) / (surface.max.y - surface.min.y)
            * surface.rows as f32)
            .round() as usize;
        row * (surface.cols + 1) + col
    }

    fn vertex_at(surface: &WaterSurface, x: f32, z: f32) -> WaterVertexBase {
        surface.base[vertex_index_at(surface, x, z)]
    }

    /// Procedural level with all decorative geometry removed, so the water
    /// field depends only on the heightfield and the channel model.
    fn bare_level() -> Level {
        let mut level = Level::procedural();
        level.batches.clear();
        level.colliders.clear();
        level
    }

    #[test]
    fn water_bounds_sit_beside_the_road() {
        let (min, max) = water_bounds();
        assert!(max.x <= -crate::level::ROAD_HALF_WIDTH - 1.0);
        assert!(min.x < max.x && min.y < max.y);
        // The river runs past the getaway trigger and under the railway.
        assert!(min.y <= crate::level::TRAIN_CROSSING_Z);
        assert!(max.y > crate::level::TRAIN_TRIGGER.z);
    }

    #[test]
    fn river_surface_comes_from_the_water_body() {
        let water = river_water();
        assert_eq!(water.level, WATER_LEVEL);
        for (x, z) in [(-50.0f32, 12.0f32), (-20.0, -120.0), (-13.5, -300.0)] {
            let pos = Vec3::new(x, 0.0, z);
            for time in [0.0f32, 1.3, 10.0] {
                let height = water.surface_height(pos, time);
                assert!(
                    (height - WATER_LEVEL).abs() <= water.wave_amplitude + 1e-5,
                    "surface left the wave band: {height}"
                );
                let normal = water.surface_normal(pos, time);
                assert!((normal.length() - 1.0).abs() < 1e-4);
                assert!(normal.y > 0.9, "wave normal tilted too far: {normal:?}");
            }
        }
        let pos = Vec3::new(-40.0, 0.0, -100.0);
        assert_ne!(
            water.surface_height(pos, 0.0),
            water.surface_height(pos, 1.5),
            "waves must animate over time"
        );
        let flow = water.flow_velocity();
        assert_eq!(flow.y, 0.0);
        assert!(flow.length() > 0.0, "the river must have a current");
    }

    #[test]
    fn river_surface_never_sinks_under_the_snow() {
        let level = Level::procedural();
        let (min, max) = water_bounds();
        let mut surface = WaterSurface::new(min, max);
        surface.apply_level(&level);

        // The snow ground quad is at y = -0.02 (its floor collider top is 0),
        // so even the walkable ground is a stricter floor than the snow mesh.
        let period = 1.0 / surface.water.wave_speed;
        for k in 0..32 {
            let time = k as f32 / 32.0 * period;
            surface.animate(time);
            for (i, v) in surface.verts.iter().enumerate() {
                assert!(
                    v.position.y >= 0.0,
                    "water vertex {i} sank to {} at t={time}",
                    v.position.y
                );
            }
        }
    }

    #[test]
    fn procedural_level_gives_the_river_a_shore_and_open_water() {
        let level = Level::procedural();
        let (min, max) = water_bounds();
        let mut surface = WaterSurface::new(min, max);
        surface.apply_level(&level);

        let shades: Vec<WaterShade> =
            surface.base.iter().map(|v| surface.shade(v, 0.0)).collect();
        assert!(
            shades.iter().any(|s| s.foam > 0.5),
            "no shoreline foam at all"
        );
        assert!(
            shades.iter().any(|s| s.depth > 0.9),
            "the river never opens up"
        );
    }

    #[test]
    fn water_level_sits_above_the_river_bed() {
        let level = Level::procedural();
        let (min, max) = water_bounds();
        let mut surface = WaterSurface::new(min, max);
        surface.apply_level(&level);

        // The heightfield covers the river region, and the channel never
        // raises the bed above the terrain it was cut from.
        assert!(
            level
                .terrain_height((min.x + max.x) * 0.5, (min.y + max.y) * 0.5)
                .is_some(),
            "no terrain under the river"
        );
        for v in &surface.base {
            assert!(
                v.bed <= v.terrain + 1e-4,
                "channel raised the bed at ({}, {}): {} > {}",
                v.x,
                v.z,
                v.bed,
                v.terrain
            );
            // Wherever the bank is not already dry land, the water level
            // clears the bed (equality only where the bank is exactly at the
            // level and the channel has not cut in yet).
            if v.terrain <= surface.water.level {
                assert!(
                    surface.water.level >= v.bed,
                    "dry bed at ({}, {}): level {} < bed {}",
                    v.x,
                    v.z,
                    surface.water.level,
                    v.bed
                );
            }
        }

        let mid = vertex_at(&surface, (min.x + max.x) * 0.5, (min.y + max.y) * 0.5);
        assert!(
            surface.water.level > mid.bed + 1.0,
            "river centre is not properly submerged: level {} vs bed {}",
            surface.water.level,
            mid.bed
        );
    }

    #[test]
    fn shade_is_monotonic_from_shore_to_midstream() {
        let level = bare_level();
        let (min, max) = water_bounds();
        let mut surface = WaterSurface::new(min, max);
        surface.apply_level(&level);

        // Walk a grid line from the west bank to midstream. Waves travel along
        // Z, so the phase (and with it the surface height) is constant along X
        // while the bed keeps dropping.
        let z = (min.y + max.y) * 0.5;
        let mid_x = (min.x + max.x) * 0.5;
        let samples = 28;
        let time = 2.5;
        surface.animate(time);

        let mut previous: Option<(f32, f32, f32)> = None;
        for k in 0..=samples {
            let x = min.x + (mid_x - min.x) * k as f32 / samples as f32;
            let index = vertex_index_at(&surface, x, z);
            let shade = surface.shade(&surface.base[index], time);
            let alpha = surface.verts[index].color.w;
            if let Some((depth, prev_alpha, foam)) = previous {
                assert!(
                    shade.depth >= depth - 1e-4,
                    "depth dipped at x={x}: {} < {depth}",
                    shade.depth
                );
                assert!(
                    alpha >= prev_alpha - 1e-4,
                    "alpha dipped at x={x}: {alpha} < {prev_alpha}"
                );
                assert!(
                    shade.foam <= foam + 1e-4,
                    "foam rose at x={x}: {} > {foam}",
                    shade.foam
                );
            }
            previous = Some((shade.depth, alpha, shade.foam));
        }

        let mid = vertex_index_at(&surface, mid_x, z);
        assert!(
            surface.shade(&surface.base[mid], time).depth > 0.9,
            "midstream did not reach deep water"
        );
    }

    #[test]
    fn foam_band_is_horizontal_and_the_edge_fades() {
        let level = bare_level();
        let (min, max) = water_bounds();
        let mut surface = WaterSurface::new(min, max);
        surface.apply_level(&level);

        for v in &surface.base {
            let shade = surface.shade(v, 0.0);
            let alpha = water_surface_color(&shade, v.shore_inset).1;
            if v.shore_inset <= 1e-4 {
                assert!(shade.foam > 0.99, "the shoreline itself must foam");
                assert!(alpha < 1e-3, "the basin edge must fade out, alpha {alpha}");
            }
            if v.shore_inset >= WATER_FOAM_WIDTH + 0.5 {
                assert!(
                    shade.foam < 1e-3,
                    "foam reaches past its {} m band: inset {}",
                    WATER_FOAM_WIDTH,
                    v.shore_inset
                );
            }
            if v.shore_inset >= WATER_EDGE_FADE {
                assert!(
                    alpha > 0.2,
                    "edge fade reaches past {} m: inset {}",
                    WATER_EDGE_FADE,
                    v.shore_inset
                );
            }
        }

        // The old vertical-depth foam would still have been strong here: the
        // bed is well below the surface while the horizontal band is over.
        let open = vertex_at(&surface, min.x + 4.0, (min.y + max.y) * 0.5);
        let pos = Vec3::new(open.x, 0.0, open.z);
        assert!(
            surface.water.shore_distance(pos, open.bed, 0.0) > 0.3,
            "expected real depth at 4 m from shore: {}",
            surface.water.shore_distance(pos, open.bed, 0.0)
        );
        assert!(surface.shade(&open, 0.0).foam < 0.05);
    }

    #[test]
    fn foam_colour_is_continuous_across_the_waterline() {
        let level = Level::procedural();
        let (min, max) = water_bounds();
        let mut surface = WaterSurface::new(min, max);
        surface.apply_level(&level);

        // Put a shore vertex's bed exactly at the mean level: the wave then
        // crosses the waterline twice per period, which is where the old
        // ShoreZone colour match stepped.
        let mut v = vertex_at(&surface, min.x, (min.y + max.y) * 0.5);
        assert!(v.shore_inset <= 1e-4, "expected a shoreline vertex");
        v.bed = surface.water.level;

        let period = 1.0 / surface.water.wave_speed;
        let first = water_surface_color(&surface.shade(&v, 0.0), v.shore_inset).0;
        let mut previous = first;
        let mut spread = 0.0f32;
        for k in 1..=64 {
            let shade = surface.shade(&v, k as f32 / 64.0 * period);
            let colour = water_surface_color(&shade, v.shore_inset).0;
            let delta = (colour - previous).length();
            assert!(delta < 0.02, "foam colour jumped {delta} at the waterline");
            spread = spread.max((colour - first).length());
            previous = colour;
        }
        assert!(
            spread > 0.002,
            "the foam tint never changed, the waterline was not crossed"
        );
    }

    #[test]
    fn reuploading_a_level_clears_stale_foam() {
        let mut level = bare_level();
        level.colliders = vec![BoxCollider::solid(
            Vec3::new(40.0, 0.5, 40.0),
            Vec3::new(2.0, 1.0, 2.0),
        )];
        let mut surface = WaterSurface::new(Vec2::new(0.0, 0.0), Vec2::new(80.0, 80.0));
        surface.apply_level(&level);
        assert!(vertex_at(&surface, 40.0, 40.0).splat_foam > 0.99);

        level.colliders.clear();
        surface.apply_level(&level);
        assert!(
            vertex_at(&surface, 40.0, 40.0).splat_foam < 0.01,
            "foam from removed geometry survived the re-upload"
        );
    }

    #[test]
    fn geometry_crossing_the_surface_adds_foam() {
        let mut level = bare_level();
        // A pillar rising through the surface, plus a floor far below it: only
        // the pillar may add foam.
        level.colliders = vec![
            BoxCollider::solid(Vec3::new(40.0, 0.5, 40.0), Vec3::new(2.0, 1.0, 2.0)),
            BoxCollider::floor(Vec3::new(40.0, -0.5, 40.0), Vec3::new(100.0, 0.5, 100.0)),
        ];
        let mut surface = WaterSurface::new(Vec2::new(0.0, 0.0), Vec2::new(80.0, 80.0));
        surface.apply_level(&level);

        let pillar = vertex_at(&surface, 40.0, 40.0);
        assert!(pillar.splat_foam > 0.99, "pillar footprint should be foam");

        let open = vertex_at(&surface, 14.0, 14.0);
        assert!(open.splat_foam < 0.01, "open water should have no foam");
        assert!(
            surface.shade(&open, 0.0).depth > 0.5,
            "open water should be deep"
        );
    }

    #[test]
    fn water_grid_faces_up_and_alpha_follows_depth() {
        let level = bare_level();
        let mut surface = WaterSurface::new(Vec2::new(0.0, 0.0), Vec2::new(80.0, 80.0));
        surface.apply_level(&level);
        surface.animate(0.7);

        assert!(surface.indices.len().is_multiple_of(3));
        assert_eq!(surface.verts.len(), surface.base.len());
        for tri in surface.indices.chunks_exact(3) {
            for index in tri {
                assert!((*index as usize) < surface.verts.len());
            }
            let p0 = surface.verts[tri[0] as usize].position;
            let p1 = surface.verts[tri[1] as usize].position;
            let p2 = surface.verts[tri[2] as usize].position;
            let normal = (p1 - p0).cross(p2 - p0);
            assert!(normal.y > 0.0, "water triangle must face up: {normal:?}");
        }

        let shore_alpha = surface.verts[vertex_index_at(&surface, 0.0, 40.0)].color.w;
        let deep_alpha = surface.verts[vertex_index_at(&surface, 40.0, 40.0)].color.w;
        assert!(
            deep_alpha > shore_alpha,
            "deep water should be more opaque: {deep_alpha} vs {shore_alpha}"
        );
    }

    #[test]
    fn shadow_cascades_convert_to_gpu_layers() {
        // Nothing fitted yet: the conversion is empty and the GPU keeps the
        // legacy single shadow map.
        let mut pass = ShadowPass::new(SHADOW_MAP_SIZE, SHADOW_CASCADE_COUNT);
        assert!(GpuCascade::from_shadow_pass(&pass).is_empty());

        let view = Mat4::look_at(
            Vec3::new(0.0, 2.6, -2.0),
            Vec3::new(0.0, 1.4, 8.0),
            Vec3::UP,
        );
        // Direction the sunlight travels (from the sun towards the scene).
        let light = Vec3::new(-0.42, -0.32, 0.85).normalize();
        pass.update_cascades(
            &view,
            58f32.to_radians(),
            16.0 / 9.0,
            CAMERA_NEAR,
            CAMERA_FAR,
            light,
        );
        assert_eq!(pass.cascades().len(), SHADOW_CASCADE_COUNT as usize);

        let gpu = GpuCascade::from_shadow_pass(&pass);
        assert_eq!(gpu.len(), pass.cascades().len());
        let split_fars: Vec<f32> = gpu.iter().map(|cascade| cascade.split_far).collect();
        for (layer, cascade) in gpu.iter().enumerate() {
            let fitted = &pass.cascades()[layer];
            assert_eq!(cascade.view_projection, fitted.view_projection);
            // Split i+1 is the far boundary of layer i.
            assert_eq!(cascade.split_far, pass.cascade_splits()[layer + 1]);
            assert_eq!(cascade.split_far, fitted.split_far);
            assert_eq!(cascade.texel_world, fitted.texel_world);
            assert_eq!(cascade.depth_range, fitted.far - fitted.near);
            assert_eq!(cascade.shadow_map_size, SHADOW_MAP_SIZE);

            // A receiver in the middle of this layer's slice selects exactly
            // this layer, mirroring the lighting shader's selection.
            let mid = (pass.cascade_splits()[layer] + cascade.split_far) * 0.5;
            assert_eq!(select_cascade_layer(mid, &split_fars), layer);
        }
        // Past the last split the selection clamps to the last layer.
        let last_split = *split_fars.last().unwrap();
        assert_eq!(select_cascade_layer(last_split, &split_fars), gpu.len() - 1);
        assert_eq!(select_cascade_layer(1.0e9, &split_fars), gpu.len() - 1);

        // The lighting struct carries the fitted layers into the GPU frame.
        let lighting = GpuLighting::new(-light, Vec3::splat(1.5), Vec3::ZERO, Vec3::ZERO)
            .with_cascades(&gpu);
        assert_eq!(lighting.cascades.len(), gpu.len());
        assert_eq!(lighting.cascades[2], gpu[2]);
    }
}
