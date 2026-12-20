//! OpenGL render pipeline for the Prologue.
//!
//! Mirrors the engine's existing PBR / sky / ground-shadow programs, but keeps the
//! static level in one immutable buffer built at load time and only rebuilds the
//! dynamic actor buffer each frame.

// The raw GL entry points below require a current context; that contract is
// documented once here.
#![allow(clippy::missing_safety_doc)]

use std::cell::RefCell;
use std::collections::BTreeMap;
#[cfg(test)]
use std::collections::BTreeSet;
use std::sync::atomic::{AtomicU64, Ordering};

use ow_math::{Mat4, Quat, Vec2, Vec3, Vec4};
use ow_net::state::EntityKind;
use ow_platform::{gl, GlProgram};
use ow_render::mesh::{Mesh, Vertex};
use ow_render::gpu_deferred::{
    ground_shadow_frame_bytes, ground_shadow_params_bytes, GpuCascade, GpuDeferred,
    GpuInstancedObject, GpuLighting, GpuMaterial, GpuObject, GpuObjectHistory,
    GroundShadowBlocks, UniformBlock,
};
use ow_render::gpu_mesh::{InstancedMeshBatch, MeshBatch};
use ow_render::pass::ShadowPass;
use ow_render::renderer::{
    Frustum, LodMetric, MeshLodGroup, ObjectBatch, ObjectBatchKey, ObjectDrawBatch, ObjectFrame,
    ObjectInstance,
};
use ow_render::{
    shader::{
        self, pbr_fragment_bytes, pbr_instanced_vertex_bytes, pbr_sampler_name, sky_frame_bytes,
        sky_params_bytes, PbrFragmentParams, PbrInstancedVertexParams, PbrSampler,
    },
    PBR_FRAGMENT_SHADER, PBR_VERTEX_SHADER,
};
use ow_world::streaming::{ChunkLod, SectorId, StreamRequest};
use ow_world::WaterBody;

use crate::geom::MeshBuf;
use crate::level::{Level, StaticBatch, TextureSlot};
use crate::netplay::NetplayEntity;
use crate::world_stream::WorldStream;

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
// Ground-contact shadows
// ---------------------------------------------------------------------------

/// Height a contact blob floats above the surface it sits on.
///
/// The blob is a blended quad drawn at the actor's own foot height; lifting it
/// by a couple of centimetres keeps it out of the road/terrain z-fighting band
/// without visibly detaching it. `ow_math`'s terrain is flat enough here that a
/// fixed lift beats a per-frame surface probe.
const GROUND_SHADOW_LIFT: f32 = 0.02;

/// Vertical speed above which a walker is treated as airborne.
///
/// The prologue's peds walk and fall but never jump, so this only has to
/// separate "standing on the road" from "mid-fall": anything slower than a
/// walking bob is grounded and casts a blob.
const GROUNDED_MAX_VERTICAL_SPEED: f32 = 0.5;

/// Vertical speed above which a vehicle is treated as airborne.
///
/// Deliberately looser than the walker bound, and for a structural reason rather
/// than by taste: a ped's vertical speed is dominated by its walk bob and by the
/// kerb-height steps it takes, which are centimetres per frame, so a tight bound
/// is what separates walking from falling. A car has no walk cycle — its body's
/// vertical speed is suspension breathing (centimetres at roughly 1 Hz) — while
/// the only thing that should suppress a vehicle's blob is a genuine launch off
/// the bank or the bridge, which happens at several metres per second. Copying
/// the ped value here would trade a real classification (is the car in the air?)
/// for a much noisier one (is the suspension settled this instant?).
const VEHICLE_GROUNDED_MAX_VERTICAL_SPEED: f32 = 1.5;

/// Half-extents of a character's contact blob (x across the feet, z along them).
///
/// The shader's character mode draws its two foot ellipses inside the unit
/// square of the quad, so a ~0.5 m half-extent puts the feet and the torso core
/// AO at human scale.
pub const CHARACTER_SHADOW_SCALE: Vec3 = Vec3::new(0.52, 1.0, 0.62);

/// Half-extents of a vehicle's contact blob (x across the track, z along the
/// wheelbase).
///
/// The shader's vehicle mode draws a chassis box plus four tire patches inside
/// the unit square, so this is the old static blob's footprint (`1.35 x 2.65`,
/// roughly a sedan's half-width and half-length) restored as a per-car
/// footprint: one blob per car, scaled to the body it belongs to.
pub const VEHICLE_SHADOW_SCALE: Vec3 = Vec3::new(1.35, 1.0, 2.65);

/// Contact strength handed to `u_shadow_intensity`.
///
/// A constant rather than an inline literal in the draw so a pin can hold it: the
/// failure this file was just cured of (uploads resolving to location `-1` on the
/// HLSL-derived source) leaves the uniform at its GL default of `0.0`, i.e. an
/// invisible shadow with no error. `0.78` is the value the pass has always used.
pub const GROUND_SHADOW_INTENSITY: f32 = 0.78;

/// True when every component of `v` is finite (`ow_math::Vec3` has no predicate).
fn vec3_is_finite(v: Vec3) -> bool {
    v.x.is_finite() && v.y.is_finite() && v.z.is_finite()
}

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

/// Tangent perpendicular to `normal`, preferring world +X.
///
/// Used to build a right-handed orthonormal frame for the water normal map.
fn tangent_for(normal: Vec3) -> Vec3 {
    let mut tangent = Vec3::RIGHT - normal * normal.dot(&Vec3::RIGHT);
    if tangent.length_squared() < 1e-4 {
        tangent = Vec3::FORWARD - normal * normal.dot(&Vec3::FORWARD);
    }
    tangent.normalize()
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
    /// Horizontal distance in metres to the basin rectangle edge. Drives the
    /// alpha fade only: fading at a real geometry shore would erase the foam
    /// exactly where the opaque geometry already occludes the plane.
    basin_inset: f32,
    /// Horizontal distance in metres to the nearest shore (terrain above the
    /// waterline or an obstacle footprint). Drives the foam band.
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
///
/// `basin_inset` (distance to the artificial basin edge) drives the alpha fade;
/// the foam weight already comes from the real shore field in `shade`.
fn water_surface_color(shade: &WaterShade, basin_inset: f32) -> (Vec3, f32) {
    let beach_mix = 1.0 - smoothstep(-0.6, 0.6, shade.shore_distance);
    let foam_color = WATER_FOAM.lerp(&WATER_FOAM_BEACH, beach_mix);
    let color = WATER_SHALLOW
        .lerp(&WATER_DEEP, shade.depth)
        .lerp(&foam_color, shade.foam);
    let edge_fade = smoothstep(0.0, WATER_EDGE_FADE, basin_inset);
    (color, water_alpha(shade.depth, shade.foam) * edge_fade)
}

/// Whether the terrain march can find a shore: at least one grid vertex must
/// be above the waterline.
fn terrain_march_needed(base: &[WaterVertexBase], level: f32) -> bool {
    base.iter().any(|v| v.terrain > level)
}

/// Marches from 0 towards `limit` in `step` increments until `dry` reports
/// land, then bisects the bracketing interval `refine` times.
///
/// Returns the first dry distance found (or `limit` when the ray never leaves
/// the water), so the caller gets the shore distance instead of the coarse
/// march step it happened to land on.
fn march_shore(limit: f32, step: f32, refine: u32, mut dry: impl FnMut(f32) -> bool) -> f32 {
    let mut distance = 0.0;
    while distance < limit {
        distance += step;
        if dry(distance) {
            let mut wet = distance - step;
            let mut shore = distance;
            for _ in 0..refine {
                let mid = (wet + shore) * 0.5;
                if dry(mid) {
                    shore = mid;
                } else {
                    wet = mid;
                }
            }
            return shore.min(limit);
        }
    }
    limit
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
                    basin_inset: 0.0,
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
            let basin_inset = (v.x - self.min.x)
                .min(self.max.x - v.x)
                .min(v.z - self.min.y)
                .min(self.max.y - v.z)
                .max(0.0);
            v.terrain = terrain;
            v.bed = terrain - RIVER_CHANNEL_DEPTH * smoothstep(0.0, RIVER_CHANNEL_WIDTH, basin_inset);
            v.basin_inset = basin_inset;
            v.shore_inset = 0.0;
            v.splat_foam = 0.0;
        }
    }

    /// Horizontal distance from every vertex to the nearest shore, in metres.
    ///
    /// The shore is the basin edge, terrain rising above the waterline (the
    /// kerb/promenade on the east side), or a collider that pierces the
    /// surface. Foam is measured against this field; the alpha edge fade uses
    /// [`WaterVertexBase::basin_inset`] instead.
    fn sample_shore_inset(&mut self, level: &Level) {
        /// Terrain march step, in metres.
        const MARCH_STEP: f32 = 1.0;
        /// Bisection steps once a march brackets the shoreline: two halvings
        /// bring the 1 m step down to 0.25 m.
        const MARCH_REFINE: u32 = 2;

        // A march that can never hit dry terrain is pure work. The heightfield
        // is interpolated between its samples, and any floor-driven ridge also
        // has a collider (handled below), so when no grid vertex is above the
        // waterline the march is skipped entirely.
        let any_dry = terrain_march_needed(&self.base, self.water.level);
        let water_level = self.water.level;

        for v in &mut self.base {
            let mut inset = v.basin_inset;

            // Walk outward until the ground rises out of the water. A vertex
            // already on dry land has no waterline distance.
            if v.terrain > water_level {
                inset = 0.0;
            } else if any_dry {
                for (dx, dz) in [(1.0f32, 0.0f32), (-1.0, 0.0), (0.0, 1.0), (0.0, -1.0)] {
                    inset = inset.min(march_shore(inset, MARCH_STEP, MARCH_REFINE, |d| {
                        level
                            .terrain_height(v.x + dx * d, v.z + dz * d)
                            .is_some_and(|h| h > water_level)
                    }));
                }
                // Diagonal rays only refine a shore an axis already found:
                // they correct the up-to-sqrt(2) overestimate at corners.
                if inset < v.basin_inset {
                    let inv = std::f32::consts::FRAC_1_SQRT_2;
                    for (dx, dz) in [(inv, inv), (inv, -inv), (-inv, inv), (-inv, -inv)] {
                        inset = inset.min(march_shore(inset, MARCH_STEP, MARCH_REFINE, |d| {
                            level
                                .terrain_height(v.x + dx * d, v.z + dz * d)
                                .is_some_and(|h| h > water_level)
                        }));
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
            let verts = &batch.mesh.verts;
            let indices = &batch.mesh.indices;
            // Walk triangles, not vertices: a long thin box (rails, ballast)
            // has its only vertices at the far ends, outside the river, yet
            // its faces cross the surface along the whole span.
            //
            // `.0` keeps the old `chunks_exact` semantics exactly: a trailing
            // partial triangle is ignored, not read.
            for tri in indices.as_chunks::<3>().0 {
                let (Some(a), Some(b), Some(c)) = (
                    verts.get(tri[0] as usize),
                    verts.get(tri[1] as usize),
                    verts.get(tri[2] as usize),
                ) else {
                    continue;
                };
                let (a, b, c) = (a.position, b.position, c.position);
                // All three on one side of the surface: nothing crosses.
                let (da, db, dc) = (
                    a.y - WATER_LEVEL,
                    b.y - WATER_LEVEL,
                    c.y - WATER_LEVEL,
                );
                if da * db > 0.0 && db * dc > 0.0 && da * dc > 0.0 {
                    continue;
                }
                // Fully outside the water rectangle (with the splat margin).
                if a.x.min(b.x).min(c.x) > self.max.x + SPLAT_RADIUS
                    || a.x.max(b.x).max(c.x) < self.min.x - SPLAT_RADIUS
                    || a.z.min(b.z).min(c.z) > self.max.y + SPLAT_RADIUS
                    || a.z.max(b.z).max(c.z) < self.min.y - SPLAT_RADIUS
                {
                    continue;
                }
                // The contact line of the triangle with the surface plane.
                let mut segment = [Vec3::ZERO; 2];
                let mut count = 0;
                for (p, dp, q, dq) in [(a, da, b, db), (b, db, c, dc), (c, dc, a, da)] {
                    let point = if dp == 0.0 && dq == 0.0 {
                        // Edge lying on the surface: splat it whole.
                        if count < 2 {
                            segment[count] = p;
                            count += 1;
                        }
                        q
                    } else if (dp <= 0.0) != (dq <= 0.0) || dp == 0.0 || dq == 0.0 {
                        p.lerp(&q, dp / (dp - dq))
                    } else {
                        continue;
                    };
                    if count < 2 {
                        segment[count] = point;
                        count += 1;
                    }
                }
                if count == 2 {
                    self.splat_foam_segment(segment[0], segment[1], cell_x, cell_z, SPLAT_RADIUS);
                }
            }
        }
    }

    /// Adds foam along a surface-contact segment, so long geometry contributes
    /// continuously instead of only where its vertices happen to fall.
    fn splat_foam_segment(&mut self, a: Vec3, b: Vec3, cell_x: f32, cell_z: f32, radius: f32) {
        let (sx, sz) = (b.x - a.x, b.z - a.z);
        let length_sq = sx * sx + sz * sz;
        let (lo_x, hi_x) = (a.x.min(b.x) - radius, a.x.max(b.x) + radius);
        let (lo_z, hi_z) = (a.z.min(b.z) - radius, a.z.max(b.z) + radius);
        if hi_x < self.min.x || lo_x > self.max.x || hi_z < self.min.y || lo_z > self.max.y {
            return;
        }
        let col0 = (((lo_x - self.min.x) / cell_x).floor().max(0.0) as usize).min(self.cols);
        let col1 = (((hi_x - self.min.x) / cell_x).ceil().max(0.0) as usize).min(self.cols);
        let row0 = (((lo_z - self.min.y) / cell_z).floor().max(0.0) as usize).min(self.rows);
        let row1 = (((hi_z - self.min.y) / cell_z).ceil().max(0.0) as usize).min(self.rows);
        for row in row0..=row1 {
            let pz = self.min.y + row as f32 * cell_z;
            for col in col0..=col1 {
                let px = self.min.x + col as f32 * cell_x;
                let t = if length_sq > 1e-8 {
                    (((px - a.x) * sx + (pz - a.z) * sz) / length_sq).clamp(0.0, 1.0)
                } else {
                    0.0
                };
                let dx = px - (a.x + sx * t);
                let dz = pz - (a.z + sz * t);
                let distance = (dx * dx + dz * dz).sqrt();
                if distance >= radius {
                    continue;
                }
                let weight = 1.0 - distance / radius;
                let target = &mut self.base[row * (self.cols + 1) + col];
                target.splat_foam = target.splat_foam.max(weight);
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
            let (color, alpha) = water_surface_color(&shade, base.basin_inset);
            let uv = Vec2::new(
                base.x * 0.045 + flow.x * time * 0.02,
                base.z * 0.045 + flow.z * time * 0.02,
            );
            let pos = Vec3::new(base.x, shade.surface, base.z);
            let normal = self.water.surface_normal(pos, time);
            // Orthonormal, right-handed tangent frame (T x B = N): the shader
            // builds mat3(T, B, N) without Gram-Schmidt, so handing it the
            // default RIGHT/FORWARD pair would mirror the normal map in V.
            let tangent = tangent_for(normal);
            let mut vertex = Vertex::new(pos)
                .with_normal(normal)
                .with_uv(uv)
                .with_color(Vec4::new(color.x, color.y, color.z, alpha));
            vertex.tangent = tangent;
            vertex.bitangent = normal.cross(tangent);
            self.verts.push(vertex);
        }
    }

    fn is_empty(&self) -> bool {
        self.verts.is_empty() || self.indices.is_empty()
    }
}

// ---------------------------------------------------------------------------
// Static level streaming
// ---------------------------------------------------------------------------

// The static level is uploaded once into four merged material groups (one per
// surface family) and drawn from there. Streaming does not change that data:
// it decides which of its batches are resident and at which LOD, so an unload
// only stops drawing a batch's existing range and never has to move another
// batch's vertices.
//
// Residency is CPU-side bookkeeping only. The merged groups are already the
// single draw source for both the forward and the deferred path, so keeping a
// second GPU copy per batch would only duplicate resident geometry and pay its
// upload cost - and no draw path would ever bind it.
//
// `ChunkLod` has one tier per district LOD slot, which is why the per-batch LOD
// tally below is a fixed array: the best tier is the first non-zero count.
const _: () = assert!((ChunkLod::Impostor as usize) + 1 == DISTRICT_MAX_LODS);

/// One of the four merged static material groups.
///
/// Mirrors the Prologue's static material split (`TextureSlot` plus the
/// `"bank"` name test that separates the vault interior from its props).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
enum StaticGroup {
    Street,
    Bank,
    RealBank,
    Props,
}

impl StaticGroup {
    /// Number of groups, and the size of every per-group array.
    const COUNT: usize = 4;

    /// Every group, in per-group array order.
    const ALL: [StaticGroup; Self::COUNT] = [
        StaticGroup::Street,
        StaticGroup::Bank,
        StaticGroup::RealBank,
        StaticGroup::Props,
    ];

    /// The group a level batch belongs to, exactly as the full upload splits
    /// them.
    fn of(batch: &StaticBatch) -> Self {
        match batch.texture {
            TextureSlot::Bank if batch.name.contains("bank") => StaticGroup::Bank,
            TextureSlot::Bank => StaticGroup::Props,
            TextureSlot::Snow => StaticGroup::Street,
            TextureSlot::RealBank => StaticGroup::RealBank,
        }
    }

    /// Index into per-group arrays.
    fn index(self) -> usize {
        self as usize
    }
}

/// Where one level batch lives inside the merged groups.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct BatchRange {
    group: StaticGroup,
    /// First vertex of the batch in its group's vertex buffer.
    vertex_start: u32,
    vertex_count: u32,
    /// First index of the batch in its group's index buffer.
    index_start: u32,
    index_count: u32,
}

impl BatchRange {
    /// Whether the batch owns anything drawable.
    fn is_empty(&self) -> bool {
        self.vertex_count == 0 || self.index_count == 0
    }
}

/// The whole static level, merged into its four material groups, plus the
/// per-batch ranges streaming indexes.
#[derive(Default)]
struct MergedStatic {
    street: MeshBuf,
    bank: MeshBuf,
    props: MeshBuf,
    realbank: MeshBuf,
    /// One entry per `Level::batches` element, in level order.
    ranges: Vec<BatchRange>,
}

impl MergedStatic {
    fn of(&self, group: StaticGroup) -> &MeshBuf {
        match group {
            StaticGroup::Street => &self.street,
            StaticGroup::Bank => &self.bank,
            StaticGroup::RealBank => &self.realbank,
            StaticGroup::Props => &self.props,
        }
    }

    fn of_mut(&mut self, group: StaticGroup) -> &mut MeshBuf {
        match group {
            StaticGroup::Street => &mut self.street,
            StaticGroup::Bank => &mut self.bank,
            StaticGroup::RealBank => &mut self.realbank,
            StaticGroup::Props => &mut self.props,
        }
    }
}

/// Merges a level's static batches into the four material groups.
///
/// This is the full-level upload the renderer has always done - the same
/// append order, the same index rebasing - extended with the per-batch ranges
/// that streaming needs to draw one batch of the result.
fn merge_static_groups(level: &Level) -> MergedStatic {
    let mut merged = MergedStatic {
        ranges: Vec::with_capacity(level.batches.len()),
        ..MergedStatic::default()
    };
    for batch in &level.batches {
        let group = StaticGroup::of(batch);
        let dst = merged.of_mut(group);
        let vertex_start = dst.verts.len() as u32;
        let index_start = dst.indices.len() as u32;
        dst.verts.extend_from_slice(&batch.mesh.verts);
        dst.indices
            .extend(batch.mesh.indices.iter().map(|i| i + vertex_start));
        merged.ranges.push(BatchRange {
            group,
            vertex_start,
            vertex_count: batch.mesh.verts.len() as u32,
            index_start,
            index_count: batch.mesh.indices.len() as u32,
        });
    }
    merged
}

/// Resolves the level static batch handles owned by one stream sector.
///
/// The world streamer owns the sector partition, so the renderer must not
/// re-derive it from the level geometry: it asks whoever planned the sectors.
/// [`WorldStream`] implements this from its registered chunk payloads.
pub trait SectorBatches {
    /// Batch handles referenced by sector `id`.
    ///
    /// May repeat a handle (a hostile plan) and may name handles outside the
    /// uploaded level; [`StreamedLevel`] deduplicates and skips those.
    fn sector_batches(&self, id: SectorId) -> Vec<u32>;
}

impl SectorBatches for WorldStream {
    fn sector_batches(&self, id: SectorId) -> Vec<u32> {
        self.chunk(id)
            .map(|chunk| chunk.geometry.iter().map(|payload| payload.mesh_id).collect())
            .unwrap_or_default()
    }
}

/// What applying one [`StreamRequest`] did.
///
/// Every outcome is explicit, so a duplicate or stale request is a typed
/// no-op instead of a silent double count or double release.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StreamApply {
    /// The sector became resident; `batches` level batches became resident
    /// with it (a batch already resident through another sector is reused).
    Loaded { batches: u32 },
    /// The sector was already resident: nothing changed.
    AlreadyResident,
    /// The sector left residency; `batches` level batches lost their last
    /// reference and stopped drawing.
    Unloaded { batches: u32 },
    /// Unload or SetLod for a sector that is not resident: nothing changed.
    UnknownSector,
    /// The sector stayed resident and its tier changed.
    LodChanged { from: ChunkLod, to: ChunkLod },
    /// The sector stayed resident at the tier it already had.
    LodUnchanged,
}

/// Residency of one sector as the renderer mirrored it.
struct SectorResidency {
    lod: ChunkLod,
    /// Batch handles captured at load time, deduplicated. Unload uses this
    /// list, not the source's current plan, so a level swap between a load and
    /// its unload cannot release the wrong batches.
    batches: Vec<u32>,
}

/// One level batch's streaming state.
///
/// Plain bookkeeping over the merged data, deliberately `Copy`: a slot that
/// owned a GPU submission could not be copied, so a load cannot create one and
/// an unload cannot leave one behind.
#[derive(Clone, Copy)]
struct StreamBatchSlot {
    range: BatchRange,
    /// Resident sectors referencing this batch.
    sectors: u32,
    /// Resident sectors per LOD tier: the best tier is the first non-zero.
    lod_counts: [u32; DISTRICT_MAX_LODS],
}

impl StreamBatchSlot {
    /// Most detailed tier among the resident sectors referencing this batch.
    fn best_lod(&self) -> ChunkLod {
        match self.lod_counts.iter().position(|count| *count > 0) {
            Some(3) => ChunkLod::Impostor,
            Some(2) => ChunkLod::Low,
            Some(1) => ChunkLod::Medium,
            _ => ChunkLod::High,
        }
    }
}

/// Static-batch residency and LOD, driven by [`StreamRequest`]s.
///
/// Holds no level data of its own: a batch's bytes stay in the [`MergedStatic`]
/// groups and this only tracks which batches are resident and at which tier.
/// The merged groups are the draw source, so residency needs no GPU copy of
/// its own; an unload is O(1) per referenced batch and leaves nothing behind.
struct StreamedLevel {
    /// One slot per level batch, in level order.
    batches: Vec<StreamBatchSlot>,
    /// Resident sectors.
    sectors: BTreeMap<SectorId, SectorResidency>,
    /// Draw runs per group, rebuilt whenever residency changes.
    runs: [Vec<std::ops::Range<u32>>; StaticGroup::COUNT],
    /// Whether the resident set owns the static draw selection.
    ///
    /// False after [`Renderer::upload_level`]: the full upload draws every
    /// batch, exactly as before streaming existed. A level reset must not pop
    /// the street down to the few sectors a loading budget has delivered yet,
    /// so the first Unload that actually releases a batch switches it on -
    /// from then on only resident batches draw, and loading every sector
    /// reproduces the full draw bit for bit.
    active: bool,
    /// Index length of each group when every batch is resident.
    full: [std::ops::Range<u32>; StaticGroup::COUNT],
}

impl StreamedLevel {
    /// Builds the streaming state for the merged level whose batches are
    /// described by `ranges`; nothing is resident yet.
    fn new(ranges: Vec<BatchRange>) -> Self {
        let mut full: [std::ops::Range<u32>; StaticGroup::COUNT] =
            std::array::from_fn(|_| 0..0);
        for range in &ranges {
            let end = range.index_start + range.index_count;
            let slot = &mut full[range.group.index()];
            slot.end = slot.end.max(end);
        }
        let batches = ranges
            .into_iter()
            .map(|range| StreamBatchSlot {
                range,
                sectors: 0,
                lod_counts: [0; DISTRICT_MAX_LODS],
            })
            .collect();
        let mut level = Self {
            batches,
            sectors: BTreeMap::new(),
            runs: std::array::from_fn(|_| Vec::new()),
            active: false,
            full,
        };
        level.rebuild_runs();
        level
    }

    fn batch_count(&self) -> usize {
        self.batches.len()
    }

    fn sector_count(&self) -> usize {
        self.sectors.len()
    }

    /// Whether an unload has handed the draw selection to the resident set.
    fn is_active(&self) -> bool {
        self.active
    }

    /// Index runs to draw for `group`.
    ///
    /// The whole group while the stream has not taken over, otherwise the
    /// contiguous runs of resident batches (adjacent ranges are merged, so a
    /// fully resident group is still one draw).
    fn runs(&self, group: StaticGroup) -> &[std::ops::Range<u32>] {
        &self.runs[group.index()]
    }

    /// Best resident LOD of `handle`, or `None` while it is not resident.
    fn batch_lod(&self, handle: u32) -> Option<ChunkLod> {
        let slot = self.batches.get(handle as usize)?;
        (slot.sectors > 0).then(|| slot.best_lod())
    }

    /// Applies `requests` in order, returning one outcome per request.
    fn apply(
        &mut self,
        requests: &[StreamRequest],
        sectors: &impl SectorBatches,
    ) -> Vec<StreamApply> {
        let mut outcomes = Vec::with_capacity(requests.len());
        for request in requests {
            outcomes.push(self.apply_one(*request, sectors));
        }
        outcomes
    }

    fn apply_one(&mut self, request: StreamRequest, sectors: &impl SectorBatches) -> StreamApply {
        match request {
            StreamRequest::Load { id, lod } => {
                self.load(id, lod, &sectors.sector_batches(id))
            }
            StreamRequest::Unload { id } => self.unload(id),
            StreamRequest::SetLod { id, lod } => self.set_lod(id, lod),
        }
    }

    /// Makes one sector resident.
    ///
    /// The first sector referencing a batch counts it resident; every later
    /// one only raises the reference count. A repeated Load of a resident
    /// sector is [`StreamApply::AlreadyResident`] and changes nothing.
    fn load(&mut self, id: SectorId, lod: ChunkLod, handles: &[u32]) -> StreamApply {
        if self.sectors.contains_key(&id) {
            return StreamApply::AlreadyResident;
        }
        let mut batches = handles.to_vec();
        batches.sort_unstable();
        batches.dedup();
        let mut entered = 0u32;
        for handle in &batches {
            let index = *handle as usize;
            let Some(slot) = self.batches.get_mut(index) else {
                continue;
            };
            if slot.range.is_empty() {
                continue;
            }
            if slot.sectors == 0 {
                entered += 1;
            }
            slot.sectors += 1;
            slot.lod_counts[lod as usize] += 1;
        }
        self.sectors.insert(id, SectorResidency { lod, batches });
        self.rebuild_runs();
        StreamApply::Loaded { batches: entered }
    }

    /// Drops one sector and releases its batch references.
    ///
    /// An unknown sector is [`StreamApply::UnknownSector`]: nothing to release,
    /// nothing to release twice. The first unload that leaves a batch without
    /// any reference hands the draw selection to the resident set: until then
    /// the full upload still covers everything that was ever resident, and
    /// after it the unloaded batch must stop drawing.
    fn unload(&mut self, id: SectorId) -> StreamApply {
        let Some(sector) = self.sectors.remove(&id) else {
            return StreamApply::UnknownSector;
        };
        let mut released = 0u32;
        for handle in &sector.batches {
            let index = *handle as usize;
            let Some(slot) = self.batches.get_mut(index) else {
                continue;
            };
            if slot.sectors == 0 {
                continue;
            }
            slot.sectors -= 1;
            slot.lod_counts[sector.lod as usize] =
                slot.lod_counts[sector.lod as usize].saturating_sub(1);
            if slot.sectors == 0 {
                released += 1;
            }
        }
        if released > 0 {
            self.active = true;
        }
        self.rebuild_runs();
        StreamApply::Unloaded { batches: released }
    }

    /// Re-tiers a resident sector; an unknown one is a typed no-op.
    fn set_lod(&mut self, id: SectorId, lod: ChunkLod) -> StreamApply {
        let Some(sector) = self.sectors.get_mut(&id) else {
            return StreamApply::UnknownSector;
        };
        let from = sector.lod;
        if from == lod {
            return StreamApply::LodUnchanged;
        }
        sector.lod = lod;
        for handle in &sector.batches {
            let index = *handle as usize;
            let Some(slot) = self.batches.get_mut(index) else {
                continue;
            };
            if slot.sectors == 0 {
                continue;
            }
            slot.lod_counts[from as usize] =
                slot.lod_counts[from as usize].saturating_sub(1);
            slot.lod_counts[lod as usize] += 1;
        }
        StreamApply::LodChanged { from, to: lod }
    }

    /// Rebuilds the per-group draw runs from residency.
    fn rebuild_runs(&mut self) {
        for (group, runs) in self.runs.iter_mut().enumerate() {
            runs.clear();
            if !self.active {
                let full = &self.full[group];
                if full.start < full.end {
                    runs.push(full.clone());
                }
                continue;
            }
            for slot in &self.batches {
                if slot.sectors == 0
                    || slot.range.group.index() != group
                    || slot.range.is_empty()
                {
                    continue;
                }
                let start = slot.range.index_start;
                let end = start + slot.range.index_count;
                match runs.last_mut() {
                    // Batches of one group are appended in level order, so a
                    // resident batch directly after the last run extends it.
                    Some(last) if last.end == start => last.end = end,
                    _ => runs.push(start..end),
                }
            }
        }
    }

    /// Forgets every sector and returns to the full draw.
    ///
    /// The stream owns no GL objects, so this needs no current context; it is
    /// the state [`Renderer::upload_level`] gives a newly installed level.
    fn release(&mut self) {
        for slot in &mut self.batches {
            slot.sectors = 0;
            slot.lod_counts = [0; DISTRICT_MAX_LODS];
        }
        self.sectors.clear();
        self.active = false;
        self.rebuild_runs();
    }
}

/// Mirrors the stream's per-batch LODs into the district's chunk overrides.
///
/// The district chunk key is caller-defined; a chunk equal to a level batch
/// handle receives that batch's streamed tier, and every other chunk falls
/// back to its own distance selection. Free function so the whole decision is
/// pinned without a GL context.
fn sync_district_lods(district: &mut DistrictScene, stream: &StreamedLevel) {
    for handle in 0..stream.batch_count() {
        let handle = handle as u32;
        match stream.batch_lod(handle) {
            Some(lod) => district.set_chunk_lod(handle, lod),
            None => district.clear_chunk_lod(handle),
        }
    }
}


// ---------------------------------------------------------------------------
// District batching: culling, LOD and streaming
// ---------------------------------------------------------------------------

/// Levels a district prototype may register.
///
/// Four matches the Blender pipeline's LOD0..LOD3 chain and the world
/// streamer's four tiers, and it lets [`DistrictStats::lod_instances`] stay a
/// fixed array. A chain with more levels is refused at registration instead of
/// being silently truncated.
pub const DISTRICT_MAX_LODS: usize = 4;

/// Surface family a district batch draws with.
///
/// The variants mirror the Prologue's four static material groups, so a
/// district prop shades like its street counterpart instead of inventing a
/// fifth material set.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DistrictMaterial {
    Street = 0,
    Bank = 1,
    RealBank = 2,
    Props = 3,
}

impl DistrictMaterial {
    /// Every variant, in batch-key order.
    pub const ALL: [DistrictMaterial; 4] = [
        DistrictMaterial::Street,
        DistrictMaterial::Bank,
        DistrictMaterial::RealBank,
        DistrictMaterial::Props,
    ];

    /// The family a batch key's `material_id` encodes; unknown ids draw as
    /// the street material rather than panicking.
    fn from_id(id: Option<u32>) -> Self {
        Self::ALL
            .into_iter()
            .find(|material| Some(*material as u32) == id)
            .unwrap_or(DistrictMaterial::Street)
    }
}

/// GL texture ids the district material families draw with.
///
/// The same three textures the static level groups bind, so a district prop
/// and its street twin cannot shade differently.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct DistrictTextures {
    street: u32,
    bank: u32,
    realbank: u32,
}

impl DistrictTextures {
    /// Texture, metallic and roughness for one family, using the static
    /// groups' constants.
    fn surface(self, material: DistrictMaterial) -> (u32, f32, f32) {
        match material {
            DistrictMaterial::Street => (self.street, STREET_METALLIC, STREET_ROUGHNESS),
            DistrictMaterial::Bank => (self.bank, BANK_METALLIC, BANK_ROUGHNESS),
            DistrictMaterial::RealBank => {
                (self.realbank, REALBANK_METALLIC, REALBANK_ROUGHNESS)
            }
            DistrictMaterial::Props => (self.realbank, PROPS_METALLIC, PROPS_ROUGHNESS),
        }
    }
}

/// One placed prop in the district stream.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DistrictObject {
    /// Prototype id from [`DistrictScene::register_prototype`].
    pub prototype: u32,
    /// Surface family; one prototype under two materials lands in two
    /// batches.
    pub material: DistrictMaterial,
    /// World transform applied to the prototype mesh.
    pub transform: Mat4,
    /// Streaming group this object belongs to.
    ///
    /// Opaque to the renderer: it is only compared against the resident set
    /// installed by [`DistrictScene::set_resident_chunks`]. The app maps
    /// whatever its streamer reports (a sector or level-batch id) into it.
    pub chunk: u32,
}

impl DistrictObject {
    pub fn new(
        prototype: u32,
        material: DistrictMaterial,
        transform: Mat4,
        chunk: u32,
    ) -> Self {
        Self {
            prototype,
            material,
            transform,
            chunk,
        }
    }
}

/// Camera inputs the district planner reads.
#[derive(Clone, Copy, Debug)]
pub struct DistrictCamera {
    pub position: Vec3,
    /// World -> clip transform (`projection * view`).
    pub view_projection: Mat4,
    /// Vertical field of view in radians, read only by screen-radius LOD
    /// chains.
    pub fov_y: f32,
    /// Viewport height in pixels, read only by screen-radius LOD chains.
    pub viewport_height: f32,
}

impl DistrictCamera {
    pub fn new(
        position: Vec3,
        view_projection: Mat4,
        fov_y: f32,
        viewport_height: f32,
    ) -> Self {
        Self {
            position,
            view_projection,
            fov_y,
            viewport_height,
        }
    }

    /// The camera the Prologue renders one frame with at `width` x `height`.
    ///
    /// Builds the same projection and view [`Renderer::render`] builds from the
    /// sanitised view, so a headless plan matches the real frame.
    pub fn from_view(view: &CameraView, width: u32, height: u32) -> Self {
        let view = sanitized_camera_view(view);
        let aspect = width as f32 / height.max(1) as f32;
        let proj = Mat4::perspective(
            view.fov_deg.to_radians(),
            aspect,
            CAMERA_NEAR,
            CAMERA_FAR,
        );
        let camera = Mat4::look_at(view.pos, view.look, Vec3::UP);
        Self {
            position: view.pos,
            view_projection: proj * camera,
            fov_y: view.fov_deg.to_radians(),
            viewport_height: height as f32,
        }
    }
}

/// What one district plan contains.
///
/// The counters are the evidence: `objects` is the whole scene, `visible` the
/// instances submitted and `batches` the draw calls they need.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DistrictStats {
    /// Objects in the scene.
    pub objects: u32,
    /// Objects whose chunk is resident (the streamed-in set).
    pub resident: u32,
    /// Resident objects dropped for a non-finite transform.
    pub invalid: u32,
    /// Resident objects whose prototype id is not registered.
    pub unresolved: u32,
    /// Resident objects rejected by the view frustum.
    pub culled: u32,
    /// Objects submitted as instances.
    pub visible: u32,
    /// Instanced submissions: one draw call each.
    pub batches: u32,
    /// Triangles submitted after LOD selection.
    pub triangles: u32,
    /// Instances per LOD level.
    pub lod_instances: [u32; DISTRICT_MAX_LODS],
}

/// One frame's district draw plan: the batches to submit and what they cost.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct DistrictPlan {
    pub batches: Vec<ObjectDrawBatch>,
    pub stats: DistrictStats,
}

/// Streamed prop objects and their LOD chains, as the district render path
/// consumes them.
///
/// Pure CPU state: no GL is touched until [`Renderer::draw_district`] submits a
/// plan. The app feeds it (from the level and the streamer) and the renderer
/// plans it once per frame.
#[derive(Clone, Debug, Default)]
pub struct DistrictScene {
    prototypes: Vec<MeshLodGroup>,
    objects: Vec<DistrictObject>,
    /// Largest axis scale of each object's transform, parallel to `objects`.
    ///
    /// A placed object's transform never changes (the scene only hands out
    /// `&DistrictObject`), so the three column lengths are derived once when
    /// the object is added instead of on every plan - the cull needs the scale
    /// for the world-space radius and the screen-radius LOD needs it again.
    scales: Vec<f32>,
    /// Chunks currently resident; `None` means the whole district is.
    ///
    /// Sorted and deduplicated when installed: membership is a scan for the
    /// handful of chunks a district streams at once ([`resident_contains`]),
    /// which is the plan's per-object hot test.
    resident: Option<Vec<u32>>,
    /// Forced LOD tier per chunk, from the world streamer.
    chunk_lods: BTreeMap<u32, ChunkLod>,
    /// Bumped on every mutation; the GPU batch cache re-submits only when it
    /// changes.
    revision: u64,
}

/// Set membership for the resident chunk list.
///
/// The list is sorted and deduplicated at install time
/// ([`DistrictScene::set_resident_chunks`]). A district streams a handful of
/// chunks at once, so the common case is scanned linearly - a few contiguous
/// comparisons beat a binary search's branch chain - and a large set falls
/// back to binary search.
fn resident_contains(resident: &[u32], chunk: u32) -> bool {
    if resident.len() <= 16 {
        resident.contains(&chunk)
    } else {
        resident.binary_search(&chunk).is_ok()
    }
}

impl DistrictScene {
    pub fn new() -> Self {
        Self::default()
    }

    /// Registers a LOD chain as a district prototype and returns its id.
    ///
    /// Bounds are sanitised exactly like the engine's
    /// `Renderer::register_mesh_lod`: a non-finite bound becomes `+infinity`,
    /// a negative one zero, and levels are stably sorted ascending, so a metric
    /// exactly equal to a bound selects the next level. Returns `None` for an
    /// empty chain (nothing could ever be drawn) or one longer than
    /// [`DISTRICT_MAX_LODS`] (the counters could not index it).
    pub fn register_prototype(&mut self, group: MeshLodGroup) -> Option<u32> {
        if group.levels.is_empty() || group.levels.len() > DISTRICT_MAX_LODS {
            return None;
        }
        let mut levels = group.levels;
        for level in &mut levels {
            level.max = if level.max.is_finite() {
                level.max.max(0.0)
            } else {
                f32::INFINITY
            };
        }
        // Stable: equal bounds keep registration order.
        levels.sort_by(|a, b| a.max.total_cmp(&b.max));
        let id = u32::try_from(self.prototypes.len()).ok()?;
        self.prototypes.push(MeshLodGroup {
            metric: group.metric,
            levels,
        });
        self.revision += 1;
        Some(id)
    }

    /// Number of registered prototypes.
    pub fn prototype_count(&self) -> usize {
        self.prototypes.len()
    }

    /// The LOD chain registered under `id`, if any.
    pub fn prototype(&self, id: u32) -> Option<&MeshLodGroup> {
        self.prototypes.get(id as usize)
    }

    /// Adds one placed prop and returns its index.
    pub fn add_object(&mut self, object: DistrictObject) -> u32 {
        let id = self.objects.len() as u32;
        self.objects.push(object);
        self.scales.push(max_axis_scale(&object.transform));
        self.revision += 1;
        id
    }

    /// The objects, in insertion order.
    pub fn objects(&self) -> &[DistrictObject] {
        &self.objects
    }

    /// Number of objects in the scene.
    pub fn object_count(&self) -> usize {
        self.objects.len()
    }

    /// Restricts the district to `chunks`: an object draws only while its
    /// chunk is in this set.
    ///
    /// Chunk ids are opaque to the renderer; the app maps whatever the
    /// streamer reports (a `WorldStream` sector or level-batch id) into
    /// [`DistrictObject::chunk`].
    pub fn set_resident_chunks(&mut self, chunks: impl IntoIterator<Item = u32>) {
        let mut resident: Vec<u32> = chunks.into_iter().collect();
        resident.sort_unstable();
        resident.dedup();
        self.resident = Some(resident);
        self.revision += 1;
    }

    /// Drops the residency filter: every chunk is resident again.
    pub fn clear_resident_filter(&mut self) {
        self.resident = None;
        self.revision += 1;
    }

    /// Whether `chunk` is currently resident.
    pub fn chunk_is_resident(&self, chunk: u32) -> bool {
        match &self.resident {
            Some(resident) => resident_contains(resident, chunk),
            None => true,
        }
    }

    /// Forces the LOD tier of every object in `chunk`.
    ///
    /// The world streamer already measures distance to a sector's bounds
    /// (including velocity prediction), so once it reports a tier it is the
    /// authority for that chunk: [`Self::plan`] draws the forced tier instead
    /// of re-measuring each prop. The tier is clamped to the prototype's
    /// registered levels. Setting the tier a chunk already has changes nothing
    /// (no revision bump); the value is opaque to the renderer, like
    /// [`DistrictObject::chunk`].
    pub fn set_chunk_lod(&mut self, chunk: u32, lod: ChunkLod) {
        if self.chunk_lods.insert(chunk, lod) != Some(lod) {
            self.revision += 1;
        }
    }

    /// Drops a chunk's forced tier; it returns to distance selection.
    pub fn clear_chunk_lod(&mut self, chunk: u32) {
        if self.chunk_lods.remove(&chunk).is_some() {
            self.revision += 1;
        }
    }

    /// Drops every forced tier.
    pub fn clear_chunk_lods(&mut self) {
        if !self.chunk_lods.is_empty() {
            self.chunk_lods.clear();
            self.revision += 1;
        }
    }

    /// The forced tier of `chunk`, if any.
    pub fn chunk_lod(&self, chunk: u32) -> Option<ChunkLod> {
        self.chunk_lods.get(&chunk).copied()
    }

    /// Monotonic revision of the scene's contents, bumped by every mutation.
    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// Culls, LOD-selects and batches the resident district for `camera`.
    ///
    /// Hostile input follows one policy:
    ///
    /// - an object whose transform has a non-finite element is dropped
    ///   (`invalid`), exactly like the engine's object batches;
    /// - an object whose prototype id is not registered is dropped
    ///   (`unresolved`) instead of panicking;
    /// - a non-finite world centre or radius is kept (`+infinity` radius): a
    ///   conservative bound must never lose drawable geometry;
    /// - a camera matrix with a non-finite element keeps every object, the
    ///   same untrusted-camera rule [`Frustum`] documents;
    /// - an empty district plans to zero batches and the draw is skipped.
    pub fn plan(&self, camera: &DistrictCamera) -> DistrictPlan {
        let frustum = Frustum::from_view_projection(&camera.view_projection);
        let mut stats = DistrictStats {
            objects: self.objects.len() as u32,
            ..DistrictStats::default()
        };
        let mut items: Vec<(ObjectBatchKey, ObjectInstance)> = Vec::with_capacity(self.objects.len());
        let mut triangles: u64 = 0;

        for (object, &scale) in self.objects.iter().zip(&self.scales) {
            if !self.chunk_is_resident(object.chunk) {
                continue;
            }
            stats.resident += 1;
            if !object.transform.m.iter().all(|value| value.is_finite()) {
                stats.invalid += 1;
                continue;
            }
            let Some(group) = self.prototypes.get(object.prototype as usize) else {
                stats.unresolved += 1;
                continue;
            };
            let Some(first) = group.levels.first() else {
                stats.unresolved += 1;
                continue;
            };
            // A tier forced by the world streamer wins over the local metric:
            // the streamer owns the sector's budget and prediction, so the
            // renderer draws what it reports. Clamped to the registered chain
            // so a hostile tier can never index past it.
            //
            // The world-space sphere is computed once here instead of in both
            // the LOD metric and the frustum test: the transform is the same
            // for both, and the scale is cached per object.
            let (center, radius) = first.mesh.bounding_sphere;
            let world_center = object.transform.transform_point(center);
            let lod = match self.chunk_lods.get(&object.chunk) {
                Some(lod) => (*lod as usize).min(group.levels.len() - 1),
                None => select_lod_at(group, camera, radius, world_center, scale),
            };
            let Some(level) = group.levels.get(lod) else {
                continue;
            };
            let world_radius = sphere_world_radius_at(radius, scale);
            if !frustum.intersects_sphere(world_center, world_radius) {
                stats.culled += 1;
                continue;
            }
            let material_id = Some(object.material as u32);
            items.push((
                ObjectBatchKey {
                    mesh_id: object.prototype,
                    lod: lod as u32,
                    material_id,
                },
                ObjectInstance {
                    transform: object.transform,
                    material_id,
                },
            ));
            stats.visible += 1;
            stats.lod_instances[lod] += 1;
            triangles += level.mesh.triangle_count() as u64;
        }

        // Batches come out in key order whatever the insertion order, exactly
        // like the engine's object batches. Unstable is enough: equal keys land
        // adjacent either way, and the instance order inside a batch is
        // canonicalised just below, so no observable order depends on it.
        items.sort_unstable_by_key(|(key, _)| *key);
        let mut batches: Vec<ObjectDrawBatch> = Vec::new();
        let mut start = 0;
        while start < items.len() {
            let key = items[start].0;
            let mut end = start + 1;
            while end < items.len() && items[end].0 == key {
                end += 1;
            }
            // Each batch's instances get their exact final capacity, so the
            // grouping never reallocates or copies a growing batch.
            let mut instances = Vec::with_capacity(end - start);
            instances.extend(items[start..end].iter().map(|(_, instance)| *instance));
            batches.push(ObjectDrawBatch { key, instances });
            start = end;
        }
        // Canonical instance order inside a batch: the stream may deliver the
        // same objects in any order, and sorting makes the plan a pure
        // function of the resident set instead of of its history. The order is
        // a total order over exact transform bits, so unstable and stable
        // sorts agree; equal transforms are indistinguishable instances.
        for batch in &mut batches {
            batch
                .instances
                .sort_unstable_by(|a, b| transform_order(&a.transform, &b.transform));
        }

        stats.batches = batches.len() as u32;
        stats.triangles = triangles.min(u32::MAX as u64) as u32;
        DistrictPlan { batches, stats }
    }
}

/// Canonical order of two transforms, independent of insertion history.
///
/// Bit order, not numeric order: it must be a total order over the exact
/// `f32`s (the transforms are finite, so this only decides which comes first,
/// never whether they are equal). Compared element by element with an early
/// exit, which is the same lexicographic order as comparing the bit arrays but
/// stops at the first differing element instead of materialising both.
fn transform_order(a: &Mat4, b: &Mat4) -> std::cmp::Ordering {
    for (left, right) in a.m.iter().zip(&b.m) {
        match left.to_bits().cmp(&right.to_bits()) {
            std::cmp::Ordering::Equal => {}
            other => return other,
        }
    }
    std::cmp::Ordering::Equal
}

/// LOD level for one object, mirroring the engine's selection policy.
///
/// Test-facing wrapper over [`select_lod_at`]: the planner already has the
/// object's world sphere and scale, so it calls the prepared variant directly.
///
/// Levels are ordered highest detail first and the bounds ascend, so the
/// sorted position is read from the cheap end for [`LodMetric::ScreenRadius`]:
/// the projected radius *shrinks* with distance, so a larger radius must
/// select a lower index. A metric exactly on a bound belongs to the next level
/// of the sorted list (the cheaper one for distance, the higher-detail one for
/// screen radius); a NaN metric keeps the highest detail; `+infinity` selects
/// the cheapest level for distance and the highest detail for screen radius
/// (an object at the camera fills the screen).
#[cfg(test)]
fn select_lod(group: &MeshLodGroup, camera: &DistrictCamera, transform: &Mat4) -> usize {
    let Some(first) = group.levels.first() else {
        return 0;
    };
    let (center, radius) = first.mesh.bounding_sphere;
    let world_center = transform.transform_point(center);
    let scale = max_axis_scale(transform);
    select_lod_at(group, camera, radius, world_center, scale)
}

/// [`select_lod`] on an already-transformed bounding sphere.
///
/// `scale` is the transform's largest axis scale ([`max_axis_scale`]) and
/// `radius` the prototype's own sphere radius, so the caller can share both
/// with the frustum test instead of re-deriving them.
fn select_lod_at(
    group: &MeshLodGroup,
    camera: &DistrictCamera,
    radius: f32,
    world_center: Vec3,
    scale: f32,
) -> usize {
    if group.levels.is_empty() {
        return 0;
    }
    let value = match group.metric {
        LodMetric::Distance => (world_center - camera.position).length(),
        LodMetric::ScreenRadius => screen_radius(radius, scale, camera, world_center),
    };
    if value.is_nan() {
        return 0;
    }
    let position = group
        .levels
        .iter()
        .position(|level| value < level.max)
        .unwrap_or(group.levels.len() - 1);
    match group.metric {
        LodMetric::Distance => position,
        LodMetric::ScreenRadius => group.levels.len() - 1 - position,
    }
}

/// Projected radius in pixels, matching the engine's screen-radius metric.
///
/// The Prologue's cameras are perspective, so only that projection exists
/// here; a hostile fov or viewport is clamped exactly like the camera's own
/// projection instead of producing NaN.
fn screen_radius(
    radius: f32,
    scale: f32,
    camera: &DistrictCamera,
    world_center: Vec3,
) -> f32 {
    if !scale.is_finite() || !radius.is_finite() {
        return f32::NAN;
    }
    let world_radius = (radius * scale).max(0.0);
    let distance = (world_center - camera.position).length();
    if !distance.is_finite() || distance <= 0.0 {
        return f32::INFINITY;
    }
    let fov_y = if camera.fov_y.is_finite() {
        camera
            .fov_y
            .clamp(1.0e-3, std::f32::consts::PI - 1.0e-3)
    } else {
        std::f32::consts::FRAC_PI_3
    };
    let viewport = if camera.viewport_height.is_finite() {
        camera.viewport_height.max(0.0)
    } else {
        0.0
    };
    let focal = viewport / (2.0 * (fov_y * 0.5).tan());
    world_radius * focal / distance
}

/// Largest column length of a transform's linear part: its largest axis
/// scale.
fn max_axis_scale(transform: &Mat4) -> f32 {
    let m = &transform.m;
    let column = |c: usize| Vec3::new(m[c * 4], m[c * 4 + 1], m[c * 4 + 2]).length();
    column(0).max(column(1)).max(column(2))
}

/// World-space radius of a prototype's bounding sphere under `transform`.
///
/// Test-facing wrapper over [`sphere_world_radius_at`]: the planner caches the
/// scale per object and calls the prepared variant.
///
/// The largest axis scale keeps the sphere conservative under rotation and
/// non-uniform scale. A non-finite result becomes `+infinity`: such an object
/// is never culled, because dropping drawable geometry is worse than one
/// wasted draw.
#[cfg(test)]
fn sphere_world_radius(radius: f32, transform: &Mat4) -> f32 {
    sphere_world_radius_at(radius, max_axis_scale(transform))
}

/// [`sphere_world_radius`] from an already-computed largest axis scale.
fn sphere_world_radius_at(radius: f32, scale: f32) -> f32 {
    if !radius.is_finite() || !scale.is_finite() {
        return f32::INFINITY;
    }
    let world = radius.max(0.0) * scale;
    if world.is_finite() {
        world
    } else {
        f32::INFINITY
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

/// Persistent GPU state for one district batch key.
///
/// Shared by the forward and deferred district paths: either one draws the
/// slot as a single instanced submission. `InstancedMeshBatch::submit`
/// re-uploads the prototype vertices, so a slot remembers which scene revision
/// and instance count it already holds and only re-submits when one of them
/// changed.
struct DistrictBatchSlot {
    key: ObjectBatchKey,
    batch: InstancedMeshBatch,
    /// Instance count of the last submission that reached the GPU.
    submitted: u32,
    /// [`DistrictScene::revision`] at that submission.
    revision: u64,
}

impl DistrictBatchSlot {
    fn new(key: ObjectBatchKey) -> Self {
        Self {
            key,
            batch: InstancedMeshBatch::new(),
            submitted: 0,
            revision: 0,
        }
    }
}

/// Submits one planned batch into its cached [`InstancedMeshBatch`] slot.
///
/// The slot is keyed by the batch identity and remembers the scene revision
/// and instance count it already holds, so a steady frame re-uploads only the
/// instance matrices (`InstancedMeshBatch::submit` also rewrites the prototype
/// vertices, which is why it is skipped when nothing changed). `matrices` is
/// scratch storage reused by the caller.
///
/// Returns the slot index when the batch can draw; the forward and deferred
/// district paths share this so they can never disagree about what a batch is.
fn submit_district_batch(
    slots: &mut Vec<DistrictBatchSlot>,
    matrices: &mut Vec<Mat4>,
    revision: u64,
    batch: &ObjectDrawBatch,
    vertices: &[Vertex],
    indices: &[u32],
) -> Option<usize> {
    let slot_index = match slots.binary_search_by(|slot| slot.key.cmp(&batch.key)) {
        Ok(index) => index,
        Err(index) => {
            slots.insert(index, DistrictBatchSlot::new(batch.key));
            index
        }
    };
    matrices.clear();
    matrices.extend(batch.instances.iter().map(|instance| instance.transform));
    let slot = &mut slots[slot_index];
    if slot.revision != revision || slot.submitted as usize != batch.instances.len() {
        slot.batch.submit(vertices, indices, matrices);
        slot.submitted = slot.batch.instance_count();
        slot.revision = revision;
    }
    slot.batch.is_ready().then_some(slot_index)
}

pub struct Renderer {
    pub pbr: GlProgram,
    pub sky: GlProgram,
    pub shadow: GlProgram,

    pub sky_verts: Vec<Vertex>,
    pub sky_indices: Vec<u32>,

    /// Which source [`Self::sky`] was compiled from, captured once at
    /// construction (the same contract as [`Self::shadow_source`]).
    sky_source: shader::ShaderSourceKind,

    /// Uniform-buffer blocks of the HLSL-derived sky program; `None` on the
    /// Rust constant. Released in [`Self::release_gl_resources`].
    sky_blocks: Option<SkyBlocks>,

    /// One ground-contact blob per grounded body, rebuilt every frame.
    ///
    /// The per-blob transforms are baked into the vertices rather than pushed
    /// as instanced attributes, so a crowd of any size is one buffer on a GL
    /// path that has no instanced attribute divisor. The buffer is shared by
    /// both shadow kinds; [`ShadowRange`]s slice it into at most two draws,
    /// because the kind can only be bound as state (`u_shadow_type`), not
    /// carried per vertex without touching the engine's shader and vertex
    /// layout.
    dyn_shadows: MeshBuf,

    /// Index ranges of the frame's blobs, one per kind that is present.
    ///
    /// Reused every frame (see [`Self::build_ground_shadows`]) so steady-state
    /// submission allocates nothing.
    shadow_ranges: Vec<ShadowRange>,

    /// Which source [`Self::shadow`] was compiled from, captured once at
    /// construction.
    ///
    /// The upload names come from this value, never from a literal, and never
    /// from a fresh read of the process-wide switch: the program that was
    /// actually compiled is the one that decides whether a name resolves, so a
    /// switch flipped after construction must not move the uploads to names the
    /// linked program does not declare.
    shadow_source: shader::ShaderSourceKind,

    /// Uniform-buffer blocks of the HLSL-derived shadow program; `None` on the
    /// Rust constant.
    ///
    /// The derived source addresses every ground-shadow uniform as a std140
    /// block member, and a block member has no `glGetUniformLocation` at all,
    /// so the pass must write the values into these buffers instead of calling
    /// `set_uniform_*`. They are owned for the renderer's life because the
    /// program reads its uniforms from them on every frame; the buffers are
    /// released in [`Self::release_gl_resources`].
    shadow_blocks: Option<GroundShadowBlocks>,

    pub width: i32,
    pub height: i32,

    /// Static level geometry, merged into its four material groups at upload.
    ///
    /// Streaming never moves this data: the per-batch ranges in
    /// [`StreamedLevel`] index into it.
    merged: MergedStatic,
    /// Static batch residency and LOD, driven by world-stream requests.
    stream: StreamedLevel,

    /// Streamed district props and their LOD chains.
    district: DistrictScene,
    /// Persistent GPU submission per district batch key, sorted by key.
    ///
    /// The plan's keys move with the camera (LOD) and the stream (residency),
    /// so a slot is created the first time a key appears and reused after;
    /// the count is bounded by prototypes * LOD levels * materials.
    district_batches: Vec<DistrictBatchSlot>,
    /// Instance matrices of one batch, reused every frame.
    district_matrices: Vec<Mat4>,
    /// Scratch mesh for expanded district draws when instancing is not
    /// available on this driver.
    district_scratch: MeshBuf,
    /// Forward-PBR variant that consumes [`InstancedMeshBatch`]'s per-instance
    /// model columns; `None` when the driver or the shader cannot support it
    /// and the expanded path is used instead.
    pbr_instanced: Option<DistrictPbr>,
    /// Counters of the last planned district frame.
    last_district_stats: DistrictStats,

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
    /// Reusable draw list for the deferred path's [`GpuObject`] batch.
    ///
    /// The objects borrow this renderer's mesh data, so they cannot outlive a
    /// frame; the batch keeps only their allocation and refills it every
    /// frame, so steady-state submission does not allocate. It also owns the
    /// previous model transform of every tracked dynamic draw, keyed by the
    /// stable id [`TexturedRunHistory`] resolves for that draw.
    object_batch: ObjectBatch,
    /// Stable ids of the textured dynamic actor draws across frames.
    textured_history: TexturedRunHistory,
    /// Per-entity index runs recorded in [`Self::dyn_actors`] this frame.
    ///
    /// Append order, so the draw splits the index buffer into runs and plain
    /// gaps with one forward cursor. Cleared with the buffer.
    pub dyn_actor_runs: Vec<ActorRun>,
    /// Entity id of every object in the history list, parallel to
    /// [`ObjectBatch`]'s entries (`None` for static geometry).
    history_entities: Vec<Option<u64>>,
    /// Reusable allocation for the history-paired object list.
    history_batch: HistoryBatch,
    /// Previous bone palette per dynamic entity, for the geometry pass's
    /// previous-pose reprojection.
    bone_history: BoneHistory,
    /// Frames started by [`Self::begin_frame`]. A remembered textured layout
    /// is only the previous one when frame numbers are consecutive.
    frame_index: u64,
    pub use_gpu_deferred: bool,
    /// Submit skinned meshes as bind-pose vertices plus a bone palette
    /// instead of CPU-deformed vertices (only valid with the deferred path).
    pub use_gpu_skinning: bool,
    /// Temporal anti-aliasing requested for the deferred path.
    taa: bool,
    /// Draw the blended overlays into the HDR target before the TAA resolve
    /// instead of after the post composite, and the history drops that policy
    /// changes requested.
    ///
    /// On by default, and only honoured while TAA is on: the overlays then
    /// accumulate, bloom and tone-map with the scene. Off reproduces the
    /// pre-TAA-05 chain exactly and is the legacy arm the overlay crawl
    /// measurement compares against.
    overlay_policy: OverlayPolicy,
    /// Per-frame cascaded shadow fitting for the GPU deferred path.
    shadow_pass: ShadowPass,
    /// World bounds of the loaded level, used to fit the GPU light volume.
    scene_bounds: (Vec3, Vec3),

    /// Animated river along the west side of the escape road.
    water: WaterSurface,
    /// Owned GPU submission batch for the water surface.
    ///
    /// It holds the water's vertex/index buffers across frames: the first
    /// draw creates them and every later one updates them in place, so the
    /// pass allocates no GL objects per frame. The CPU side already reuses its
    /// capacity in [`WaterSurface`].
    water_batch: MeshBatch,
    /// Procedural normal map used by the water pass.
    water_normal_tex: u32,
    /// Seconds of simulated time, advanced once per simulated step; drives
    /// the water.
    ///
    /// Kept in `f64`: an `f32` clock stops advancing a 1/60 s step after
    /// about three days of play and freezes the water.
    elapsed: f64,

    /// Requested render scale, already sanitised ([`sanitize_render_scale`]).
    ///
    /// The deferred targets and the 3D viewport are `window x scale`. Below
    /// 1.0 the presenter stretches the result back to the window; above 1.0
    /// the deferred composite resolves the supersampled target down to the
    /// window itself ([`output_size`]). 1.0 is the identity: the target is the
    /// window and the presenter is bypassed, so the reference image stays
    /// byte-identical.
    render_scale: f32,
    /// Off-screen colour copy the presenter stretches through.
    ///
    /// Allocated lazily on the first frame that renders below the window and
    /// resized with the target; `None` until then (and after a failed
    /// allocation, which falls that frame back to native).
    present_target: Option<PresentTarget>,
    /// Test hook: pretend the presenter's copy surface could not be allocated.
    ///
    /// The real failure needs a GL allocation to fail, which no test can force
    /// on a working driver; the fallback it triggers is what the pin checks.
    #[cfg(test)]
    force_presenter_failure: bool,
}

/// Colour copy the presenter stretches the scaled image through.
///
/// The deferred pipeline composites into the default framebuffer at the target
/// size, so the only way to reach the whole window from Prologue code is to
/// copy that region out and draw it back scaled. A texture-backed framebuffer
/// is that copy surface; it is colour-only because the 2D pass that follows the
/// upscale owns no depth.
struct PresentTarget {
    framebuffer: u32,
    texture: u32,
    width: u32,
    height: u32,
}

/// Why the presenter's copy surface could not be allocated.
///
/// Typed rather than a string because the zero-name arms are decisions (and
/// pinned ones), not just messages: a zero framebuffer is the *default*
/// framebuffer, whose status is `COMPLETE`, so a completeness-only check
/// accepts a failed allocation and the presenter copies into the window's back
/// buffer instead of its own texture.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PresentTargetError {
    /// `glGenTextures` returned no name.
    TextureAllocation,
    /// `glGenFramebuffers` returned no name.
    FramebufferAllocation,
    /// The colour framebuffer is not complete.
    IncompleteFramebuffer,
}

impl std::fmt::Display for PresentTargetError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::TextureAllocation => f.write_str("present texture allocation failed"),
            Self::FramebufferAllocation => f.write_str("present framebuffer allocation failed"),
            Self::IncompleteFramebuffer => f.write_str("present framebuffer is incomplete"),
        }
    }
}

/// Classifies what the presenter's allocation produced.
///
/// Both object names are checked before either is used: zero from a generator
/// is the documented failure, and zero is also a valid default-framebuffer name
/// whose status reports `COMPLETE` - exactly the case the completeness check
/// alone cannot see.
fn present_target_status(
    texture: u32,
    framebuffer: u32,
    complete: bool,
) -> Result<(), PresentTargetError> {
    if texture == 0 {
        return Err(PresentTargetError::TextureAllocation);
    }
    if framebuffer == 0 {
        return Err(PresentTargetError::FramebufferAllocation);
    }
    if !complete {
        return Err(PresentTargetError::IncompleteFramebuffer);
    }
    Ok(())
}

impl PresentTarget {
    /// Allocates the copy surface.
    ///
    /// # Safety
    /// Requires the GL context documented at the top of the module.
    unsafe fn new(width: u32, height: u32) -> Result<Self, PresentTargetError> {
        let (width, height) = (width.max(1), height.max(1));
        let (mut texture, mut framebuffer) = (0, 0);
        gl::glGenTextures(1, &mut texture);
        gl::glGenFramebuffers(1, &mut framebuffer);
        // Reject a failed name before anything is bound: binding the zero
        // framebuffer would target the window and its status is COMPLETE.
        if let Err(error) = present_target_status(texture, framebuffer, true) {
            if texture != 0 {
                gl::glDeleteTextures(1, &texture);
            }
            if framebuffer != 0 {
                gl::glDeleteFramebuffers(1, &framebuffer);
            }
            return Err(error);
        }
        gl::glBindTexture(gl::GL_TEXTURE_2D, texture);
        gl::glTexImage2D(
            gl::GL_TEXTURE_2D,
            0,
            gl::GL_RGBA as i32,
            width as i32,
            height as i32,
            0,
            gl::GL_RGBA,
            gl::GL_UNSIGNED_BYTE,
            std::ptr::null(),
        );
        gl::glTexParameteri(
            gl::GL_TEXTURE_2D,
            gl::GL_TEXTURE_MIN_FILTER,
            gl::GL_LINEAR as i32,
        );
        gl::glTexParameteri(
            gl::GL_TEXTURE_2D,
            gl::GL_TEXTURE_MAG_FILTER,
            gl::GL_LINEAR as i32,
        );
        gl::glTexParameteri(
            gl::GL_TEXTURE_2D,
            gl::GL_TEXTURE_WRAP_S,
            gl::GL_CLAMP_TO_EDGE as i32,
        );
        gl::glTexParameteri(
            gl::GL_TEXTURE_2D,
            gl::GL_TEXTURE_WRAP_T,
            gl::GL_CLAMP_TO_EDGE as i32,
        );
        let mut framebuffer = 0;
        gl::glGenFramebuffers(1, &mut framebuffer);
        gl::glBindFramebuffer(gl::GL_FRAMEBUFFER, framebuffer);
        gl::glFramebufferTexture2D(
            gl::GL_FRAMEBUFFER,
            gl::GL_COLOR_ATTACHMENT0,
            gl::GL_TEXTURE_2D,
            texture,
            0,
        );
        let complete =
            gl::glCheckFramebufferStatus(gl::GL_FRAMEBUFFER) == gl::GL_FRAMEBUFFER_COMPLETE;
        gl::glBindFramebuffer(gl::GL_FRAMEBUFFER, 0);
        gl::glBindTexture(gl::GL_TEXTURE_2D, 0);
        if let Err(error) = present_target_status(texture, framebuffer, complete) {
            gl::glDeleteFramebuffers(1, &framebuffer);
            gl::glDeleteTextures(1, &texture);
            return Err(error);
        }
        Ok(Self {
            framebuffer,
            texture,
            width,
            height,
        })
    }

    /// Deletes the GL objects; idempotent like the renderer's other releases.
    ///
    /// # Safety
    /// Requires the GL context documented at the top of the module.
    unsafe fn release(&mut self) {
        if self.framebuffer != 0 {
            gl::glDeleteFramebuffers(1, &self.framebuffer);
            self.framebuffer = 0;
        }
        release_texture(&mut self.texture, &mut |id| gl::glDeleteTextures(1, &id));
    }
}

/// `GL_READ_FRAMEBUFFER`/`GL_DRAW_FRAMEBUFFER` are not re-exported by
/// `ow_platform::gl` (it wraps only what it uses), so the two binding targets
/// are named here like `ow_render::gpu_deferred` does.
const GL_READ_FRAMEBUFFER: u32 = 0x8CA8;
const GL_DRAW_FRAMEBUFFER: u32 = 0x8CA9;

/// Period at which the water clock wraps without a visible jump.
///
/// At the river's parameters (0.9 wave cycles per second, 0.6 m/s flow along
/// Z at 0.02 uv per metre) 250 s is exactly 225 wave cycles and 3 tiles of
/// uv scroll, so both the wave field and the scrolling normal map are
/// periodic over it.
const WATER_TIME_WRAP: f64 = 250.0;

/// Advances the simulated water clock and wraps it to [`WATER_TIME_WRAP`].
fn advance_water_clock(elapsed: &mut f64, dt: f64) {
    *elapsed = (*elapsed + dt).rem_euclid(WATER_TIME_WRAP);
}

/// Advances the water clock by `steps` fixed simulation steps.
///
/// The clock follows simulated time, never presentation: a high-refresh
/// redraw that simulated nothing (`steps == 0`) leaves it where it is, and a
/// frame that caught up several steps moves it exactly that many. Adding one
/// step at a time keeps the f64 rounding sequence identical however the steps
/// are grouped into presented frames, so the water phase after N steps is the
/// same at 144 Hz, 60 Hz or 30 fps. At 60 Hz (one step per present) the
/// sequence is exactly the old per-present advance.
fn advance_water_clock_steps(elapsed: &mut f64, steps: u32) {
    for _ in 0..steps {
        advance_water_clock(elapsed, crate::FIXED_DT as f64);
    }
}

// ---------------------------------------------------------------------------
// Render scale
// ---------------------------------------------------------------------------

/// Smallest render scale the settings schema accepts.
///
/// Mirrors the `0.25..=2.0` clamp `VideoSettings` applies in
/// `ow_platform::settings`. The renderer re-clamps instead of trusting the
/// caller: [`Renderer::set_render_scale`] is a public entry point a hostile
/// value (or a hand-edited INI, which the parser does not clamp) can reach.
pub const RENDER_SCALE_MIN: f32 = 0.25;
/// Largest render scale the settings schema accepts.
pub const RENDER_SCALE_MAX: f32 = 2.0;
/// Step of one RENDER SCALE slider edit in the menu.
pub const RENDER_SCALE_STEP: f32 = 0.05;

/// Clamps a requested render scale into the range the settings schema accepts.
///
/// One policy for every degenerate value, matching
/// `EngineSettings::sanitized`: a non-finite request (NaN or an infinity)
/// falls back to 1.0, and a finite one clamps to
/// [`RENDER_SCALE_MIN`]..=[`RENDER_SCALE_MAX`]. The value is deliberately not
/// snapped here, so a hand-edited `render_scale=0.37` keeps its meaning.
pub fn sanitize_render_scale(scale: f32) -> f32 {
    if scale.is_finite() {
        scale.clamp(RENDER_SCALE_MIN, RENDER_SCALE_MAX)
    } else {
        1.0
    }
}

/// Steps a render scale by `delta` and snaps it onto the menu's hundredth grid.
///
/// Only the menu uses this: without the snap, repeated float additions drift
/// (1.0000001) and two paths to the same value stop comparing equal.
pub fn stepped_render_scale(scale: f32, delta: f32) -> f32 {
    let scale = sanitize_render_scale(scale + delta);
    let hundredths = (f64::from(scale) * 100.0).round() / 100.0;
    (hundredths as f32).clamp(RENDER_SCALE_MIN, RENDER_SCALE_MAX)
}

/// Deferred-target size for a window rendered at `scale`: `window x scale`,
/// rounded per axis and never zero.
///
/// Rounding is to nearest, so the common factors land on exact halves
/// (`1280x720` at `0.5` is `640x360`) and an odd size only loses the half
/// pixel. A product below one pixel still gets a 1x1 target: GL accepts it and
/// the presenter stretches it back, which is better than a zero-sized
/// framebuffer.
fn scaled_target_size(width: u32, height: u32, scale: f32) -> (u32, u32) {
    let scale = f64::from(sanitize_render_scale(scale));
    let axis = |extent: u32| ((f64::from(extent) * scale).round() as u32).max(1);
    (axis(width), axis(height))
}

/// Target size actually used for a window at `scale`: `window x scale`.
///
/// Above 1.0 this is larger than the window and is the supersampling buffer:
/// the deferred pipeline keeps rendering into it and its composite resolves
/// the result down to the window ([`GpuDeferred::with_output_size`]). Below
/// 1.0 it is the smaller image the presenter stretches back up.
fn effective_target_size(window: (u32, u32), scale: f32) -> (u32, u32) {
    scaled_target_size(window.0, window.1, scale)
}

/// Size the 3D image is presented at for a `target` under `window`.
///
/// The composite can only write into the window, so this is the target
/// clamped per axis: above 1.0 the supersampled target resolves down to the
/// window, while below 1.0 the (smaller) target is presented as-is for the
/// presenter to stretch. This is the size [`GpuDeferred::with_output_size`]
/// gets and the size the presenter compares against the window.
fn output_size(window: (u32, u32), target: (u32, u32)) -> (u32, u32) {
    (target.0.min(window.0), target.1.min(window.1))
}

/// Whether the presenter has to stretch the 3D image this frame.
///
/// `false` exactly when the *output* size already is the window: scale 1.0,
/// and the supersampled arm above it, where the deferred composite resolves to
/// the window itself. Only a target below the window (scale < 1.0) is
/// presented small and stretched here. The identity arm adds no pass at all,
/// which is what keeps the 1280x720 reference image byte-identical to the
/// pre-setting frame.
fn needs_present(window: (u32, u32), output: (u32, u32)) -> bool {
    output != window
}

/// Output size the frame actually presents, after the presenter attempt.
///
/// `presenter_ready` is whether the copy surface [`needs_present`] requires
/// exists. When it does not, the frame falls back to the whole window: the
/// deferred composite is told to draw at this size, so it resolves the target
/// up to the window itself and `present_scaled` is the no-op it is at native
/// size. Resetting only a local output would leave the composite writing a
/// target-sized corner of a window-sized frame.
fn present_output(window: (u32, u32), target: (u32, u32), presenter_ready: bool) -> (u32, u32) {
    let output = output_size(window, target);
    if needs_present(window, output) && !presenter_ready {
        window
    } else {
        output
    }
}

/// Applies a resize request to the renderer's tracked size.
///
/// `target` is the size the deferred targets must have for the requested
/// window (window x render scale, see [`effective_target_size`]). Returns the
/// window size to commit, or `None` when the request is a no-op (same size or
/// a minimised window). `rebuild` runs only when the deferred targets must be
/// recreated; its error is propagated *before* any size is committed, so the
/// renderer stays consistent and the app retries.
fn commit_resize(
    current: (i32, i32),
    requested: (u32, u32),
    target: (u32, u32),
    use_deferred: bool,
    gpu_size: Option<(u32, u32)>,
    rebuild: impl FnOnce(u32, u32) -> Result<(), String>,
) -> Result<Option<(i32, i32)>, String> {
    let (width, height) = requested;
    // A minimised window reports 0x0: keep the last real size instead of
    // rebuilding a 1x1 pipeline that has to be replaced on restore.
    if width == 0 || height == 0 {
        return Ok(None);
    }
    let requested = (width as i32, height as i32);
    let size_changed = current != requested;
    // Only the deferred path owns size-dependent targets; with it disabled
    // there is nothing to recreate. A stale pipeline is rebuilt even when the
    // tracked size already matches (e.g. the deferred path was toggled on
    // after a resize committed while it was disabled), but a matching size
    // still commits nothing.
    let targets_stale = use_deferred && gpu_size != Some(target);
    if !size_changed && !targets_stale {
        return Ok(None);
    }
    if targets_stale {
        rebuild(target.0, target.1)?;
    }
    Ok(size_changed.then_some(requested))
}

/// [`Renderer::resize`]'s decision, factored out so a pin exercises it.
///
/// The deferred targets are sized to `window x render_scale`, never the raw
/// window: passing the window would rebuild a full-size pipeline under a
/// sub-native scale and present an image that is already window-sized.
fn resize_targets(
    current: (i32, i32),
    window: (u32, u32),
    scale: f32,
    use_deferred: bool,
    gpu_size: Option<(u32, u32)>,
    rebuild: impl FnOnce(u32, u32) -> Result<(), String>,
) -> Result<Option<(i32, i32)>, String> {
    commit_resize(
        current,
        window,
        effective_target_size(window, scale),
        use_deferred,
        gpu_size,
        rebuild,
    )
}

/// Whether `scale` can be realised on a path that can (`supersampling`) or
/// cannot resolve a target larger than the window.
///
/// The forward path has no composite: it draws into the window-sized default
/// framebuffer and silently caps a request above 1.0 at native. Storing it
/// anyway would make the menu (which reads [`Renderer::render_scale`] back)
/// show a scale the frame is not rendered at, so the request is refused and
/// the old value stays - the same policy TAA follows on this path.
fn render_scale_supported(scale: f32, supersampling: bool) -> bool {
    scale <= 1.0 || supersampling
}

/// Whether TAA can take effect: it lives in the GPU deferred pipeline, so it
/// needs that pipeline to exist *and* to be the active rendering path.
fn taa_available(use_deferred: bool, has_pipeline: bool) -> bool {
    use_deferred && has_pipeline
}

/// Whether the blended overlays join the HDR image before the TAA resolve.
///
/// Joining gives them the scene's temporal accumulation - they then bloom and
/// tone-map with it instead of crawling over a stabilised background - and is
/// only correct while a resolve will run. Without TAA there is no history to
/// join, and the legacy chain (complete the post stack, then draw the overlays
/// over the composite) stays the exact pre-TAA-05 image.
///
/// Moving overlays keep the join too (the W26-20 policy): the committed
/// motion measurement in `ow_render::gpu_deferred` clears a vacated overlay's
/// ghost in one frame against a four-frame bound, so a split chain, a reduced
/// history weight or an overlay velocity attachment would cost more than the
/// measured defect. The post arm remains the negative control.
fn overlays_join_hdr(taa: bool, overlay_in_hdr: bool) -> bool {
    taa && overlay_in_hdr
}

/// Overlay-in-HDR policy and the TAA history drops it requested.
///
/// The real drop needs the GL-backed deferred pipeline, so the request count
/// is the headless observable: changing the policy requests exactly one drop,
/// while re-applying the same value requests none. The history holds overlay
/// colours from the other chain, so a change without a drop would ghost them
/// into the new one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct OverlayPolicy {
    /// Draw the blended overlays into the HDR target before the TAA resolve.
    in_hdr: bool,
    /// History drops requested so far.
    resets: u32,
}

impl Default for OverlayPolicy {
    fn default() -> Self {
        // On reproduces the pre-setting image.
        Self {
            in_hdr: true,
            resets: 0,
        }
    }
}

impl OverlayPolicy {
    /// Applies `in_hdr`; returns whether it changed and so needs one drop.
    fn set(&mut self, in_hdr: bool) -> bool {
        if self.in_hdr == in_hdr {
            return false;
        }
        self.in_hdr = in_hdr;
        self.resets = self.resets.saturating_add(1);
        true
    }
}

/// Simulated seconds one presented frame represents: its fixed steps.
///
/// The TAA history weight is a per-second decay
/// ([`ow_render::gpu_deferred::taa_history_weight_at`]), so the resolve needs
/// the time the frame covers, not a per-present constant. In a fixed-step game
/// that is exactly the steps simulated since the previous present: a
/// high-refresh redraw that simulated nothing elapsed no time, and a caught-up
/// frame ages the history by every step it ran. Over any whole simulated
/// duration the summed decay is then the same at 20, 60 or 144 Hz.
fn taa_frame_seconds(sim_steps: u32) -> f32 {
    sim_steps as f32 * crate::FIXED_DT
}

/// Whether the textured skinned batch submits bind-pose vertices with its
/// bone palette this frame instead of CPU-deformed ones.
///
/// The deferred pipeline is the only consumer that carries temporal history:
/// its geometry pass reprojects a skinned range through the previous frame's
/// bone palette ([`GpuObjectHistory::previous_bones`]), and the vertex shader
/// evaluates that only when the current range also arrives in bind pose with
/// its own palette (`u_is_skinned == 2`). CPU-deformed vertices carry no
/// weights, so a pose change is invisible to the resolve and the actor either
/// ghosts or loses its history entirely. `--gpu-skinning` remains the explicit
/// opt-in; whenever TAA will blend, the palette is mandatory. The forward
/// fallback never skins: its shader has no bone inputs, so it always keeps the
/// CPU-deformed vertices.
fn submits_bone_palette(use_deferred: bool, use_gpu_skinning: bool, taa: bool) -> bool {
    use_deferred && (use_gpu_skinning || taa)
}

/// Blended overlay passes, in submission order.
///
/// Water writes no depth, so additive emissive drawn *before* it would be
/// painted over by water fragments behind it; emissive therefore follows
/// water. Particles stay last: most flakes are in front of the surface, and
/// tinting them with the water blend would be worse than the rare occluded
/// flake showing through.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum OverlayPass {
    Water,
    Emissive,
    Particles,
}

const OVERLAY_ORDER: [OverlayPass; 3] =
    [OverlayPass::Water, OverlayPass::Emissive, OverlayPass::Particles];

/// Material uniforms a pass must leave neutral for the next pass.
///
/// Samplers keep their conventional units (albedo 0, normal 1, specular 2),
/// so an enabled map flag can never sample another map's texture.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct NeutralMaterial {
    has_texture: i32,
    albedo_map: i32,
    normal_map: i32,
    specular_map: i32,
    detail_map: i32,
    wrinkle_map: i32,
    has_normal_map: i32,
    has_specular_map: i32,
    has_detail: i32,
    has_wrinkle: i32,
    num_point_lights: i32,
}

const NEUTRAL_MATERIAL: NeutralMaterial = NeutralMaterial {
    has_texture: 0,
    albedo_map: 0,
    normal_map: 1,
    specular_map: 2,
    detail_map: DETAIL_TEXTURE_UNIT as i32,
    wrinkle_map: WRINKLE_TEXTURE_UNIT as i32,
    has_normal_map: 0,
    has_specular_map: 0,
    has_detail: 0,
    has_wrinkle: 0,
    num_point_lights: 0,
};

/// Restores neutral material state on `program`, unbinds the auxiliary
/// samplers and leaves texture unit 0 active.
///
/// Shared by [`Renderer::reset_material_state`] and the tail of
/// [`draw_textured`] so both leave exactly the same state behind.
unsafe fn reset_program_material(program: &GlProgram) {
    let state = NEUTRAL_MATERIAL;
    program.set_uniform_1i("u_has_texture", state.has_texture);
    program.set_uniform_1i("u_albedo_map", state.albedo_map);
    program.set_uniform_1i("u_normal_map", state.normal_map);
    program.set_uniform_1i("u_specular_map", state.specular_map);
    program.set_uniform_1i("u_detail_map", state.detail_map);
    program.set_uniform_1i("u_wrinkle_map", state.wrinkle_map);
    program.set_uniform_1i("u_has_normal_map", state.has_normal_map);
    program.set_uniform_1i("u_has_specular_map", state.has_specular_map);
    program.set_uniform_1i("u_has_detail", state.has_detail);
    program.set_uniform_1i("u_has_wrinkle", state.has_wrinkle);
    program.set_uniform_1i("u_num_point_lights", state.num_point_lights);
    program.set_uniform_4f("u_base_color", 1.0, 1.0, 1.0, 1.0);
    program.set_uniform_1f("u_alpha", 1.0);
    program.set_uniform_1f("u_metallic", 0.0);
    program.set_uniform_1f("u_roughness", 0.5);
    program.set_uniform_3f("u_emissive", 0.0, 0.0, 0.0);
    program.set_uniform_2f("u_detail_scale", 1.0, 1.0);
    program.set_uniform_1f("u_wrinkle_strength", 1.0);
    bind_texture_unit(state.wrinkle_map as u32, 0);
    bind_texture_unit(state.detail_map as u32, 0);
    bind_texture_unit(state.specular_map as u32, 0);
    bind_texture_unit(state.normal_map as u32, 0);
    gl::glActiveTexture(gl::GL_TEXTURE0);
}

/// Map flags an explicit forward pass writes before drawing.
///
/// `draw_textured` sets these per material range and its tail resets them, but
/// every other forward block exists precisely to not depend on that tail reset
/// (see the comment at the static-group block in [`Renderer::render`]). The
/// non-textured blocks bind no detail/wrinkle maps, so [`ForwardMapFlags::new`]
/// keeps those two zero; carrying every flag in one value makes an omission
/// impossible.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ForwardMapFlags {
    has_texture: i32,
    has_normal_map: i32,
    has_specular_map: i32,
    has_detail: i32,
    has_wrinkle: i32,
}

impl ForwardMapFlags {
    /// Flags for a pass binding the given maps; detail/wrinkle stay off.
    const fn new(has_texture: bool, has_normal_map: bool, has_specular_map: bool) -> Self {
        Self::textured(has_texture, has_normal_map, has_specular_map, false, false)
    }

    /// Flags for one [`draw_textured`] range, including the detail/wrinkle
    /// pair it binds on units 7/8.
    const fn textured(
        has_texture: bool,
        has_normal_map: bool,
        has_specular_map: bool,
        has_detail: bool,
        has_wrinkle: bool,
    ) -> Self {
        Self {
            has_texture: has_texture as i32,
            has_normal_map: has_normal_map as i32,
            has_specular_map: has_specular_map as i32,
            has_detail: has_detail as i32,
            has_wrinkle: has_wrinkle as i32,
        }
    }

    /// The `(uniform name, value)` writes this state performs, in order.
    const fn uploads(self) -> [(&'static str, i32); 5] {
        [
            ("u_has_texture", self.has_texture),
            ("u_has_normal_map", self.has_normal_map),
            ("u_has_specular_map", self.has_specular_map),
            ("u_has_detail", self.has_detail),
            ("u_has_wrinkle", self.has_wrinkle),
        ]
    }
}

/// Writes every forward map flag from one [`ForwardMapFlags`] value.
///
/// # Safety
/// Requires the GL context documented at the top of the module and the linked
/// forward PBR program.
unsafe fn apply_forward_map_flags(program: &impl PbrUniformSink, flags: ForwardMapFlags) {
    for (name, value) in flags.uploads() {
        program.set_uniform_1i(name, value);
    }
}

/// Uploads the per-frame scene block to `program`.
///
/// Shared by the forward PBR program and its instanced district variant so
/// the two can never drift; the uniform names are the forward shader's own.
fn upload_scene_uniforms(
    program: &impl PbrUniformSink,
    proj: &Mat4,
    view: &Mat4,
    env: Env,
    camera_pos: Vec3,
) {
    let p = env.params();
    program.set_uniform_mat4("u_proj", proj);
    program.set_uniform_mat4("u_view", view);
    program.set_uniform_mat4("u_model", &Mat4::IDENTITY);
    program.set_uniform_vec3("u_cam_pos", camera_pos);
    program.set_uniform_vec3("u_sun_dir", p.sun_dir);
    program.set_uniform_vec3("u_sun_color", p.sun_color);
    program.set_uniform_1f("u_sun_intensity", p.sun_intensity);
    program.set_uniform_3f(
        "u_ambient_sky",
        p.ambient_sky.x,
        p.ambient_sky.y,
        p.ambient_sky.z,
    );
    program.set_uniform_3f(
        "u_ambient_ground",
        p.ambient_ground.x,
        p.ambient_ground.y,
        p.ambient_ground.z,
    );
    program.set_uniform_1f("u_fog_density", p.fog_density);
    program.set_uniform_3f("u_fog_color", p.fog_color.x, p.fog_color.y, p.fog_color.z);
    program.set_uniform_1i("u_env_mode", env as i32);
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
        // Driver gate for the HLSL-derived GLSL. The engine creates its
        // context through the legacy `opengl32.dll` + `PIXELFORMATDESCRIPTOR`
        // path, so it never *asks* for a version: whatever the driver reports
        // is what has to compile. The generated source is `#version 450` with
        // `layout(binding = ...)` uniform blocks, so the Rust `#version 130`
        // constants stay the default and a derived pair is only used when the
        // reported version allows it.
        let driver_version = gl::get_driver_string(gl::GL_VERSION);
        let sky_source = shader::select_and_set_sky_dome_source(&driver_version);
        let (sky_vertex, sky_fragment) = shader::sky_dome_sources_for(sky_source);
        let sky = GlProgram::from_source(sky_vertex, sky_fragment)
            .map_err(|e| format!("sky shader: {e}"))?;
        // District props instance through `InstancedMeshBatch` when the
        // driver and the forward shader allow it; otherwise the district
        // expands each batch and draws it once (same image, more vertices).
        let pbr_instanced = instanced_pbr_program(&driver_version);
        let shadow_source = shader::select_and_set_ground_shadow_source(&driver_version);
        let (shadow_vertex, shadow_fragment) = shader::ground_shadow_sources_for(shadow_source);
        let shadow = GlProgram::from_source(shadow_vertex, shadow_fragment)
            .map_err(|e| format!("shadow shader: {e}"))?;
        // The derived program reads its uniforms from std140 blocks, and a
        // block member has no `glUniform*` location at all, so the blocks are
        // bound once here, at the binding points the goldens declare. The Rust
        // constant declares plain uniforms and keeps the named upload path.
        let shadow_blocks = match shadow_source {
            shader::ShaderSourceKind::HlslDerived => Some(
                // SAFETY: the GL context is current (the shaders above just
                // compiled on it) and `shadow` is linked.
                unsafe { GroundShadowBlocks::new(&shadow) }
                    .map_err(|e| format!("shadow uniform blocks: {e}"))?,
            ),
            shader::ShaderSourceKind::RustConstant => None,
        };
        // The sky program's derived source addresses its five uniforms as
        // members of two std140 blocks, so it needs the same upload state.
        let sky_blocks = match sky_source {
            shader::ShaderSourceKind::HlslDerived => Some(
                // SAFETY: the GL context is current and `sky` is linked.
                unsafe { SkyBlocks::new(&sky) }
                    .map_err(|e| format!("sky uniform blocks: {e}"))?,
            ),
            shader::ShaderSourceKind::RustConstant => None,
        };

        let (sky_verts, sky_indices) = build_sky_dome(16, 24, 600.0, -40.0);

        let (water_min, water_max) = water_bounds();
        // The shore field is filled by `upload_level`, just below.
        let water = WaterSurface::new(water_min, water_max);
        let water_normal =
            crate::assets::AssetLibrary::water_normal_texture(128, 0.55);
        // `upload_texture_gl` already sets trilinear minification, generates
        // the mip chain, restores the previous binding and leaves the
        // pixel-store alignments untouched, so no extra GL setup is needed.
        let water_normal_tex = crate::assets::upload_texture_gl(&water_normal, true);

        let mut r = Self {
            pbr,
            sky,
            shadow,
            sky_verts,
            sky_indices,
            sky_source,
            sky_blocks,
            dyn_shadows: MeshBuf::new(),
            shadow_ranges: Vec::with_capacity(ShadowKind::ALL.len()),
            shadow_source,
            shadow_blocks,
            width: width as i32,
            height: height as i32,
            merged: MergedStatic::default(),
            stream: StreamedLevel::new(Vec::new()),
            district: DistrictScene::new(),
            district_batches: Vec::new(),
            district_matrices: Vec::new(),
            district_scratch: MeshBuf::new(),
            pbr_instanced,
            last_district_stats: DistrictStats::default(),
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
            // Five static groups plus one entry per textured range; the
            // capacity only grows on the widest frame and is reused after.
            object_batch: ObjectBatch::with_capacity(16),
            textured_history: TexturedRunHistory::default(),
            dyn_actor_runs: Vec::new(),
            history_entities: Vec::new(),
            history_batch: HistoryBatch::default(),
            bone_history: BoneHistory::default(),
            frame_index: 0,
            use_gpu_deferred: false,
            use_gpu_skinning: false,
            taa: false,
            overlay_policy: OverlayPolicy::default(),
            shadow_pass: ShadowPass::new(SHADOW_MAP_SIZE, SHADOW_CASCADE_COUNT),
            scene_bounds: (Vec3::splat(-100.0), Vec3::splat(100.0)),
            water,
            water_batch: MeshBatch::new(),
            water_normal_tex,
            elapsed: 0.0,
            render_scale: 1.0,
            present_target: None,
            #[cfg(test)]
            force_presenter_failure: false,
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

    /// Releases the GL objects owned directly by the renderer.
    ///
    /// Must run while the window's GL context is current. `App` declares its
    /// GL-owning fields before `window`, so Rust (which drops struct fields in
    /// declaration order) drops this renderer first, and the app also calls
    /// this explicitly at shutdown. Idempotent: handles are zeroed as they are
    /// deleted, so an explicit call followed by `Drop` deletes nothing twice.
    pub fn release_gl_resources(&mut self) {
        release_texture(&mut self.water_normal_tex, &mut |id| unsafe {
            gl::glDeleteTextures(1, &id);
        });
        // The uniform blocks own GL buffer objects and their `Drop` deletes
        // them; taking them out runs it now, while the context is current.
        drop(self.shadow_blocks.take());
        drop(self.sky_blocks.take());
        // The static stream owns no GL objects; releasing it leaves no
        // residency behind after teardown.
        self.stream.release();
        // District batches and the instanced program own GL objects too, so
        // they are released here rather than at field drop after the window.
        drop(self.pbr_instanced.take());
        self.district_batches.clear();
        // The presenter's copy surface is a framebuffer plus a texture; both
        // are deleted now, while the context is still current.
        if let Some(mut present) = self.present_target.take() {
            // SAFETY: called from a `&mut self` context owner, and the caller
            // guarantees the GL context (documented on this method).
            unsafe { present.release() };
        }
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
        // The initial/full case: every batch is merged and drawn, exactly like
        // a Load of every sector. The stream starts empty and stays on the
        // full draw until an eviction actually removes a batch; the
        // district's stream-forced tiers die with the old level's handles.
        self.merged = merge_static_groups(level);
        self.stream = StreamedLevel::new(self.merged.ranges.clone());
        self.district.clear_chunk_lods();
        self.water.apply_level(level);
    }

    /// Applies world-stream transitions to the static batch set.
    ///
    /// One request is one transition, applied in order:
    ///
    /// - [`StreamRequest::Load`] makes the sector's static batches resident in
    ///   the mirror. A batch shared with another resident sector is reused,
    ///   and a Load of an already resident sector is
    ///   [`StreamApply::AlreadyResident`], so replayed requests are harmless.
    /// - [`StreamRequest::Unload`] drops the sector and releases its batch
    ///   references; a batch stops drawing when its last referencing sector
    ///   leaves. An unknown id is [`StreamApply::UnknownSector`], a typed
    ///   no-op.
    /// - [`StreamRequest::SetLod`] re-tiers a resident sector. A batch's tier
    ///   is the most detailed tier of the sectors still referencing it, and
    ///   the district draw selection reads it
    ///   ([`DistrictScene::set_chunk_lod`]).
    ///
    /// `sectors` resolves a sector id to its batch handles ([`SectorBatches`];
    /// [`WorldStream`] implements it). Handles outside the uploaded level are
    /// skipped. Returns one typed outcome per request, in request order.
    ///
    /// Residency is bookkeeping over the merged groups, not a GPU copy: the
    /// merged buffers are the draw source. The full upload keeps drawing until
    /// the first Unload actually releases a batch - a level reset followed by
    /// a few budgeted Loads must not pop the street - and from then on unloaded
    /// batches stop drawing; loading every sector reproduces the full draw
    /// exactly.
    pub fn apply_stream_requests(
        &mut self,
        requests: &[StreamRequest],
        sectors: &impl SectorBatches,
    ) -> Vec<StreamApply> {
        let outcomes = self.stream.apply(requests, sectors);
        sync_district_lods(&mut self.district, &self.stream);
        outcomes
    }

    // -- district -----------------------------------------------------------

    /// Replaces the streamed district object set.
    ///
    /// Drops the cached GPU batches with the old scene: their keys (prototype
    /// ids) belong to the old prototype table, so reusing a slot could draw an
    /// old mesh under a new key. Call after a level change or when a streamed
    /// region is delivered.
    pub fn set_district(&mut self, district: DistrictScene) {
        self.district = district;
        self.district_batches.clear();
        // A replaced scene loses its chunk tiers with the old object set; the
        // stream is still the authority, so re-apply them.
        sync_district_lods(&mut self.district, &self.stream);
    }

    /// The installed district.
    pub fn district(&self) -> &DistrictScene {
        &self.district
    }

    /// Mutable access for stream updates (objects, residency, prototypes).
    pub fn district_mut(&mut self) -> &mut DistrictScene {
        &mut self.district
    }

    /// Marks which streaming chunks are resident.
    ///
    /// Objects in other chunks stay in the scene but are neither planned nor
    /// drawn, so streaming out never loses their data.
    pub fn set_district_resident_chunks(&mut self, chunks: impl IntoIterator<Item = u32>) {
        self.district.set_resident_chunks(chunks);
    }

    /// Counters of the last planned district frame.
    pub fn district_stats(&self) -> DistrictStats {
        self.last_district_stats
    }

    /// Submits one planned district frame.
    ///
    /// Each batch is one instanced draw when the driver supports it
    /// ([`InstancedMeshBatch`]); otherwise its instances are expanded into one
    /// scratch mesh per batch and drawn once. Either way the draw count is the
    /// plan's batch count, never its instance count. An empty plan touches no
    /// GL state at all.
    ///
    /// # Safety
    /// Requires the GL context documented at the top of the module.
    unsafe fn draw_district(
        &mut self,
        plan: &DistrictPlan,
        proj: &Mat4,
        view: &Mat4,
        env: Env,
        camera_pos: Vec3,
        textures: DistrictTextures,
    ) {
        if plan.batches.is_empty() {
            return;
        }
        if let Some(program) = self.pbr_instanced.as_ref() {
            program.bind();
            upload_scene_uniforms(program, proj, view, env, camera_pos);
            program.set_uniform_mat4("u_model", &Mat4::IDENTITY);
            for batch in &plan.batches {
                let Some(group) = self.district.prototype(batch.key.mesh_id) else {
                    continue;
                };
                let Some(level) = group.levels.get(batch.key.lod as usize) else {
                    continue;
                };
                let (texture, metallic, roughness) =
                    textures.surface(DistrictMaterial::from_id(batch.key.material_id));
                set_district_material(program, texture, metallic, roughness);

                let revision = self.district.revision;
                let Some(slot_index) = submit_district_batch(
                    &mut self.district_batches,
                    &mut self.district_matrices,
                    revision,
                    batch,
                    &level.mesh.vertex_buffer.vertices,
                    &level.mesh.index_buffer.indices,
                ) else {
                    continue;
                };
                let slot = &self.district_batches[slot_index];
                // The derived arm reads its uniforms from the std140 blocks:
                // upload the state this batch just wrote before the draw.
                program.flush();
                slot.batch.draw();
                self.draw_calls += 1;
                self.triangles +=
                    level.mesh.triangle_count() as u32 * slot.batch.instance_count();
            }
        } else {
            self.pbr.bind();
            self.upload_scene_uniforms(proj, view, env, camera_pos);
            for batch in &plan.batches {
                let Some(group) = self.district.prototype(batch.key.mesh_id) else {
                    continue;
                };
                let Some(level) = group.levels.get(batch.key.lod as usize) else {
                    continue;
                };
                let (texture, metallic, roughness) =
                    textures.surface(DistrictMaterial::from_id(batch.key.material_id));
                set_district_material(&self.pbr, texture, metallic, roughness);
                self.district_scratch.clear();
                for instance in &batch.instances {
                    append_transformed_mesh(
                        &mut self.district_scratch,
                        &level.mesh,
                        &instance.transform,
                    );
                }
                if !self.district_scratch.indices.is_empty() {
                    draw_mesh(
                        &self.district_scratch.verts,
                        &self.district_scratch.indices,
                    );
                    self.draw_calls += 1;
                    self.triangles += self.district_scratch.indices.len() as u32 / 3;
                }
            }
        }
        // Later passes bind their own programs, but a frame with no shadows
        // and no overlays must not end on the instanced variant.
        self.pbr.bind();
    }

    /// Resizes the viewport and rebuilds the size-dependent deferred targets.
    ///
    /// The window size is committed only after the deferred pipeline (sized to
    /// `window x render_scale`) has been recreated successfully: a failed
    /// recreation keeps the working pipeline *and* the old dimensions, so
    /// `app::present` sees the mismatch again on the next frame and retries
    /// instead of leaving the viewport and the targets permanently out of sync.
    pub fn resize(&mut self, width: u32, height: u32) {
        let window = (width, height);
        let gpu_size = self
            .gpu_deferred
            .as_ref()
            .map(|gpu| (gpu.width(), gpu.height()));
        let mut rebuilt = None;
        let result = resize_targets(
            (self.width, self.height),
            window,
            self.render_scale,
            self.use_gpu_deferred,
            gpu_size,
            |target_width, target_height| {
                let output = output_size(window, (target_width, target_height));
                match GpuDeferred::new(target_width, target_height) {
                    // A fresh pipeline starts with TAA off, but `render`
                    // re-applies `self.taa` before every frame, so no restore
                    // is needed here.
                    Ok(gpu) => {
                        rebuilt = Some(gpu.with_output_size(output.0, output.1));
                        Ok(())
                    }
                    Err(e) => Err(e),
                }
            },
        );
        if let Some(gpu) = rebuilt {
            self.gpu_deferred = Some(gpu);
        }
        match result {
            Ok(Some((width, height))) => {
                self.width = width;
                self.height = height;
                let (tw, th) =
                    effective_target_size((width as u32, height as u32), self.render_scale);
                unsafe { gl::glViewport(0, 0, tw as i32, th as i32) };
            }
            Ok(None) => {}
            Err(e) => eprintln!(
                "[RENDER] GPU deferred resize failed, keeping the old pipeline: {e}"
            ),
        }
    }

    /// Applies a render scale: the deferred targets and the 3D viewport become
    /// `window x scale`, and the presenter stretches the result back.
    ///
    /// The request is sanitised ([`sanitize_render_scale`]). Above 1.0 the
    /// targets are supersampled and the deferred composite resolves them down
    /// to the window ([`output_size`]), so no presenter pass runs; below 1.0
    /// the target is the presented image and the presenter stretches it.
    /// Above 1.0 is only accepted while the GPU deferred composite is the
    /// active path ([`render_scale_supported`]); the forward path has no
    /// resolve and refuses it instead of storing a scale it cannot render.
    /// Rebuilding the deferred pipeline is transactional: on failure the old
    /// pipeline and the old scale stay, and the menu reads the effective value
    /// back through [`Self::render_scale`]. Returns whether the scale changed.
    pub fn set_render_scale(&mut self, scale: f32) -> bool {
        let scale = sanitize_render_scale(scale);
        if scale == self.render_scale {
            return false;
        }
        if !render_scale_supported(scale, self.supersampling_active()) {
            eprintln!(
                "[RENDER] render scale {scale:.2} refused on the forward path, keeping {:.2}: \
                 supersampling needs the GPU deferred composite",
                self.render_scale
            );
            return false;
        }
        let window = (self.width.max(1) as u32, self.height.max(1) as u32);
        let target = effective_target_size(window, scale);
        let output = output_size(window, target);
        let stale = self
            .gpu_deferred
            .as_ref()
            .is_some_and(|gpu| (gpu.width(), gpu.height()) != target);
        if stale {
            match GpuDeferred::new(target.0, target.1) {
                Ok(fresh) => self.gpu_deferred = Some(fresh.with_output_size(output.0, output.1)),
                Err(e) => {
                    eprintln!(
                        "[RENDER] render scale {scale:.2} refused, keeping {:.2}: {e}",
                        self.render_scale
                    );
                    return false;
                }
            }
        } else if let Some(gpu) = self.gpu_deferred.as_mut() {
            // The window can change while the deferred path is off (resize
            // then skips the rebuild), so the output may be stale even when
            // the target matches. It is not part of the targets, so it is
            // updated in place instead of reallocating the pipeline.
            gpu.set_output_size(output.0, output.1);
        }
        self.render_scale = scale;
        true
    }

    /// The render scale in effect (sanitised).
    pub fn render_scale(&self) -> f32 {
        self.render_scale
    }

    /// Whether the active path can supersample.
    ///
    /// Only the GPU deferred composite can resolve a target larger than the
    /// window down to it; the forward path draws straight into the
    /// window-sized default framebuffer.
    fn supersampling_active(&self) -> bool {
        self.use_gpu_deferred && self.gpu_deferred.is_some()
    }

    /// Makes sure the presenter's copy surface matches `target`.
    ///
    /// Returns `false` when allocation fails; the frame then renders at native
    /// size instead of leaving a small image in the corner.
    ///
    /// # Safety
    /// Requires the GL context documented at the top of the module.
    unsafe fn ensure_present_target(&mut self, target: (u32, u32)) -> bool {
        #[cfg(test)]
        if self.force_presenter_failure {
            return false;
        }
        if let Some(present) = self.present_target.as_ref() {
            if (present.width, present.height) == target {
                return true;
            }
        }
        if let Some(mut old) = self.present_target.take() {
            old.release();
        }
        match PresentTarget::new(target.0, target.1) {
            Ok(present) => {
                self.present_target = Some(present);
                true
            }
            Err(e) => {
                eprintln!(
                    "[RENDER] render-scale presenter unavailable, drawing at native size: {e}"
                );
                false
            }
        }
    }

    /// Stretches the 3D image from the output viewport over the whole window.
    ///
    /// Two blits: the output-sized region of the back buffer is copied into
    /// the presenter texture, then that texture is blitted over the window with
    /// `GL_LINEAR`. Bilinear is the documented filter: the 3D image is
    /// continuous shading with no readable pixel grid, so nearest would alias
    /// every edge and shimmer under motion, while the UI is drawn afterwards at
    /// native resolution and stays crisp either way.
    ///
    /// A no-op when the output already is the window: that identity arm is
    /// what keeps the 1.0 reference image byte-identical, and it is also why a
    /// supersampled frame (resolved to the window by the deferred composite)
    /// adds no second pass here.
    ///
    /// # Safety
    /// Requires the GL context documented at the top of the module.
    unsafe fn present_scaled(&mut self, output: (u32, u32)) {
        let window = (self.width.max(1) as u32, self.height.max(1) as u32);
        if !needs_present(window, output) {
            return;
        }
        let Some(present) = self.present_target.as_ref() else {
            return;
        };
        let (tw, th) = (output.0 as i32, output.1 as i32);
        let (ww, wh) = (window.0 as i32, window.1 as i32);
        // 1. Copy the rendered region out of the back buffer. Both framebuffer
        //    objects keep their default read/draw buffer (GL_BACK / attachment
        //    0), which the deferred frame's state restore leaves untouched.
        gl::glBindFramebuffer(GL_READ_FRAMEBUFFER, 0);
        gl::glBindFramebuffer(GL_DRAW_FRAMEBUFFER, present.framebuffer);
        gl::glBlitFramebuffer(
            0,
            0,
            tw,
            th,
            0,
            0,
            tw,
            th,
            gl::GL_COLOR_BUFFER_BIT,
            gl::GL_NEAREST,
        );
        // 2. Stretch it over the window.
        gl::glBindFramebuffer(GL_READ_FRAMEBUFFER, present.framebuffer);
        gl::glBindFramebuffer(GL_DRAW_FRAMEBUFFER, 0);
        gl::glBlitFramebuffer(
            0,
            0,
            tw,
            th,
            0,
            0,
            ww,
            wh,
            gl::GL_COLOR_BUFFER_BIT,
            gl::GL_LINEAR,
        );
        gl::glBindFramebuffer(gl::GL_FRAMEBUFFER, 0);
        // Later 2D passes draw in window pixels again.
        gl::glViewport(0, 0, ww, wh);
    }

    /// Enables temporal anti-aliasing on the deferred path.
    ///
    /// The pipeline restarts its jitter sequence and drops the history when
    /// the value changes, so a toggle resolves to the current image instead of
    /// ghosting; calling it with the current value is a no-op.
    ///
    /// Returns whether the request took effect. TAA only exists on the GPU
    /// deferred path, so enabling it while the forward path is active (or when
    /// the pipeline failed to create) is refused: the flag stays off instead
    /// of being stored as a toggle that does nothing.
    pub fn set_taa_enabled(&mut self, enabled: bool) -> bool {
        let effective = enabled && taa_available(self.use_gpu_deferred, self.gpu_deferred.is_some());
        self.taa = effective;
        if let Some(gpu) = self.gpu_deferred.as_ref() {
            gpu.set_taa_enabled(effective);
        }
        enabled == effective
    }

    /// Whether TAA can take effect on the current rendering path.
    pub fn taa_supported(&self) -> bool {
        taa_available(self.use_gpu_deferred, self.gpu_deferred.is_some())
    }

    /// Sets whether blended overlays join the HDR image before the TAA
    /// resolve.
    ///
    /// A change drops the TAA history exactly once: the history holds overlay
    /// colours from the other chain, so keeping it would ghost the old
    /// placement into the new one. Re-applying the current value (startup, an
    /// unrelated settings save) is a no-op. Returns whether the value changed.
    pub fn set_overlay_in_hdr(&mut self, enabled: bool) -> bool {
        let changed = self.overlay_policy.set(enabled);
        if !changed {
            return false;
        }
        if let Some(gpu) = self.gpu_deferred.as_ref() {
            gpu.reset_taa_history();
        }
        true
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

    /// Starts a frame.
    ///
    /// `sim_steps` is the number of fixed simulation steps that produced the
    /// state being presented (0 for a pure redraw). Time-driven visuals
    /// advance by it, never by the present itself, so they run at the same
    /// speed at any presentation rate.
    pub fn begin_frame(&mut self, sim_steps: u32) {
        // The frame clock the dynamic-draw history is validated against: the
        // history only reuses a layout remembered from the immediately
        // preceding frame.
        self.frame_index = self.frame_index.wrapping_add(1);
        self.dyn_actors.clear();
        self.dyn_actor_runs.clear();
        // Drop last frame's history entries before their source palettes are
        // rotated away, then advance the entity pose history.
        self.history_batch.begin();
        self.bone_history.begin(self.frame_index);
        self.dyn_textured.clear();
        // The deferred pipeline is the only consumer with temporal history:
        // it reprojects a pose change only from bind-pose vertices plus the
        // bone palette (`submits_bone_palette`). The forward path expects
        // CPU-deformed vertices and never gets a palette.
        self.dyn_textured.gpu_skinning = submits_bone_palette(
            self.use_gpu_deferred,
            self.use_gpu_skinning,
            self.taa,
        );
        self.dyn_emissive.clear();
        self.dyn_particles.clear();
        self.dyn_shadows.clear();
        self.draw_calls = 0;
        self.triangles = 0;

        // The water follows simulated time: advancing by the steps this frame
        // actually simulated keeps it in step with the mission at any refresh
        // rate. The clock is wrapped in f64 so hours of play cannot quantise
        // it away.
        advance_water_clock_steps(&mut self.elapsed, sim_steps);
        self.water.animate(self.elapsed as f32);

        // The TAA history weight is a per-second decay too: forward the time
        // this present covers, exactly like the water clock. Without it the
        // resolve keeps the 60 fps reference at every rate, so at 20 fps the
        // ghost time constant is three times too long and at 144 fps it is
        // 2.4 times too short.
        if self.use_gpu_deferred {
            if let Some(gpu) = self.gpu_deferred.as_ref() {
                gpu.set_taa_frame_time(taa_frame_seconds(sim_steps));
            }
        }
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
        // A public entry point must not hand non-finite values to GL: sanitise
        // the camera once and use only the finite copy below.
        let camera = sanitized_camera_view(camera);

        // The 3D viewport: window x render_scale. Above 1.0 the deferred
        // composite resolves the supersampled target down to the window, so
        // only a target below the window needs the presenter.
        let window_size = (self.width.max(1) as u32, self.height.max(1) as u32);
        let target = effective_target_size(window_size, self.render_scale);
        let presented = output_size(window_size, target);
        let presenter_ready = !needs_present(window_size, presented)
            // SAFETY: `render` runs under the GL context documented at the top
            // of the module.
            || unsafe { self.ensure_present_target(presented) };
        // A failed copy surface falls back to the whole window: the deferred
        // composite is told to draw at that size, so the frame covers the
        // window instead of a target-sized corner (see `present_output`).
        let output = present_output(window_size, target, presenter_ready);
        if let Some(gpu) = self.gpu_deferred.as_mut() {
            gpu.set_output_size(output.0, output.1);
        }

        // Keep the deferred pipeline in sync with the TAA setting. The setter
        // is idempotent and only drops history when the value actually
        // changes, so applying it every frame is cheap. The forward path has
        // no TAA consumer, so the flag is never forwarded there.
        if self.use_gpu_deferred {
            if let Some(gpu) = self.gpu_deferred.as_ref() {
                gpu.set_taa_enabled(self.taa);
            }
        }

        let p = env.params();
        let proj = Mat4::perspective(
            camera.fov_deg.to_radians(),
            self.aspect(),
            CAMERA_NEAR,
            CAMERA_FAR,
        );
        let view = Mat4::look_at(camera.pos, camera.look, Vec3::UP);

        // Refit the cascades from this frame's camera once, and only when the
        // GPU deferred path below is actually going to consume them: the
        // forward path renders with the legacy single shadow map and would
        // otherwise refit four cascades per frame that nothing reads.
        let shadow_cascades = if self.use_gpu_deferred {
            self.update_shadow_cascades(
                &view,
                camera.fov_deg,
                self.aspect(),
                CAMERA_NEAR,
                CAMERA_FAR,
                -p.sun_dir,
            )
        } else {
            Vec::new()
        };

        // District plan: culled, LOD-selected and streamed once per frame and
        // shared by the forward and deferred submissions below. It owns its
        // batches, so it holds no borrow of the renderer while they draw.
        let district_plan = {
            let district_camera = DistrictCamera::new(
                camera.pos,
                proj * view,
                camera.fov_deg.to_radians(),
                target.1 as f32,
            );
            let plan = self.district.plan(&district_camera);
            self.last_district_stats = plan.stats;
            plan
        };
        let district_textures = DistrictTextures {
            street: snow_tex,
            bank: bank_tex,
            realbank: realbank_tex,
        };

        // Optional GPU deferred path: the same opaque scene through the
        // G-buffer/lighting/post pipeline in `ow-render::gpu_deferred`.
        if self.use_gpu_deferred {
            unsafe {
                gl::glViewport(0, 0, target.0 as i32, target.1 as i32);
                gl::glClearColor(p.clear_color.x, p.clear_color.y, p.clear_color.z, 1.0);
                gl::glClear(gl::GL_COLOR_BUFFER_BIT | gl::GL_DEPTH_BUFFER_BIT);
                self.draw_sky(&proj, &view, env);
            }
            if let Some(gpu) = self.gpu_deferred.as_ref() {
                let (overlay_proj, temporal_overlays) = {
                    // The batch owns the list's allocation across frames; this
                    // frame starts cleared and only refills it.
                    let mut objects = self.object_batch.begin();
                    // Entity id of every submitted object, parallel to the
                    // batch: static geometry has none and stays camera-only.
                    self.history_entities.clear();
                    // Static groups: one object per resident run, so a batch
                    // streamed out stops drawing here too. With nothing
                    // streamed out this is exactly one object per group.
                    for (group, material) in [
                        (
                            StaticGroup::Street,
                            GpuMaterial {
                                albedo: snow_tex,
                                ..GpuMaterial::flat(STREET_ROUGHNESS, STREET_METALLIC)
                            },
                        ),
                        (
                            StaticGroup::Bank,
                            GpuMaterial {
                                albedo: bank_tex,
                                ..GpuMaterial::flat(BANK_ROUGHNESS, BANK_METALLIC)
                            },
                        ),
                        (
                            StaticGroup::RealBank,
                            GpuMaterial {
                                albedo: realbank_tex,
                                ..GpuMaterial::flat(REALBANK_ROUGHNESS, REALBANK_METALLIC)
                            },
                        ),
                        (
                            StaticGroup::Props,
                            GpuMaterial {
                                albedo: realbank_tex,
                                ..GpuMaterial::flat(PROPS_ROUGHNESS, PROPS_METALLIC)
                            },
                        ),
                    ] {
                        push_static_objects(
                            &mut objects,
                            &self.merged,
                            &self.stream,
                            group,
                            material,
                        );
                        self.history_entities.resize(objects.len(), None);
                    }
                    // The merged actor/vehicle buffer is split by the
                    // per-entity runs recorded while it was built: a run draws
                    // its own index slice with the entity's model and keeps
                    // that entity's history, while the remaining world-baked
                    // geometry (ambient props, the train, skid marks, ...)
                    // stays an identity-model draw per gap. A run's geometry
                    // is local space, so without its model it would not even
                    // be in the right place - the two always travel together.
                    let actor_material = GpuMaterial {
                        albedo: snow_tex,
                        ..GpuMaterial::flat(ACTOR_ROUGHNESS, ACTOR_METALLIC)
                    };
                    for_each_dyn_segment(
                        &self.dyn_actor_runs,
                        self.dyn_actors.indices.len(),
                        |run, start, count| {
                            let indices = &self.dyn_actors.indices
                                [start as usize..(start + count) as usize];
                            let object = GpuObject {
                                vertices: &self.dyn_actors.verts,
                                indices,
                                model: run.map_or(Mat4::IDENTITY, |run| run.model),
                                bones: None,
                                bone_count: 0,
                                material: actor_material,
                            };
                            match run {
                                Some(run) => {
                                    objects.push_tracked(run.entity_id, object);
                                    self.history_entities.push(Some(run.entity_id));
                                }
                                None => {
                                    objects.push(object);
                                    self.history_entities.push(None);
                                }
                            }
                        },
                    );
                    // Stable id per textured range: an entity id stamped by
                    // the actor's owner when there is one, the layout-derived
                    // id otherwise. A moving actor is reprojected from its own
                    // previous model while a recycled slot starts fresh.
                    let range_ids = self
                        .textured_history
                        .track(&self.dyn_textured, self.frame_index);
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
                            let id = range_ids.get(range_index).copied().unwrap_or_default();
                            // The current pose feeds next frame's previous-pose
                            // reprojection; only entity-stamped skinned ranges
                            // have both an identity and a palette.
                            if let (Some(entity), Some(palette)) = (skin.entity_id, bones) {
                                self.bone_history.record(entity, palette);
                            }
                            objects.push_tracked(id, GpuObject {
                                vertices: &self.dyn_textured.verts,
                                indices: &self.dyn_textured.indices[start..end],
                                model: skin.model,
                                material: gpu_material_for_textured_range(material),
                                bone_count: bones.map_or(0, |bones| bones.len() as u32),
                                bones,
                            });
                            self.history_entities.push(skin.entity_id);
                        }
                    }
                    // District props: the plan already culled, LOD-selected
                    // and streamed them. When the deferred pipeline can
                    // consume `InstancedMeshBatch`, each batch is one
                    // instanced G-buffer draw; otherwise every surviving
                    // instance stays a deferred object at its own transform.
                    let instancing = gpu.supports_instancing();
                    let mut instanced_slots: Vec<(usize, GpuMaterial)> = Vec::new();
                    let mut instanced_triangles = 0u32;
                    for batch in &district_plan.batches {
                        let Some(group) = self.district.prototype(batch.key.mesh_id) else {
                            continue;
                        };
                        let Some(level) = group.levels.get(batch.key.lod as usize) else {
                            continue;
                        };
                        let material = gpu_material_for_district(
                            DistrictMaterial::from_id(batch.key.material_id),
                            district_textures,
                        );
                        let submitted = instancing.then(|| {
                            let revision = self.district.revision;
                            submit_district_batch(
                                &mut self.district_batches,
                                &mut self.district_matrices,
                                revision,
                                batch,
                                &level.mesh.vertex_buffer.vertices,
                                &level.mesh.index_buffer.indices,
                            )
                        });
                        if let Some(Some(slot)) = submitted {
                            // The batch may hold fewer instances than the
                            // plan when hostile matrices were dropped.
                            instanced_triangles += level.mesh.triangle_count() as u32
                                * self.district_batches[slot].batch.instance_count();
                            instanced_slots.push((slot, material));
                        } else {
                            for instance in &batch.instances {
                                objects.push(GpuObject {
                                    vertices: &level.mesh.vertex_buffer.vertices,
                                    indices: &level.mesh.index_buffer.indices,
                                    model: instance.transform,
                                    bones: None,
                                    bone_count: 0,
                                    material,
                                });
                            }
                        }
                    }
                    // Expanded district instances are plain objects: no
                    // entity identity, no previous transform.
                    self.history_entities.resize(objects.len(), None);
                    let instanced: Vec<GpuInstancedObject<'_>> = instanced_slots
                        .iter()
                        .map(|(slot, material)| GpuInstancedObject {
                            batch: &self.district_batches[*slot].batch,
                            material: *material,
                        })
                        .collect();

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
                    // Forward overlays depth-test against this frame's G-buffer.
                    // Keep its exact projection even after a TAA reset or camera cut.
                    // The history list carries a previous pose only for the
                    // tracked dynamic draws; static objects stay camera-only.
                    {
                        let entries = self.history_batch.begin();
                        for (entry, entity) in
                            objects.as_history().iter().zip(self.history_entities.iter())
                        {
                            let previous_bones = previous_bone_palette(
                                &self.bone_history,
                                *entity,
                                entry.object.bone_count,
                            );
                            let history = GpuObjectHistory {
                                object: GpuObject {
                                    vertices: entry.object.vertices,
                                    indices: entry.object.indices,
                                    model: entry.object.model,
                                    material: entry.object.material,
                                    bones: entry.object.bones,
                                    bone_count: entry.object.bone_count,
                                },
                                previous_model: entry.previous_model,
                                previous_bones,
                            };
                            // SAFETY: `history` borrows this renderer's mesh
                            // and palette data, which outlive the frame. The
                            // entry is cleared by `HistoryBatch::begin` before
                            // any later frame can read it, and it is only
                            // handed back out with a lifetime shortened to the
                            // current frame borrow (`as_slice`). Neither
                            // `GpuObject` nor `GpuObjectHistory` has drop glue
                            // that could touch the references.
                            let entry: GpuObjectHistory<'static> =
                                unsafe { std::mem::transmute(history) };
                            entries.push(entry);
                        }
                    }
                    // With TAA on, the overlays join the HDR image before the
                    // resolve so they accumulate instead of crawling over a
                    // stabilised background; the post stack then runs in
                    // `finish_overlay_frame` below. Without TAA there is no
                    // history to join and the legacy chain keeps the exact
                    // pre-TAA-05 image.
                    let temporal_overlays =
                        overlays_join_hdr(self.taa, self.overlay_policy.in_hdr);
                    let projection = if temporal_overlays {
                        gpu.render_instanced_for_overlays_with_history_into_hdr(
                            self.history_batch.as_slice(),
                            &instanced,
                            &view,
                            &proj,
                            &lighting,
                            self.scene_bounds,
                        )
                    } else {
                        gpu.render_instanced_for_overlays_with_history(
                            self.history_batch.as_slice(),
                            &instanced,
                            &view,
                            &proj,
                            &lighting,
                            self.scene_bounds,
                        )
                    };
                    // One draw per object plus one per instanced batch, never
                    // one per instance.
                    self.draw_calls += objects.len() as u32 + instanced.len() as u32;
                    self.triangles += objects
                        .as_slice()
                        .iter()
                        .map(|object| object.indices.len() as u32 / 3)
                        .sum::<u32>()
                        + instanced_triangles;
                    (projection, temporal_overlays)
                };
                unsafe {
                    if temporal_overlays {
                        if let Some(gpu) = self.gpu_deferred.as_ref() {
                            gpu.bind_overlay_target();
                        }
                    }
                    self.pbr.bind();
                    // Overlay draws need the camera/light block even when the
                    // water (which uploads it itself) is empty.
                    self.upload_scene_uniforms(&overlay_proj, &view, env, camera.pos);
                    self.draw_ground_shadows(&overlay_proj, &view);
                    self.draw_overlays(&overlay_proj, &view, env, camera.pos);
                    gl::glDepthMask(1);
                    GlProgram::unbind();
                }
                if temporal_overlays {
                    if let Some(gpu) = self.gpu_deferred.as_ref() {
                        gpu.finish_overlay_frame(&view, &proj);
                    }
                }
                // Everything 3D (scene, overlays and their post stack) is now
                // in the output-sized corner of the back buffer; stretch it
                // before the 2D pass draws at native resolution.
                unsafe { self.present_scaled(output) };
                return;
            }
        }

        // The forward path draws straight into the window-sized default
        // framebuffer and has no composite that could resolve a supersampled
        // target, so its viewport is the presented size: the old cap, exactly
        // (and `set_render_scale` refuses > 1.0 here, so `output` is never
        // larger than the window on this path).
        let target = output;

        unsafe {
            gl::glViewport(0, 0, target.0 as i32, target.1 as i32);
            gl::glClearColor(p.clear_color.x, p.clear_color.y, p.clear_color.z, 1.0);
            gl::glClear(gl::GL_COLOR_BUFFER_BIT | gl::GL_DEPTH_BUFFER_BIT);

            // ---- Sky dome ----
            self.draw_sky(&proj, &view, env);

            // ---- PBR ----
            self.pbr.bind();
            self.upload_scene_uniforms(&proj, &view, env, camera.pos);
            // Static groups have no material maps: state is set explicitly
            // instead of relying on the previous frame's tail reset.
            apply_forward_map_flags(&self.pbr, ForwardMapFlags::new(true, false, false));
            self.pbr.set_uniform_1i("u_albedo_map", 0);
            self.pbr.set_uniform_4f("u_base_color", 1.0, 1.0, 1.0, 1.0);
            self.pbr.set_uniform_1f("u_alpha", 1.0);
            self.pbr.set_uniform_3f("u_emissive", 0.0, 0.0, 0.0);

            // Street (snow suite)
            self.pbr.set_uniform_1f("u_metallic", STREET_METALLIC);
            self.pbr.set_uniform_1f("u_roughness", STREET_ROUGHNESS);
            bind_texture(snow_tex);
            draw_static_group(
                &self.merged,
                &self.stream,
                StaticGroup::Street,
                &mut self.draw_calls,
                &mut self.triangles,
            );

            // Bank interior / props (vault suite)
            self.pbr.set_uniform_1f("u_metallic", BANK_METALLIC);
            self.pbr.set_uniform_1f("u_roughness", BANK_ROUGHNESS);
            bind_texture(bank_tex);
            draw_static_group(
                &self.merged,
                &self.stream,
                StaticGroup::Bank,
                &mut self.draw_calls,
                &mut self.triangles,
            );

            // Real GTA V cash depot (own atlas)
            self.pbr.set_uniform_1f("u_metallic", REALBANK_METALLIC);
            self.pbr.set_uniform_1f("u_roughness", REALBANK_ROUGHNESS);
            bind_texture(realbank_tex);
            draw_static_group(
                &self.merged,
                &self.stream,
                StaticGroup::RealBank,
                &mut self.draw_calls,
                &mut self.triangles,
            );

            if !self.merged.props.is_empty() {
                self.pbr.set_uniform_1f("u_metallic", PROPS_METALLIC);
                self.pbr.set_uniform_1f("u_roughness", PROPS_ROUGHNESS);
                draw_static_group(
                    &self.merged,
                    &self.stream,
                    StaticGroup::Props,
                    &mut self.draw_calls,
                    &mut self.triangles,
                );
            }

            // ---- District (streamed props, LOD-selected and instanced) ----
            self.draw_district(&district_plan, &proj, &view, env, camera.pos, district_textures);

            // ---- Ground contact shadows (blended, no depth write) ----
            self.draw_ground_shadows(&proj, &view);

            // ---- Actors (characters, vehicles) ----
            self.pbr.bind();
            self.pbr.set_uniform_mat4("u_model", &Mat4::IDENTITY);
            apply_forward_map_flags(&self.pbr, ForwardMapFlags::new(true, false, false));
            self.pbr.set_uniform_1i("u_albedo_map", 0);
            self.pbr.set_uniform_4f("u_base_color", 1.0, 1.0, 1.0, 1.0);
            self.pbr.set_uniform_1f("u_metallic", ACTOR_METALLIC);
            self.pbr.set_uniform_1f("u_roughness", ACTOR_ROUGHNESS);
            bind_texture(snow_tex);
            if !self.dyn_actors.indices.is_empty() {
                // Same runs as the deferred path: each entity draws its slice
                // under its own model, the gaps stay identity.
                for_each_dyn_segment(
                    &self.dyn_actor_runs,
                    self.dyn_actors.indices.len(),
                    |run, start, count| {
                        let indices = &self.dyn_actors.indices
                            [start as usize..(start + count) as usize];
                        self.pbr.set_uniform_mat4(
                            "u_model",
                            &run.map_or(Mat4::IDENTITY, |run| run.model),
                        );
                        draw_mesh(&self.dyn_actors.verts, indices);
                        self.draw_calls += 1;
                        self.triangles += count / 3;
                    },
                );
                self.pbr.set_uniform_mat4("u_model", &Mat4::IDENTITY);
            }
            if !self.dyn_textured.indices.is_empty() {
                draw_textured(&self.dyn_textured, &self.pbr);
                self.draw_calls += self.dyn_textured.ranges.len().max(1) as u32;
                self.triangles += self.dyn_textured.indices.len() as u32 / 3;
            }

            // ---- Blended overlays: water, emissive, particles ----
            self.draw_overlays(&proj, &view, env, camera.pos);

            gl::glDepthMask(1);
            GlProgram::unbind();
            // The forward path has no deferred targets, but its 3D viewport is
            // scaled too; stretch it before the 2D pass.
            self.present_scaled(target);
        }
    }

    /// Uploads the per-frame scene uniforms shared by every PBR pass.
    ///
    /// The deferred path never uploads these for its overlay passes, so they
    /// would otherwise be the GL defaults (or last frame's camera) when the
    /// water is empty and does not upload them itself.
    fn upload_scene_uniforms(&self, proj: &Mat4, view: &Mat4, env: Env, camera_pos: Vec3) {
        upload_scene_uniforms(&self.pbr, proj, view, env, camera_pos);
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
        // SAFETY: requires the GL context documented at the top of the module.
        unsafe { reset_program_material(&self.pbr) };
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
        apply_forward_map_flags(&self.pbr, ForwardMapFlags::new(false, false, false));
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
        apply_forward_map_flags(&self.pbr, ForwardMapFlags::new(false, false, false));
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

    /// Draws the blended overlay passes in [`OVERLAY_ORDER`].
    ///
    /// # Safety
    /// Requires the GL context documented at the top of the module.
    unsafe fn draw_overlays(&mut self, proj: &Mat4, view: &Mat4, env: Env, camera_pos: Vec3) {
        for pass in OVERLAY_ORDER {
            match pass {
                OverlayPass::Water => self.draw_water(proj, view, env, camera_pos),
                OverlayPass::Emissive => self.draw_emissive(),
                OverlayPass::Particles => self.draw_particles(),
            }
        }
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

        apply_forward_map_flags(&self.pbr, ForwardMapFlags::new(false, true, false));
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
        self.pbr.set_uniform_1i("u_normal_map", 1);
        bind_texture_unit(1, self.water_normal_tex);

        // The batch owns the water's GPU buffers across frames: the first
        // draw creates them and every later one only updates them in place.
        // If creation failed (no context or out of memory), keep the legacy
        // client-array draw so the river still renders exactly as before.
        if self.water_batch.submit(&self.water.verts, &self.water.indices) {
            self.water_batch.draw();
        } else {
            draw_mesh(&self.water.verts, &self.water.indices);
        }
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

    /// Soft ground-contact blobs under the actors and vehicles.
    ///
    /// One blended quad per grounded body, transformed into place by
    /// [`ground_shadow_matrix`] in [`Renderer::build_ground_shadows`] and baked
    /// into a single buffer. That buffer is drawn once per kind present (at most
    /// two calls) because the shader's mode is a uniform, not a vertex
    /// attribute — see [`ShadowRange`] for why the kind cannot travel per vertex
    /// in this crate.
    ///
    /// # Safety
    /// Requires the GL context documented at the top of the module.
    unsafe fn draw_ground_shadows(&mut self, proj: &Mat4, view: &Mat4) {
        if self.dyn_shadows.indices.is_empty() {
            // Nothing to draw. Both callers bind the PBR program before this
            // pass, so returning early cannot leave the shadow program bound.
            return;
        }
        // On the named path every name and value below comes from the plan for
        // the source `self.shadow` was compiled from. A literal there resolves
        // to location -1 on the derived source and writes nothing, silently —
        // and the plan is what the upload pin records, so a wrong value at this
        // call site is catchable without a GL context. The derived program does
        // not use the plan: its values are the std140 bytes packed below.
        let plan = ground_shadow_uploads(self.shadow_source, proj, view);
        self.shadow.bind();
        // Two upload paths, one per source kind. The Rust constant's uniforms
        // are plain and written by name; the HLSL-derived program's are std140
        // block members with no `glUniform*` location at all, so they are
        // written into the buffers bound at construction instead.
        if let Some(blocks) = &self.shadow_blocks {
            if let Err(e) =
                blocks
                    .frame
                    .upload(&ground_shadow_frame_bytes(&Mat4::IDENTITY, view, proj))
            {
                eprintln!("[RENDER] ground-shadow frame block upload failed: {e}");
            }
        } else {
            for upload in plan.setup {
                upload.apply(&self.shadow);
            }
        }
        gl::glEnable(gl::GL_BLEND);
        gl::glBlendFunc(gl::GL_SRC_ALPHA, gl::GL_ONE_MINUS_SRC_ALPHA);
        gl::glDepthMask(0);
        if self.shadow_blocks.is_none() {
            plan.model.apply(&self.shadow);
        }
        // One call per kind, each with its own `u_shadow_type`. Copying the
        // range by value keeps the borrow of `self.shadow_ranges` out of the
        // counters below; there are at most two, and `ShadowRange` is `Copy`.
        for i in 0..self.shadow_ranges.len() {
            let (mode, first, last) = shadow_draw_params(self.shadow_ranges[i]);
            match &self.shadow_blocks {
                Some(blocks) => {
                    if let Err(e) = blocks
                        .params
                        .upload(&ground_shadow_params_bytes(GROUND_SHADOW_INTENSITY, mode))
                    {
                        eprintln!("[RENDER] ground-shadow params block upload failed: {e}");
                    }
                }
                None => ShadowUpload::Int(plan.kind, mode).apply(&self.shadow),
            }
            draw_mesh(&self.dyn_shadows.verts, &self.dyn_shadows.indices[first..last]);
            self.draw_calls += 1;
            self.triangles += (last - first) as u32 / 3;
        }
        gl::glDepthMask(1);
        gl::glDisable(gl::GL_BLEND);
        // Leave the PBR program bound: the overlay passes bind it themselves,
        // but a frame with no water, no emissive and no particles would
        // otherwise end on the shadow program and rely on the final `unbind`.
        self.pbr.bind();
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
        // Two upload paths, one per source kind, exactly as the ground-shadow
        // pass: the Rust constant's uniforms are plain and written by name,
        // the HLSL-derived program's are std140 block members with no
        // `glUniform*` location at all, so they are written into the buffers
        // bound at construction instead.
        match &self.sky_blocks {
            Some(blocks) => {
                if let Err(e) = blocks.upload(
                    &view_no_trans,
                    proj,
                    p.sun_dir,
                    p.sun_color,
                    env as i32,
                ) {
                    eprintln!("[RENDER] sky block upload failed: {e}");
                }
            }
            None => {
                let uniforms = sky_upload_uniforms(self.sky_source);
                self.sky.set_uniform_mat4(uniforms.view_no_trans, &view_no_trans);
                self.sky.set_uniform_mat4(uniforms.proj, proj);
                self.sky.set_uniform_vec3(uniforms.sun_dir, p.sun_dir);
                self.sky.set_uniform_vec3(uniforms.sun_color, p.sun_color);
                self.sky.set_uniform_1i(uniforms.env_mode, env as i32);
            }
        }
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
        push_snow_quads(&mut self.dyn_particles, flakes, cam_right, cam_up);
    }

    /// Fills this frame's ground-contact blobs; returns how many were written.
    ///
    /// The frame driver gathers one [`ShadowCaster`] per body it knows about
    /// (see `App::collect_shadow_casters`) and this pass decides which of them
    /// are drawn. Both output buffers are cleared here, so an empty result skips
    /// the draw entirely: a level with nobody on the ground submits no shadow
    /// call at all, and the ranges always describe the buffer they came with.
    pub fn build_ground_shadows(&mut self, casters: &[ShadowCaster]) -> usize {
        push_ground_shadow_quads(&mut self.dyn_shadows, &mut self.shadow_ranges, casters)
    }

    /// Merges a join's replicated world into this frame's dynamic actor batch.
    ///
    /// Returns how many entities were drawn. Presentation only: nothing here
    /// touches the local simulation, so a remote body is never controllable.
    ///
    /// Each body is emitted in local space with its own run, keyed by
    /// [`NetplayEntity::id`] and placed by the entity's model, so a remote body
    /// is reprojected from its own previous transform instead of a camera-only
    /// vector.
    pub fn build_remote_entities(&mut self, entities: &[NetplayEntity]) -> usize {
        push_remote_entity_runs(&mut self.dyn_actors, &mut self.dyn_actor_runs, entities)
    }


    /// Screen-space flash / vignette drawn after the 3D pass.
    pub fn draw_screen_flash(&self, alpha: f32, color: [f32; 4]) {
        let Some(color) = screen_flash_color(alpha, color) else {
            return;
        };
        unsafe {
            gl::glDisable(gl::GL_DEPTH_TEST);
            gl::glEnable(gl::GL_BLEND);
            gl::glBlendFunc(gl::GL_SRC_ALPHA, gl::GL_ONE_MINUS_SRC_ALPHA);
            begin_2d(self.width as f32, self.height as f32);
            gl::glColor4f(color[0], color[1], color[2], color[3]);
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

/// Deletes one GL texture handle through `delete`, then clears it.
///
/// Split out from [`Renderer::release_gl_resources`] so the teardown contract
/// can be driven by a recorder in unit tests without a GL context. A zero
/// handle is a no-op, which makes the teardown idempotent.
fn release_texture(id: &mut u32, delete: &mut impl FnMut(u32)) {
    if *id != 0 {
        delete(*id);
        *id = 0;
    }
}

impl Drop for Renderer {
    fn drop(&mut self) {
        // Fallback for owners that never call `release_gl_resources`
        // explicitly. This is only safe because `App` keeps the window (the
        // GL context owner) alive until after its GL owners are dropped; see
        // the field-order invariant documented on `App`.
        self.release_gl_resources();
    }
}

// ---------------------------------------------------------------------------
// District submission
// ---------------------------------------------------------------------------

/// First attribute location of [`InstancedMeshBatch`]'s per-instance matrix
/// columns.
const INSTANCE_ATTRIBUTE_BASE: u32 = ow_render::gpu_mesh::INSTANCE_ATTRIBUTE_BASE;

/// Uniform sink shared by the forward PBR programs.
///
/// Both arms accept the same named uploads; the HLSL-derived arm redirects them
/// into its std140 block state instead of `glUniform*` (a block member has no
/// location at all). Generic pass helpers take this trait so one code path
/// serves both arms.
trait PbrUniformSink {
    fn set_uniform_1f(&self, name: &str, value: f32);
    fn set_uniform_1i(&self, name: &str, value: i32);
    fn set_uniform_2f(&self, name: &str, x: f32, y: f32);
    fn set_uniform_3f(&self, name: &str, x: f32, y: f32, z: f32);
    fn set_uniform_vec3(&self, name: &str, value: Vec3) {
        self.set_uniform_3f(name, value.x, value.y, value.z);
    }
    fn set_uniform_4f(&self, name: &str, x: f32, y: f32, z: f32, w: f32);
    fn set_uniform_mat4(&self, name: &str, value: &Mat4);
    /// Samplers stay loose uniforms on both arms, under different names.
    fn set_sampler(&self, sampler: PbrSampler, unit: i32);
    /// Uploads pending block state; a no-op on the named-uniform arm.
    fn flush(&self) {}
}

impl PbrUniformSink for GlProgram {
    fn set_uniform_1f(&self, name: &str, value: f32) {
        GlProgram::set_uniform_1f(self, name, value);
    }
    fn set_uniform_1i(&self, name: &str, value: i32) {
        GlProgram::set_uniform_1i(self, name, value);
    }
    fn set_uniform_2f(&self, name: &str, x: f32, y: f32) {
        GlProgram::set_uniform_2f(self, name, x, y);
    }
    fn set_uniform_3f(&self, name: &str, x: f32, y: f32, z: f32) {
        GlProgram::set_uniform_3f(self, name, x, y, z);
    }
    fn set_uniform_vec3(&self, name: &str, value: Vec3) {
        GlProgram::set_uniform_vec3(self, name, value);
    }
    fn set_uniform_4f(&self, name: &str, x: f32, y: f32, z: f32, w: f32) {
        GlProgram::set_uniform_4f(self, name, x, y, z, w);
    }
    fn set_uniform_mat4(&self, name: &str, value: &Mat4) {
        GlProgram::set_uniform_mat4(self, name, value);
    }
    fn set_sampler(&self, sampler: PbrSampler, unit: i32) {
        self.set_uniform_1i(
            pbr_sampler_name(shader::ShaderSourceKind::RustConstant, sampler),
            unit,
        );
    }
}

/// Both uniform blocks of the HLSL-derived instanced district PBR program.
struct DistrictPbrBlocks {
    fragment: UniformBlock,
    vertex: UniformBlock,
}

impl DistrictPbrBlocks {
    /// Binds both blocks of the linked program.
    ///
    /// # Safety
    /// Requires a current OpenGL context with `program` linked.
    unsafe fn new(program: &GlProgram) -> Result<Self, String> {
        let fragment = UniformBlock::new(program, &shader::PBR_FRAGMENT_BLOCK)?;
        let vertex = UniformBlock::new(program, &shader::PBR_INSTANCED_VERTEX_BLOCK)?;
        Ok(Self { fragment, vertex })
    }

    /// Uploads one draw's fragment and vertex state.
    ///
    /// # Safety
    /// Requires a current OpenGL context.
    unsafe fn upload(
        &self,
        fragment: &PbrFragmentParams,
        vertex: &PbrInstancedVertexParams,
    ) -> Result<(), String> {
        self.fragment.upload(&pbr_fragment_bytes(fragment))?;
        self.vertex.upload(&pbr_instanced_vertex_bytes(vertex))
    }
}

/// CPU mirror of the derived arm's uniform state.
#[derive(Default)]
struct DistrictPbrState {
    fragment: PbrFragmentParams,
    vertex: PbrInstancedVertexParams,
    dirty: bool,
}

/// The instanced district forward-PBR program with its upload state.
///
/// On the Rust arm this is a thin wrapper over [`GlProgram`] and every setter
/// forwards to `glUniform*`. On the derived arm the setters write this struct's
/// std140 mirror instead, and [`PbrUniformSink::flush`] uploads it before each
/// draw - the program reads its uniforms from the blocks, so a named upload
/// would silently write nothing.
struct DistrictPbr {
    program: GlProgram,
    source: shader::ShaderSourceKind,
    blocks: Option<DistrictPbrBlocks>,
    state: RefCell<DistrictPbrState>,
}

impl DistrictPbr {
    fn new(
        program: GlProgram,
        source: shader::ShaderSourceKind,
        blocks: Option<DistrictPbrBlocks>,
    ) -> Self {
        Self {
            program,
            source,
            blocks,
            state: RefCell::new(DistrictPbrState::default()),
        }
    }

    fn bind(&self) {
        self.program.bind();
    }

    /// The block mirror, only when the derived arm owns the upload.
    fn derived(&self) -> Option<std::cell::RefMut<'_, DistrictPbrState>> {
        self.blocks.as_ref()?;
        Some(self.state.borrow_mut())
    }
}

/// A name the derived arm's block table does not hold: a wiring bug.
///
/// Debug builds fail hard (the GPU oracle exercises every name the pass emits);
/// release builds keep rendering and say so once per upload instead of
/// panicking in the game.
fn unexpected_pbr_member(name: &str) {
    debug_assert!(false, "`{name}` is not a member of the PBR HLSL blocks");
    eprintln!("[RENDER] the HLSL PBR arm has no block member for `{name}`; upload dropped");
}

impl PbrUniformSink for DistrictPbr {
    fn set_uniform_1f(&self, name: &str, value: f32) {
        let Some(mut state) = self.derived() else {
            return GlProgram::set_uniform_1f(&self.program, name, value);
        };
        state.dirty = true;
        match name {
            "u_metallic" => state.fragment.metallic = value,
            "u_roughness" => state.fragment.roughness = value,
            "u_alpha" => state.fragment.alpha = value,
            "u_wrinkle_strength" => state.fragment.wrinkle_strength = value,
            "u_sun_intensity" => state.fragment.sun_intensity = value,
            "u_fog_density" => state.fragment.fog_density = value,
            other => unexpected_pbr_member(other),
        }
    }

    fn set_uniform_1i(&self, name: &str, value: i32) {
        let Some(mut state) = self.derived() else {
            return GlProgram::set_uniform_1i(&self.program, name, value);
        };
        state.dirty = true;
        match name {
            "u_has_texture" => state.fragment.has_texture = value,
            "u_has_normal_map" => state.fragment.has_normal_map = value,
            "u_has_specular_map" => state.fragment.has_specular_map = value,
            "u_has_detail" => state.fragment.has_detail = value,
            "u_has_wrinkle" => state.fragment.has_wrinkle = value,
            "u_env_mode" => state.fragment.env_mode = value,
            "u_num_point_lights" => state.fragment.num_point_lights = value,
            other => unexpected_pbr_member(other),
        }
    }

    fn set_uniform_2f(&self, name: &str, x: f32, y: f32) {
        let Some(mut state) = self.derived() else {
            return GlProgram::set_uniform_2f(&self.program, name, x, y);
        };
        state.dirty = true;
        match name {
            "u_detail_scale" => state.fragment.detail_scale = [x, y],
            other => unexpected_pbr_member(other),
        }
    }

    fn set_uniform_3f(&self, name: &str, x: f32, y: f32, z: f32) {
        let Some(mut state) = self.derived() else {
            return GlProgram::set_uniform_3f(&self.program, name, x, y, z);
        };
        state.dirty = true;
        match name {
            "u_sun_dir" => state.fragment.sun_dir = [x, y, z],
            "u_sun_color" => state.fragment.sun_color = [x, y, z],
            "u_ambient_sky" => state.fragment.ambient_sky = [x, y, z],
            "u_ambient_ground" => state.fragment.ambient_ground = [x, y, z],
            "u_emissive" => state.fragment.emissive = [x, y, z],
            "u_fog_color" => state.fragment.fog_color = [x, y, z],
            other => unexpected_pbr_member(other),
        }
    }

    fn set_uniform_vec3(&self, name: &str, value: Vec3) {
        let Some(mut state) = self.derived() else {
            return GlProgram::set_uniform_vec3(&self.program, name, value);
        };
        state.dirty = true;
        match name {
            "u_sun_dir" => state.fragment.sun_dir = [value.x, value.y, value.z],
            "u_sun_color" => state.fragment.sun_color = [value.x, value.y, value.z],
            "u_cam_pos" => state.vertex.cam_pos = [value.x, value.y, value.z],
            other => unexpected_pbr_member(other),
        }
    }

    fn set_uniform_4f(&self, name: &str, x: f32, y: f32, z: f32, w: f32) {
        let Some(mut state) = self.derived() else {
            return GlProgram::set_uniform_4f(&self.program, name, x, y, z, w);
        };
        state.dirty = true;
        match name {
            "u_base_color" => state.fragment.base_color = [x, y, z, w],
            other => unexpected_pbr_member(other),
        }
    }

    fn set_uniform_mat4(&self, name: &str, value: &Mat4) {
        let Some(mut state) = self.derived() else {
            return GlProgram::set_uniform_mat4(&self.program, name, value);
        };
        state.dirty = true;
        match name {
            "u_model" => state.vertex.model = *value,
            "u_view" => state.vertex.view = *value,
            "u_proj" => state.vertex.proj = *value,
            other => unexpected_pbr_member(other),
        }
    }

    fn set_sampler(&self, sampler: PbrSampler, unit: i32) {
        self.program
            .set_uniform_1i(pbr_sampler_name(self.source, sampler), unit);
    }

    fn flush(&self) {
        let Some(blocks) = self.blocks.as_ref() else {
            return;
        };
        let mut state = self.state.borrow_mut();
        if !state.dirty {
            return;
        }
        // SAFETY: the renderer holds the GL context documented at the top of
        // the module, and the blocks belong to it.
        if let Err(error) = unsafe { blocks.upload(&state.fragment, &state.vertex) } {
            eprintln!("[RENDER] district PBR block upload failed: {error}");
        }
        state.dirty = false;
    }
}

/// Compiles the instanced district PBR program for the driver.
///
/// The instanced draw needs a vertex shader that consumes the per-instance
/// model columns [`InstancedMeshBatch`] uploads at attribute locations
/// `INSTANCE_ATTRIBUTE_BASE..+3`; the shipped forward shader does not. On the
/// Rust arm the variant is derived from [`PBR_VERTEX_SHADER`] by anchor, never
/// copied, so a shader edit cannot leave a stale duplicate behind. Any failure -
/// no derivable source, a driver below the instancing floor (3.3, where
/// `glVertexAttribDivisor` is core), or a compile error - returns `None` and
/// the district falls back to expanded draws, which render the same image with
/// one draw per batch instead of one per instance.
fn instanced_pbr_program(driver_version: &str) -> Option<DistrictPbr> {
    let (major, minor) = shader::parse_gl_version(driver_version)?;
    if (major, minor) < (3, 3) {
        return None;
    }
    let kind = shader::select_pbr_instanced_program(driver_version);
    match district_pbr_program(kind) {
        Ok(program) => Some(program),
        Err(error) => {
            eprintln!("[RENDER] instanced district shader unavailable: {error}");
            None
        }
    }
}

/// Builds one instanced district PBR arm.
///
/// The Rust arm compiles the anchor-assembled vertex variant against the Rust
/// fragment constant; the derived arm compiles the checked-in golden pair and
/// binds its two std140 blocks.
fn district_pbr_program(kind: shader::ShaderSourceKind) -> Result<DistrictPbr, String> {
    let (vertex_source, fragment_source) = shader::pbr_instanced_sources_for(kind);
    let vertex = match kind {
        shader::ShaderSourceKind::RustConstant => instanced_pbr_vertex_source(vertex_source)
            .ok_or_else(|| "the instanced vertex anchors are missing".to_string())?,
        shader::ShaderSourceKind::HlslDerived => vertex_source.to_string(),
    };
    let program = GlProgram::from_source_with_attribs(
        &vertex,
        fragment_source,
        &[
            (0, "in_position"),
            (1, "in_normal"),
            (2, "in_color"),
            (3, "in_uv0"),
            (4, "in_tangent"),
            (5, "in_bitangent"),
        ],
    )?;
    let blocks = match kind {
        shader::ShaderSourceKind::HlslDerived => {
            // SAFETY: the GL context is current (the program above just
            // compiled on it) and `program` is linked.
            Some(unsafe { DistrictPbrBlocks::new(&program)? })
        }
        shader::ShaderSourceKind::RustConstant => None,
    };
    Ok(DistrictPbr::new(program, kind, blocks))
}

/// Derives the instanced forward-PBR vertex shader from `base`.
///
/// Three anchors must be present and are replaced by name: the `u_model`
/// declaration (adds the four instance columns), the world-position multiply
/// and the normal matrix. Returns `None` when any anchor is missing, which
/// keeps the caller on the non-instanced path: a shader that silently kept
/// `u_model` alone would draw every instance on top of the first one.
fn instanced_pbr_vertex_source(base: &str) -> Option<String> {
    const MODEL_DECL: &str = "uniform mat4 u_model;";
    const WORLD_POS: &str = "vec4 world_pos = u_model * vec4(in_position, 1.0);";
    const NORMAL_MATRIX: &str = "mat3 normal_matrix = mat3(u_model);";
    if !base.contains(MODEL_DECL) || !base.contains(WORLD_POS) || !base.contains(NORMAL_MATRIX) {
        return None;
    }
    let declarations = format!(
        "{MODEL_DECL}\n\
         layout(location = {0}) in vec4 in_instance_col0;\n\
         layout(location = {1}) in vec4 in_instance_col1;\n\
         layout(location = {2}) in vec4 in_instance_col2;\n\
         layout(location = {3}) in vec4 in_instance_col3;",
        INSTANCE_ATTRIBUTE_BASE,
        INSTANCE_ATTRIBUTE_BASE + 1,
        INSTANCE_ATTRIBUTE_BASE + 2,
        INSTANCE_ATTRIBUTE_BASE + 3,
    );
    let world_pos = "mat4 instance_model = mat4(in_instance_col0, in_instance_col1, \
                     in_instance_col2, in_instance_col3);\n    \
                     vec4 world_pos = u_model * instance_model * vec4(in_position, 1.0);";
    let normal_matrix = "mat3 normal_matrix = mat3(u_model * instance_model);";
    Some(
        base.replace(MODEL_DECL, &declarations)
            .replace(WORLD_POS, world_pos)
            .replace(NORMAL_MATRIX, normal_matrix),
    )
}

/// Writes the material state of one district batch on `program`.
///
/// Every `u_has_*` flag the forward shader declares is written, so a batch
/// never inherits the previous one's maps - the same rule the static groups
/// follow.
///
/// # Safety
/// Requires the GL context documented at the top of the module and the linked
/// forward PBR program.
unsafe fn set_district_material(
    program: &impl PbrUniformSink,
    texture: u32,
    metallic: f32,
    roughness: f32,
) {
    apply_forward_map_flags(program, ForwardMapFlags::new(true, false, false));
    program.set_sampler(PbrSampler::Albedo, 0);
    program.set_uniform_4f("u_base_color", 1.0, 1.0, 1.0, 1.0);
    program.set_uniform_1f("u_alpha", 1.0);
    program.set_uniform_3f("u_emissive", 0.0, 0.0, 0.0);
    program.set_uniform_1f("u_metallic", metallic);
    program.set_uniform_1f("u_roughness", roughness);
    bind_texture(texture);
}

/// G-buffer material for one district surface family.
fn gpu_material_for_district(
    material: DistrictMaterial,
    textures: DistrictTextures,
) -> GpuMaterial {
    let (albedo, metallic, roughness) = textures.surface(material);
    GpuMaterial {
        albedo,
        ..GpuMaterial::flat(roughness, metallic)
    }
}

/// Appends `mesh` transformed by `model` to `out`.
///
/// Positions go through the full matrix and normals/tangents/bitangents
/// through its linear part, so an expanded instance shades exactly like the
/// instanced draw.
fn append_transformed_mesh(out: &mut MeshBuf, mesh: &Mesh, model: &Mat4) {
    let base = out.verts.len() as u32;
    for vertex in &mesh.vertex_buffer.vertices {
        let mut placed = *vertex;
        placed.position = model.transform_point(vertex.position);
        placed.normal = crate::geom::transform_normal(model, vertex.normal);
        placed.tangent = crate::geom::transform_normal(model, vertex.tangent);
        placed.bitangent = crate::geom::transform_normal(model, vertex.bitangent);
        out.verts.push(placed);
    }
    out.indices
        .extend(mesh.index_buffer.indices.iter().map(|index| index + base));
}

// ---------------------------------------------------------------------------
// Replicated entities
// ---------------------------------------------------------------------------

/// One replicated entity as the scene draws it.
///
/// Kept separate from the pixels so a test can assert what a join would draw:
/// the replicated kind and model are carried verbatim, and the pose is the
/// replicated position/heading. Nothing in this type is wired to local input.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RemoteEntityDraw {
    pub id: u32,
    pub kind: EntityKind,
    pub model: u32,
    pub position: Vec3,
    pub heading: f32,
}

impl RemoteEntityDraw {
    /// Half-extents of the body before heading rotation.
    ///
    /// The kind decides the silhouette (a walker, a car, a crate) and the
    /// model id picks a deterministic size variant: the wire model is a
    /// numeric id, not a prologue asset name, so this keeps two models of one
    /// kind distinct instead of collapsing them.
    pub fn half_extents(self) -> Vec3 {
        let base = match self.kind {
            EntityKind::Player | EntityKind::Ped => Vec3::new(0.28, 0.90, 0.24),
            EntityKind::Vehicle => Vec3::new(1.05, 0.75, 2.30),
            EntityKind::Object => Vec3::new(0.45, 0.45, 0.45),
        };
        base * (1.0 + (self.model % 4) as f32 * 0.05)
    }

    /// Body colour: the kind sets the hue, the model a deterministic variant.
    pub fn color(self) -> Vec4 {
        let variant = (self.model % 4) as f32 * 0.04;
        match self.kind {
            EntityKind::Player => Vec4::new(0.28 + variant, 0.56, 0.92, 1.0),
            EntityKind::Ped => Vec4::new(0.86, 0.66 + variant, 0.32, 1.0),
            EntityKind::Vehicle => Vec4::new(0.68 + variant, 0.70, 0.74, 1.0),
            EntityKind::Object => Vec4::new(0.56, 0.44 + variant, 0.76, 1.0),
        }
    }

    /// Centre of the body.
    ///
    /// The replicated position is the feet/contact point, like an actor's, so
    /// the box sits half a body above it rather than sinking into the ground.
    pub fn center(self) -> Vec3 {
        self.position + Vec3::new(0.0, self.half_extents().y, 0.0)
    }

    /// World transform carrying the replicated position and heading.
    pub fn transform(self) -> Mat4 {
        crate::geom::trs(self.center(), self.heading, Vec3::ONE)
    }
}

/// Converts a replicated world into its draw list.
///
/// A pose the GPU cannot take (non-finite position or heading) is dropped here,
/// the same way the shadow pass rejects a poisoned caster: the wire guarantees
/// finite state, but `NetplayEntity` has public fields and a caller can hand in
/// anything.
pub fn remote_entity_draws(entities: &[NetplayEntity]) -> Vec<RemoteEntityDraw> {
    entities
        .iter()
        .filter(|entity| {
            entity.position.x.is_finite()
                && entity.position.y.is_finite()
                && entity.position.z.is_finite()
                && entity.yaw.is_finite()
        })
        .map(|entity| RemoteEntityDraw {
            id: entity.id,
            kind: entity.kind,
            model: entity.model,
            position: entity.position,
            heading: entity.yaw,
        })
        .collect()
}

/// Appends one body per replicated entity to `out`; returns how many.
pub fn push_remote_entities(out: &mut MeshBuf, entities: &[NetplayEntity]) -> usize {
    let draws = remote_entity_draws(entities);
    for draw in &draws {
        let rot = Quat::from_axis_angle(Vec3::UP, draw.heading);
        out.oriented_box(draw.center(), draw.half_extents(), rot, draw.color(), 1.0);
    }
    draws.len()
}

/// Appends one local-space body per replicated entity and records its
/// per-entity run; returns how many.
///
/// Each body is the same box [`push_remote_entities`] bakes, but emitted at the
/// origin and placed by [`RemoteEntityDraw::transform`], so the run carries the
/// entity's model and the render history can follow it across the join.
pub fn push_remote_entity_runs(
    out: &mut MeshBuf,
    runs: &mut Vec<ActorRun>,
    entities: &[NetplayEntity],
) -> usize {
    let draws = remote_entity_draws(entities);
    for draw in &draws {
        let index_start = out.indices.len() as u32;
        out.oriented_box(
            Vec3::ZERO,
            draw.half_extents(),
            Quat::IDENTITY,
            draw.color(),
            1.0,
        );
        let index_count = out.indices.len() as u32 - index_start;
        if index_count > 0 {
            runs.push(ActorRun {
                entity_id: remote_entity_id(draw.id),
                index_start,
                index_count,
                model: draw.transform(),
            });
        }
    }
    draws.len()
}

/// Appends one ground-contact caster per replicated body; returns how many.
///
/// The shadow pass only has walker and wheeled modes, so objects use the
/// chassis blob: a crate is closer to a box on the ground than to two feet.
pub fn push_remote_shadow_casters(
    out: &mut Vec<ShadowCaster>,
    entities: &[NetplayEntity],
) -> usize {
    for entity in entities {
        let kind = match entity.kind {
            EntityKind::Player | EntityKind::Ped => ShadowKind::Character,
            EntityKind::Vehicle | EntityKind::Object => ShadowKind::Vehicle,
        };
        let grounded = match kind {
            ShadowKind::Vehicle => vehicle_is_grounded(entity.position, entity.velocity),
            ShadowKind::Character => actor_is_grounded(entity.position, entity.velocity),
        };
        out.push(ShadowCaster {
            pos: entity.position,
            yaw: entity.yaw,
            scale: kind.footprint(),
            kind,
            grounded,
        });
    }
    entities.len()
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

/// Finite, in-range replacement for a hostile camera view.
///
/// The prologue camera sanitises its own output, but [`CameraView`] is public
/// with public fields and [`Renderer::render`] is a public entry point: a NaN
/// field would otherwise reach the projection/view matrices and every uniform
/// derived from them.
fn sanitized_camera_view(camera: &CameraView) -> CameraView {
    let finite = |v: Vec3| v.x.is_finite() && v.y.is_finite() && v.z.is_finite();
    let fallback = CameraView::default();
    CameraView {
        pos: if finite(camera.pos) {
            camera.pos
        } else {
            fallback.pos
        },
        look: if finite(camera.look) {
            camera.look
        } else {
            fallback.look
        },
        fov_deg: if camera.fov_deg.is_finite() {
            camera.fov_deg.clamp(1.0, 179.0)
        } else {
            fallback.fov_deg
        },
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

/// Appends one camera-facing quad per packed flake.
///
/// The flake array comes from `fx::Snow::packed` but the basis comes from the
/// gameplay camera, so both arms are hostile-input boundaries: a poisoned or
/// degenerate basis is replaced by the world XY plane (see
/// [`crate::fx::quad_basis`]) and a flake carrying a non-finite position, size
/// or colour is dropped instead of being written as NaN vertices, which would
/// poison the whole blended batch rather than one flake.
///
/// Split out of [`Renderer::build_snow`] so the policy is testable without a GL
/// context.
fn push_snow_quads(buf: &mut MeshBuf, flakes: &[[f32; 7]], cam_right: Vec3, cam_up: Vec3) {
    let (cam_right, cam_up) = crate::fx::quad_basis(cam_right, cam_up);
    for f in flakes {
        if !f.iter().all(|v| v.is_finite()) {
            continue;
        }
        let [x, y, z, size, r, g, b] = *f;
        let c = Vec3::new(x, y, z);
        let a = f[6];
        let color = Vec4::new(r, g, b, a);
        let h = cam_right * size;
        let v = cam_up * size;
        let base = buf.verts.len() as u32;
        buf.verts
            .push(Vertex::new(c - h - v).with_normal(cam_up).with_color(color));
        buf.verts
            .push(Vertex::new(c + h - v).with_normal(cam_up).with_color(color));
        buf.verts
            .push(Vertex::new(c + h + v).with_normal(cam_up).with_color(color));
        buf.verts
            .push(Vertex::new(c - h + v).with_normal(cam_up).with_color(color));
        buf.indices
            .extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
    }
}

/// Resolves the screen-flash gain, or `None` when nothing should be drawn.
///
/// `alpha` is gameplay state (damage/explosion witnesses) and `color` is a
/// caller-supplied tint, so both are sanitised here: `alpha <= 0.002` never
/// draws, a non-finite alpha is dropped rather than uploaded into GL state,
/// and a non-finite tint component becomes black instead of NaN. Note that
/// `NaN <= 0.002` is false, so the early-out alone would let NaN through.
fn screen_flash_color(alpha: f32, color: [f32; 4]) -> Option<[f32; 4]> {
    let alpha = if alpha.is_finite() {
        alpha.clamp(0.0, 1.0)
    } else {
        return None;
    };
    if alpha <= 0.002 {
        return None;
    }
    let clean = color.map(|v| if v.is_finite() { v } else { 0.0 });
    Some([clean[0], clean[1], clean[2], clean[3] * alpha])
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

/// Draws one static material group's resident runs.
///
/// While the stream has not taken over this is the whole group, i.e. exactly
/// the old single [`draw_static_mesh`] call. Once an eviction hands the
/// selection to the resident set, each run of adjacent resident batches is one
/// draw over the same merged buffers, so an unloaded batch simply stops being
/// submitted - its vertices are never moved or rewritten.
fn draw_static_group(
    merged: &MergedStatic,
    stream: &StreamedLevel,
    group: StaticGroup,
    draw_calls: &mut u32,
    triangles: &mut u32,
) {
    let buf = merged.of(group);
    for run in stream.runs(group) {
        if run.is_empty() {
            continue;
        }
        let indices = &buf.indices[run.start as usize..run.end as usize];
        unsafe {
            draw_mesh(&buf.verts, indices);
        }
        *draw_calls += 1;
        *triangles += indices.len() as u32 / 3;
    }
}

/// Pushes one static material group's resident runs into the deferred object
/// list, one [`GpuObject`] per run.
///
/// An empty group pushes nothing: [`StreamedLevel::rebuild_runs`] yields no
/// run for a group with no drawable range, and the GPU pipeline skips empty
/// objects anyway.
fn push_static_objects<'a>(
    objects: &mut ObjectFrame<'a>,
    merged: &'a MergedStatic,
    stream: &'a StreamedLevel,
    group: StaticGroup,
    material: GpuMaterial,
) {
    let buf = merged.of(group);
    for run in stream.runs(group) {
        objects.push(GpuObject {
            vertices: &buf.verts,
            indices: &buf.indices[run.start as usize..run.end as usize],
            model: Mat4::IDENTITY,
            bones: None,
            bone_count: 0,
            material,
        });
    }
}

/// Texture set of one ped material.
///
/// Every slot is consumed by both shaded paths: the GPU-deferred G-buffer
/// ([`gpu_material_for_textured_range`]) and the forward fallback
/// ([`draw_textured`]) bind the same maps on the same units and apply the same
/// detail/wrinkle math.
#[derive(Clone, Copy, PartialEq)]
pub struct MaterialTextures {
    pub diffuse: u32,
    pub normal: u32,
    pub specular: u32,
    /// Detail-albedo map, sampled at `uv * detail_scale` by the deferred shader.
    pub detail: u32,
    /// Tangent-space wrinkle normal map, blended in by `wrinkle_strength`.
    pub wrinkle: u32,
    /// UV multiplier for the detail map.
    pub detail_scale: Vec2,
    /// Wrinkle blend weight in `0..=1`.
    pub wrinkle_strength: f32,
}

impl Default for MaterialTextures {
    fn default() -> Self {
        Self {
            diffuse: 0,
            normal: 0,
            specular: 0,
            detail: 0,
            wrinkle: 0,
            // Neutral defaults: an unscaled detail map and a fully applied
            // wrinkle when one is bound.
            detail_scale: Vec2::ONE,
            wrinkle_strength: 1.0,
        }
    }
}

/// Finite, in-range detail/wrinkle scalars for the shaders.
///
/// Mirrors the software deferred path: a non-finite scale component falls back
/// to one, a non-finite strength to zero, and the strength is clamped to
/// `0..=1`. Both fields are public on [`MaterialTextures`], so without this a
/// hostile value would reach the GL uniforms (GLSL `clamp(NaN, ..)` is
/// undefined and a NaN scale poisons every detail lookup of the object).
fn sanitized_detail(scale: Vec2, strength: f32) -> (Vec2, f32) {
    let finite_or = |value: f32, fallback: f32| {
        if value.is_finite() {
            value
        } else {
            fallback
        }
    };
    (
        Vec2::new(finite_or(scale.x, 1.0), finite_or(scale.y, 1.0)),
        finite_or(strength, 0.0).clamp(0.0, 1.0),
    )
}

/// Deferred G-buffer material for one textured range.
///
/// The forward shader samples the specular texture as a scalar intensity
/// (`texture(...).r`), while the deferred G-buffer reads a surface map as packed
/// roughness (r) / metallic (g). GTA-derived specular maps are largely
/// greyscale, so passing one here would turn gloss into full metal: the surface
/// slot stays unset and the shared actor constants are used instead. The detail
/// and wrinkle maps and their scale/strength reach both this path and the
/// forward fallback ([`draw_textured`]).
fn gpu_material_for_textured_range(material: &MaterialTextures) -> GpuMaterial {
    let (detail_scale, wrinkle_strength) =
        sanitized_detail(material.detail_scale, material.wrinkle_strength);
    GpuMaterial {
        albedo: material.diffuse,
        normal: material.normal,
        surface: 0,
        detail: material.detail,
        wrinkle: material.wrinkle,
        detail_scale,
        wrinkle_strength,
        ..GpuMaterial::flat(ACTOR_ROUGHNESS, ACTOR_METALLIC)
    }
}

/// One entity's index range in the merged dynamic actor buffer.
///
/// [`Renderer::dyn_actors`] is a flat vertex/index buffer shared by every
/// dynamic body, so without a run record a moving entity cannot be told apart
/// from its neighbours. A run names the entity, the slice it appended and the
/// model transform that places its local-space vertices, which is exactly what
/// the render history needs to reproject it with its own previous transform.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ActorRun {
    /// Stable entity id: from [`next_entity_id`] for local entities, or
    /// [`remote_entity_id`] for a replicated body's source id.
    pub entity_id: u64,
    /// First index of the run in the merged index buffer.
    pub index_start: u32,
    /// Number of indices the run owns.
    pub index_count: u32,
    /// Model transform of the run's local-space vertices.
    pub model: Mat4,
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
    /// Stable id of the entity this range was appended for.
    ///
    /// Stamped from [`TexturedBatch::entity_id`] by the skinned append paths;
    /// `None` for a range whose owner did not name an entity. An id comes from
    /// [`next_entity_id`] and is never reused, so [`TexturedRunHistory`] can
    /// follow the entity across list reordering instead of guessing from the
    /// layout.
    pub entity_id: Option<u64>,
}

impl Default for RangeSkin {
    fn default() -> Self {
        Self {
            bone_start: 0,
            bone_count: 0,
            model: Mat4::IDENTITY,
            entity_id: None,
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
    /// of CPU-deformed vertices. Configured per frame by the renderer: the
    /// deferred path sets it whenever it carries temporal history (TAA),
    /// because previous-bone reprojection needs the palette *and* bind-pose
    /// vertices in the same draw; the forward fallback never sets it.
    pub gpu_skinning: bool,
    /// Entity id stamped on every range appended while it is set.
    ///
    /// The entity's owner sets this before appending that entity's mesh (and
    /// replaces or clears it afterwards); the append paths copy it into each
    /// [`RangeSkin::entity_id`]. Ids come from [`next_entity_id`] and are never
    /// reused, so the render history can follow one entity across frames even
    /// when its ranges move or its slot is taken by an identical actor.
    /// `None` (the default) leaves the ranges anonymous and keeps the
    /// layout-derived history.
    pub entity_id: Option<u64>,
    /// Runs appended to the merged dynamic actor buffer while this batch was
    /// the draw target.
    ///
    /// The skinned append paths that fall back to the plain actor buffer (the
    /// CPU-deformed mesh of [`crate::actors::Actor::try_build_animated`])
    /// record their local-space range and model here, because the batch is the
    /// only per-entity channel the mission's build loop hands them. The app
    /// drains this into `Renderer::dyn_actor_runs` after building actors.
    pub actor_runs: Vec<ActorRun>,
}

impl TexturedBatch {
    pub fn clear(&mut self) {
        self.verts.clear();
        self.indices.clear();
        self.ranges.clear();
        self.range_skins.clear();
        self.bone_palettes.clear();
        self.gpu_skinning = false;
        self.entity_id = None;
        self.actor_runs.clear();
    }

    pub fn is_empty(&self) -> bool {
        self.verts.is_empty() || self.indices.is_empty()
    }
}

/// One textured range's layout identity: everything a range keeps while its
/// owner moves, but changes when a different actor occupies the same slot.
#[derive(Clone, Copy, PartialEq)]
struct RangeLayout {
    material: MaterialTextures,
    index_start: u32,
    index_count: u32,
    bone_start: u32,
    bone_count: u32,
}

/// Bit that marks an id as entity-derived.
///
/// [`TexturedRunHistory`] allocates its layout-derived ids from zero upward in
/// the same `u64` space, so entity ids set this bit: the two sequences cannot
/// meet until the layout tracker has allocated 2^63 ids, which no run can
/// reach.
const ENTITY_ID_TAG: u64 = 1 << 63;

/// Sub-space of the entity id space reserved for replicated entities.
///
/// A remote entity's source id is a `u32` from the join, not a value from
/// [`next_entity_id`], so it is mapped into its own tagged sub-space before it
/// reaches the shared object history: it can neither collide with a local
/// entity nor with a layout-derived id from [`TexturedRunHistory`].
const REMOTE_ENTITY_TAG: u64 = ENTITY_ID_TAG | (1 << 62);

/// Object-history id of a replicated entity.
pub fn remote_entity_id(id: u32) -> u64 {
    REMOTE_ENTITY_TAG | u64::from(id)
}

/// Allocates an id for one dynamic render entity.
///
/// The id is unique for the whole process and never reused: a despawned
/// entity's id is retired (the render history drops it once the entity stops
/// being submitted) and a later entity always gets a fresh one. A source calls
/// this once per entity at spawn - the mission for its actors, the wanted
/// response for the units it spawns - and stamps the result on the submission
/// with [`TexturedBatch::entity_id`].
///
/// The returned id always has [`ENTITY_ID_TAG`] set, so it cannot collide with
/// a layout-derived id from [`TexturedRunHistory`]. Sources must not invent
/// ids themselves: two sources sharing a counter would break the
/// never-reused contract.
pub fn next_entity_id() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    ENTITY_ID_TAG | NEXT.fetch_add(1, Ordering::Relaxed)
}

/// Stable ids for the per-range dynamic actor draws.
///
/// [`TexturedBatch`] is a flat list rebuilt every frame. A range whose owner
/// stamped an entity id ([`RangeSkin::entity_id`]) keeps that id for as long as
/// the entity lives: the id comes from [`next_entity_id`], so a slot recycled
/// for another actor, a list reorder or an identical actor swapping places
/// cannot make it inherit somebody else's previous transform.
///
/// Anonymous ranges (no entity id) fall back to a layout-derived id, the only
/// identity the batch can prove on its own: a run is a maximal group of
/// consecutive anonymous ranges (they share the bone palette slice, or the
/// model when they have no bones). Such a run keeps its id only while every
/// anonymous range up to and including it matches the previous frame exactly
/// in material, index extent and bone slice; the first change retires every
/// layout id after it. Entity ranges are excluded from that layout sequence:
/// they never enter the reuse pool, so an anonymous range can never inherit an
/// actor's id (or the reverse). Ids are never reused, so a slot recycled for
/// another actor starts without a previous transform and the object history
/// has nothing stale to reproject. A skipped frame retires every layout id
/// too: a transform from two frames ago is not a previous one.
///
/// Retirement is the object history's absence rule ([`ObjectHistory`]: an id
/// not submitted in a frame is dropped at the next frame start), so a
/// despawned entity needs no explicit forget call.
///
/// The residual case for anonymous ranges is a replacement that leaves the
/// whole layout byte-identical (two identical unstamped actors swapping
/// slots); stamped entities close exactly that case.
#[derive(Default)]
struct TexturedRunHistory {
    next_id: u64,
    last_frame: Option<u64>,
    /// Layouts of the previous frame's anonymous ranges, in submission order.
    layout: Vec<RangeLayout>,
    /// Layout-derived ids of the previous frame's anonymous runs.
    run_ids: Vec<u64>,
}

impl TexturedRunHistory {
    /// One id per range of `batch`, for the frame numbered `frame`.
    fn track(&mut self, batch: &TexturedBatch, frame: u64) -> Vec<u64> {
        let mut ids = vec![0u64; batch.ranges.len()];
        // Anonymous ranges keep the layout-derived history. Entity ranges are
        // left out of it entirely, so the two id sources never share a pool.
        let mut layout = Vec::with_capacity(batch.ranges.len());
        // Batch range index of every layout entry.
        let mut anonymous = Vec::with_capacity(batch.ranges.len());
        // First layout index of each anonymous run.
        let mut run_starts: Vec<usize> = Vec::new();
        let mut previous_key = None;
        for (index, (material, start, count)) in batch.ranges.iter().enumerate() {
            let skin = batch.range_skins.get(index).copied().unwrap_or_default();
            if let Some(entity) = skin.entity_id {
                debug_assert_ne!(
                    entity & ENTITY_ID_TAG,
                    0,
                    "entity ids must come from next_entity_id"
                );
                ids[index] = entity;
                // An entity boundary ends an anonymous run: ranges on either
                // side are not provably the same actor.
                previous_key = None;
                continue;
            }
            // What makes two consecutive anonymous ranges belong to one actor:
            // the same bone palette slice (unique per GPU-skinned actor in a
            // frame) and, for ranges without bones, the same model. Grouping
            // by the palette instead of the model alone cannot merge two
            // distinct actors that happen to stand on the exact same
            // transform.
            let key = (
                skin.bone_start,
                skin.bone_count,
                (skin.bone_count == 0).then_some(skin.model),
            );
            if previous_key != Some(key) {
                run_starts.push(layout.len());
            }
            previous_key = Some(key);
            layout.push(RangeLayout {
                material: *material,
                index_start: *start,
                index_count: *count,
                bone_start: skin.bone_start,
                bone_count: skin.bone_count,
            });
            anonymous.push(index);
        }

        // Anonymous ranges up to here are provably the same draws as last
        // frame.
        let stable = if self.last_frame.and_then(|last| last.checked_add(1)) == Some(frame) {
            self.layout
                .iter()
                .zip(&layout)
                .take_while(|(previous, current)| previous == current)
                .count()
        } else {
            0
        };

        let mut runs = Vec::with_capacity(run_starts.len());
        for (run, &start) in run_starts.iter().enumerate() {
            let end = run_starts.get(run + 1).copied().unwrap_or(layout.len());
            let reused = if end <= stable {
                self.run_ids.get(run).copied()
            } else {
                None
            };
            let id = match reused {
                Some(id) => id,
                None => {
                    let id = self.next_id;
                    self.next_id += 1;
                    id
                }
            };
            runs.push(id);
            for layout_index in start..end {
                ids[anonymous[layout_index]] = id;
            }
        }
        self.layout = layout;
        self.run_ids = runs;
        self.last_frame = Some(frame);
        ids
    }
}

/// Visits the index ranges of the merged dynamic actor buffer in order.
///
/// Recorded [`ActorRun`]s are in append order, so one forward cursor splits the
/// index buffer into runs and the plain gaps between them. A run that overlaps
/// the cursor or claims past the buffer is trimmed instead of drawing an index
/// twice, so every visited `(start, count)` is a valid slice. Gaps are visited
/// with no run: they draw with an identity model, exactly like the old single
/// merged draw.
fn for_each_dyn_segment(
    runs: &[ActorRun],
    index_len: usize,
    mut visit: impl FnMut(Option<&ActorRun>, u32, u32),
) {
    let mut cursor = 0usize;
    for run in runs {
        let start = (run.index_start as usize).max(cursor);
        let end = (run.index_start as usize)
            .saturating_add(run.index_count as usize)
            .min(index_len);
        if end <= start {
            continue;
        }
        if start > cursor {
            visit(None, cursor as u32, (start - cursor) as u32);
        }
        visit(Some(run), start as u32, (end - start) as u32);
        cursor = end;
    }
    if cursor < index_len {
        visit(None, cursor as u32, (index_len - cursor) as u32);
    }
}

/// Previous-frame bone palette per dynamic entity.
///
/// The palette a GPU-skinned range submits is the current pose; the geometry
/// pass reprojects bone motion only when it also gets that entity's previous
/// pose. Like [`TexturedRunHistory`], this only hands a palette over when the
/// frames are consecutive: an entity absent for a frame is retired, and a
/// skipped frame is not a previous one.
#[derive(Default)]
struct BoneHistory {
    frame: Option<u64>,
    /// Palettes submitted on the previous frame.
    previous: std::collections::HashMap<u64, Vec<Mat4>>,
    /// Palettes submitted so far this frame.
    current: std::collections::HashMap<u64, Vec<Mat4>>,
}

impl BoneHistory {
    /// Advances to `frame`: the last frame's palettes become the previous
    /// ones, or are dropped when a frame was skipped.
    fn begin(&mut self, frame: u64) {
        if self.frame.and_then(|last| last.checked_add(1)) == Some(frame) {
            self.previous = std::mem::take(&mut self.current);
        } else {
            self.previous.clear();
            self.current.clear();
        }
        self.frame = Some(frame);
    }

    /// The palette `entity` submitted on the previous frame, if any.
    fn previous(&self, entity: u64) -> Option<&[Mat4]> {
        self.previous.get(&entity).map(Vec::as_slice)
    }

    /// Records this frame's palette for `entity`.
    ///
    /// One entity submits one palette per frame: all of an actor's material
    /// ranges share the same pose, and [`Self::previous`] answers with a
    /// single palette per entity. A second, different palette would silently
    /// replace the first and pair every one of the entity's ranges with the
    /// wrong previous pose on the next frame, so that mismatch is rejected
    /// here instead.
    ///
    /// # Panics
    ///
    /// Panics when `entity` already recorded a different palette this frame.
    fn record(&mut self, entity: u64, palette: &[Mat4]) {
        if palette.is_empty() {
            return;
        }
        match self.current.get_mut(&entity) {
            Some(stored) => assert!(
                same_palette(stored, palette),
                "entity {entity:#x} submitted two bone palettes in one frame; \
                 all ranges of an entity must share one palette"
            ),
            None => {
                self.current.insert(entity, palette.to_vec());
            }
        }
    }
}

/// Whether two bone palettes are the same submitted pose.
///
/// Compared bitwise, not numerically: the check only distinguishes "the same
/// palette recorded by another range" from "two poses claiming one entity",
/// and a poisoned (NaN) matrix is still the same palette when its bits match.
fn same_palette(a: &[Mat4], b: &[Mat4]) -> bool {
    a.len() == b.len()
        && a.iter()
            .zip(b)
            .all(|(a, b)| a.m.map(f32::to_bits) == b.m.map(f32::to_bits))
}

/// Previous-frame bone palette for one history entry.
///
/// Only an entity-stamped range that actually submits bones has a previous
/// pose: anonymous ranges and ranges without a palette keep the camera-only
/// vector. The frame-consecutive rule lives in [`BoneHistory::begin`].
fn previous_bone_palette(
    history: &BoneHistory,
    entity: Option<u64>,
    bone_count: u32,
) -> Option<&[Mat4]> {
    match (entity, bone_count) {
        (Some(id), count) if count > 0 => history.previous(id),
        _ => None,
    }
}

/// Reusable allocation for one frame's history-paired object list.
///
/// [`GpuObjectHistory`] borrows this renderer's mesh and palette data, so a
/// list that survives across frames cannot store it directly. Exactly like
/// [`ObjectBatch`], this keeps only the allocation and refills it every frame;
/// entries are cleared before any later frame can read them, and they are only
/// handed out with a lifetime shortened to the current frame borrow.
#[derive(Default)]
struct HistoryBatch {
    entries: Vec<GpuObjectHistory<'static>>,
}

impl HistoryBatch {
    /// Clears the previous frame and lends the allocation for this one.
    fn begin(&mut self) -> &mut Vec<GpuObjectHistory<'static>> {
        self.entries.clear();
        &mut self.entries
    }

    /// This frame's entries, in submission order.
    fn as_slice(&self) -> &[GpuObjectHistory<'_>] {
        self.entries.as_slice()
    }
}

/// Texture units of the forward path's detail/wrinkle maps.
///
/// They match the deferred G-buffer units and stay clear of albedo/normal/
/// specular (0/1/2) and the skinning bone texture (6).
const DETAIL_TEXTURE_UNIT: u32 = 7;
const WRINKLE_TEXTURE_UNIT: u32 = 8;

/// Forward-shader detail/wrinkle inputs derived from one material range.
#[derive(Clone, Copy, Debug, PartialEq)]
struct ForwardDetailInputs {
    has_detail: i32,
    has_wrinkle: i32,
    detail_scale: Vec2,
    wrinkle_strength: f32,
    detail_unit: u32,
    wrinkle_unit: u32,
}

/// Maps a material's detail/wrinkle slots onto the forward PBR interface.
///
/// The maps are bound on units 7/8 and only sampled when the matching
/// `u_has_*` flag is set, so an absent map costs nothing beyond the binding.
fn forward_detail_inputs(material: &MaterialTextures) -> ForwardDetailInputs {
    let (detail_scale, wrinkle_strength) =
        sanitized_detail(material.detail_scale, material.wrinkle_strength);
    ForwardDetailInputs {
        has_detail: i32::from(material.detail != 0),
        has_wrinkle: i32::from(material.wrinkle != 0),
        detail_scale,
        wrinkle_strength,
        detail_unit: DETAIL_TEXTURE_UNIT,
        wrinkle_unit: WRINKLE_TEXTURE_UNIT,
    }
}

/// Flag state for one [`draw_textured`] range.
///
/// Derived from the same inputs that bind the range's maps, so a bound map and
/// its `u_has_*` flag can never disagree: the shader samples unit 7/8 only when
/// the matching texture was actually bound there.
fn forward_textured_flags(
    material: &MaterialTextures,
    detail: ForwardDetailInputs,
) -> ForwardMapFlags {
    ForwardMapFlags::textured(
        material.diffuse != 0,
        material.normal != 0,
        material.specular != 0,
        detail.has_detail != 0,
        detail.has_wrinkle != 0,
    )
}

/// Index slice and element count for one material range.
///
/// [`TexturedBatch`]'s fields are public, so a range can claim more indices
/// than the buffer holds: `glDrawElements` would then read past the index
/// buffer. The count is clamped to what actually remains and empty ranges are
/// skipped.
fn range_indices(indices: &[u32], start: u32, count: u32) -> Option<(&[u32], i32)> {
    let range = indices.get(start as usize..)?;
    let count = (count as usize).min(range.len());
    (count > 0).then(|| (&range[..count], count as i32))
}

/// Draws a [`TexturedBatch`]: attributes are bound once, then one indexed draw
/// per material range with that material's texture.
///
/// This is the forward fallback path. It binds the diffuse, normal, specular,
/// detail and wrinkle maps (texture units 0/1/2/7/8) and drives them with the
/// matching `u_has_*` flags, `u_detail_scale` and `u_wrinkle_strength`; the
/// forward PBR fragment shader applies the same detail albedo multiplier and
/// raw-TBN wrinkle blend as the deferred path.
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

    for (range_index, (material, start, count)) in batch.ranges.iter().enumerate() {
        let Some((range, count)) = range_indices(&batch.indices, *start, *count) else {
            continue;
        };
        // CPU-deformed ranges are submitted in their entity's local frame
        // (the model is the actor's transform); apply it per range so the
        // forward fallback draws exactly the same picture as the deferred
        // path. Ranges without a recorded model keep the identity.
        let model = batch
            .range_skins
            .get(range_index)
            .map_or(Mat4::IDENTITY, |skin| skin.model);
        program.set_uniform_mat4("u_model", &model);
        let detail = forward_detail_inputs(material);
        apply_forward_map_flags(program, forward_textured_flags(material, detail));
        // Set every sampler this draw relies on, not just the flags: the tail
        // reset happens after the last range, so a stale albedo unit from an
        // earlier pass would otherwise apply to the first range.
        program.set_uniform_1i("u_albedo_map", 0);
        program.set_uniform_2f(
            "u_detail_scale",
            detail.detail_scale.x,
            detail.detail_scale.y,
        );
        program.set_uniform_1f("u_wrinkle_strength", detail.wrinkle_strength);
        program.set_uniform_1i("u_normal_map", 1);
        program.set_uniform_1i("u_specular_map", 2);
        program.set_uniform_1i("u_detail_map", detail.detail_unit as i32);
        program.set_uniform_1i("u_wrinkle_map", detail.wrinkle_unit as i32);
        bind_texture_unit(0, material.diffuse);
        bind_texture_unit(1, material.normal);
        bind_texture_unit(2, material.specular);
        bind_texture_unit(detail.detail_unit, material.detail);
        bind_texture_unit(detail.wrinkle_unit, material.wrinkle);
        gl::glDrawElements(
            gl::GL_TRIANGLES,
            count,
            gl::GL_UNSIGNED_INT,
            range.as_ptr() as *const _,
        );
    }

    // Leave the shared program on neutral material state and unit 0 active so
    // later passes do not inherit this batch's texture flags or samplers.
    program.set_uniform_mat4("u_model", &Mat4::IDENTITY);
    unsafe { reset_program_material(program) };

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

/// Which body a contact blob belongs to, and therefore which shader mode draws
/// it.
///
/// The two modes are the shader's own branch on `u_shadow_type`: `0` paints a
/// chassis box with four tire patches, `1` two foot ellipses with a torso core
/// AO. They are not interchangeable — feeding a car's footprint to the walker
/// mode draws two giant feet under the car — so the kind travels with the caster
/// and becomes the uniform of the draw call that covers it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShadowKind {
    /// Walking body: dual foot ellipses plus torso core AO (`u_shadow_type = 1`).
    Character,
    /// Wheeled body: chassis box plus four tire patches (`u_shadow_type = 0`).
    Vehicle,
}

impl ShadowKind {
    /// Submission order, which is also the order of the ranges in a frame.
    ///
    /// Fixed so the buffer layout is a function of the caster list alone: the
    /// pins can then assert exact ranges instead of "a range somewhere".
    pub const ALL: [ShadowKind; 2] = [ShadowKind::Character, ShadowKind::Vehicle];

    /// The `u_shadow_type` value this kind needs bound before its draw.
    pub fn shader_type(self) -> i32 {
        match self {
            ShadowKind::Character => 1,
            ShadowKind::Vehicle => 0,
        }
    }

    /// The canonical footprint a caster of this kind is submitted with.
    pub fn footprint(self) -> Vec3 {
        match self {
            ShadowKind::Character => CHARACTER_SHADOW_SCALE,
            ShadowKind::Vehicle => VEHICLE_SHADOW_SCALE,
        }
    }
}

/// One draw call's worth of blobs: an index range in the shared shadow buffer
/// plus the mode the program must be in for it.
///
/// This exists because of how the two kinds have to reach the GPU. The pass
/// could in principle carry the kind as a per-vertex attribute and draw
/// everything once, but that would mean editing the ground-shadow GLSL in
/// `crates/render/src/shader.rs` and widening `ow_render::mesh::Vertex` — the
/// shader is shared with the deferred pipeline and the vertex layout is the
/// engine's contract, so neither is a prologue decision. Without an attribute,
/// the kind can only be per-draw state (`u_shadow_type`), so the honest shape is
/// **one vertex buffer, one index buffer, and one draw call per kind that is
/// present** — at most two per frame, both from the same buffer, so the
/// transform-baking that keeps the crowd cheap is untouched.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ShadowRange {
    /// Mode this range is drawn in.
    pub kind: ShadowKind,
    /// First index of this kind's blobs in the shared index buffer.
    pub start: u32,
    /// Index count for this range: 6 per blob.
    pub count: u32,
}

/// One body's candidate ground-contact blob, gathered by the frame driver.
///
/// The frame driver owns the actor and vehicle lists, so it also owns the
/// decision of who is on the ground; this record carries that decision into the
/// pass instead of letting the pass reach back into the simulation.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ShadowCaster {
    /// Contact position. `y` is the surface the body rests on, not the ground
    /// plane: a ped on the bank casts its blob on the bank, and a car casts its
    /// blob on the road height it last drove on.
    pub pos: Vec3,
    /// Facing, used to align the blob's long axis with the body.
    pub yaw: f32,
    /// Half-extents of the quad before yaw/translation
    /// ([`ShadowKind::footprint`] is the canonical value for each kind).
    pub scale: Vec3,
    /// Which body this is, i.e. which shader mode draws it.
    pub kind: ShadowKind,
    /// Set by [`actor_is_grounded`]/[`vehicle_is_grounded`]. An airborne body
    /// casts nothing.
    pub grounded: bool,
}

/// Whether a walker standing at `feet` with velocity `vel` rests on the ground.
///
/// A non-finite position is treated as airborne so a poisoned actor cannot
/// place a blob at infinity; the vertical-speed threshold is the pass's own
/// policy (see [`GROUNDED_MAX_VERTICAL_SPEED`]).
pub fn actor_is_grounded(feet: Vec3, vel: Vec3) -> bool {
    vec3_is_finite(feet) && vel.y.abs() <= GROUNDED_MAX_VERTICAL_SPEED
}

/// Whether a vehicle whose contact patch is at `pos` rests on the ground.
///
/// Same shape as [`actor_is_grounded`] with its own, deliberately looser
/// threshold — see [`VEHICLE_GROUNDED_MAX_VERTICAL_SPEED`] for why a car's
/// vertical speed means something different from a walker's.
pub fn vehicle_is_grounded(pos: Vec3, vel: Vec3) -> bool {
    vec3_is_finite(pos) && vel.y.abs() <= VEHICLE_GROUNDED_MAX_VERTICAL_SPEED
}

/// Places a contact blob: translate to `pos`, yaw about +Y, then scale.
///
/// The `y` translation adds [`GROUND_SHADOW_LIFT`] so the quad does not
/// z-fight the surface it lies on; `pos.y` is the actor's own foot height, so a
/// blob on the bank sits on the bank rather than on the road's plane.
pub fn ground_shadow_matrix(pos: Vec3, yaw: f32, scale: Vec3) -> Mat4 {
    crate::geom::trs(
        Vec3::new(pos.x, pos.y + GROUND_SHADOW_LIFT, pos.z),
        yaw,
        scale,
    )
}

/// Whether this caster can be drawn at all.
///
/// The three rejections are the same for both kinds: airborne (the frame driver
/// already decided), a non-finite transform, or a footprint that would either
/// collapse to zero area or flip the winding (the pass leaves face culling on,
/// so a negative extent would silently disappear *and* leave a hole).
fn shadow_caster_is_drawable(caster: &ShadowCaster) -> bool {
    if !caster.grounded || !vec3_is_finite(caster.pos) || !caster.yaw.is_finite() {
        return false;
    }
    let scale = caster.scale;
    vec3_is_finite(scale) && scale.x > 0.0 && scale.z > 0.0
}

/// What one shadow draw call needs: the mode to bind, and the index window.
///
/// Split from [`Renderer::draw_ground_shadows`] so the value that actually
/// reaches `u_shadow_type` — not just the range it came from — is reachable
/// without a GL context. The draw itself stays read-verified; this is the honest
/// boundary of a headless pin.
fn shadow_draw_params(range: ShadowRange) -> (i32, usize, usize) {
    let first = range.start as usize;
    let last = first + range.count as usize;
    (range.kind.shader_type(), first, last)
}

/// The uniform-name table the ground-shadow upload must use for `kind`.
///
/// These names are deliberately *not* constants of this file. The HLSL-derived
/// source puts every ground-shadow uniform inside a UBO block instance
/// (`GroundShadowFrame.u_model`, `GroundShadowParams.u_shadow_type`), so a bare
/// name resolves to location `-1`, `GlProgram::set_uniform_*` silently writes
/// nothing, and the pass draws with `u_shadow_type` = 0 (walker blobs under the
/// chassis) and `u_shadow_intensity` = 0 (invisible). No GL error is raised at
/// any point, which is why this is a table lookup and not four literals: the
/// table lives beside the shader text in `ow_render::shader`, is indexed by the
/// same [`shader::ShaderSourceKind`] that selected that text, and must not be
/// copied into the prologue where the two could be edited apart.
fn shadow_upload_uniforms(kind: shader::ShaderSourceKind) -> &'static shader::GroundShadowUniforms {
    shader::ground_shadow_uniforms_for(kind)
}

/// One uniform write the ground-shadow pass performs, recorded without GL.
///
/// The value travels with the name so a pin can assert the *argument the draw
/// passes*, not just the constant it was derived from: replacing the intensity at
/// the call site with a literal keeps a constant check green, and this does not.
#[derive(Clone, Copy, Debug, PartialEq)]
enum ShadowUpload {
    Mat4(&'static str, Mat4),
    Float(&'static str, f32),
    Int(&'static str, i32),
}

impl ShadowUpload {
    /// Performs the recorded call. `GlProgram::set_uniform_*` no-ops on a name the
    /// linked program does not declare, which is exactly why the names come from
    /// [`ground_shadow_uploads`] and are pinned against the declarations.
    fn apply(self, program: &GlProgram) {
        match self {
            ShadowUpload::Mat4(name, value) => program.set_uniform_mat4(name, &value),
            ShadowUpload::Float(name, value) => program.set_uniform_1f(name, value),
            ShadowUpload::Int(name, value) => program.set_uniform_1i(name, value),
        }
    }
}

/// Everything one ground-shadow draw binds, in the order it binds it.
///
/// [`ShadowUploadPlan::setup`] goes out before the blend/depth state changes,
/// [`ShadowUploadPlan::model`] after them and before the first draw, and
/// [`ShadowUploadPlan::kind`] is the name the per-range mode is written to
/// immediately before each range is drawn. Building the plan is pure, so the
/// values a real frame uploads are reachable from a test; only the GL calls
/// themselves are not.
struct ShadowUploadPlan {
    setup: [ShadowUpload; 3],
    model: ShadowUpload,
    kind: &'static str,
}

/// The uniform plan for a ground-shadow draw from `kind`'s source pair.
fn ground_shadow_uploads(
    kind: shader::ShaderSourceKind,
    proj: &Mat4,
    view: &Mat4,
) -> ShadowUploadPlan {
    let uniforms = shadow_upload_uniforms(kind);
    ShadowUploadPlan {
        setup: [
            ShadowUpload::Mat4(uniforms.proj, *proj),
            ShadowUpload::Mat4(uniforms.view, *view),
            ShadowUpload::Float(uniforms.intensity, GROUND_SHADOW_INTENSITY),
        ],
        model: ShadowUpload::Mat4(uniforms.model, Mat4::IDENTITY),
        kind: uniforms.kind,
    }
}

/// The uniform-name table the sky upload must use for `kind`.
///
/// Same reason as [`shadow_upload_uniforms`]: on the derived source every name
/// lives inside a block instance (`SkyFrame.u_proj`, `SkyParams.u_env_mode`),
/// and a bare name resolves to `-1` with no GL error.
fn sky_upload_uniforms(kind: shader::ShaderSourceKind) -> &'static shader::SkyDomeUniforms {
    shader::sky_dome_uniforms_for(kind)
}

/// Both std140 blocks of the HLSL-derived sky-dome program.
///
/// Constructing this binds the two UBOs, so from then on the program reads its
/// uniforms from the buffers: upload through [`SkyBlocks::upload`] or the pass
/// draws with the block defaults (zero matrices, which rasterise nothing).
struct SkyBlocks {
    frame: UniformBlock,
    params: UniformBlock,
}

impl SkyBlocks {
    /// Binds both blocks of the linked sky program.
    ///
    /// # Safety
    /// Requires a current OpenGL context with `program` linked.
    unsafe fn new(program: &GlProgram) -> Result<Self, String> {
        let frame = UniformBlock::new(program, &shader::SKY_FRAME_BLOCK)?;
        match UniformBlock::new(program, &shader::SKY_PARAMS_BLOCK) {
            Ok(params) => Ok(Self { frame, params }),
            // `frame` drops here, deleting its buffer.
            Err(error) => Err(error),
        }
    }

    /// Uploads one frame's view/projection and sky parameters.
    ///
    /// # Safety
    /// Requires a current OpenGL context.
    unsafe fn upload(
        &self,
        view_no_trans: &Mat4,
        proj: &Mat4,
        sun_dir: Vec3,
        sun_color: Vec3,
        env_mode: i32,
    ) -> Result<(), String> {
        self.frame.upload(&sky_frame_bytes(view_no_trans, proj))?;
        self.params
            .upload(&sky_params_bytes(sun_dir, sun_color, env_mode))
    }
}

/// Appends one quad per drawable caster and records one index range per kind;
/// returns how many blobs were written.
///
/// Split out of [`Renderer::build_ground_shadows`] so the submission policy is
/// testable without a GL context. `ranges` is cleared first and ends up holding
/// at most one entry per [`ShadowKind`], in [`ShadowKind::ALL`] order, with each
/// range's `start` equal to the previous range's end — the ranges tile the index
/// buffer exactly, so the draw loop can never skip or repeat a blob.
fn push_ground_shadow_quads(
    buf: &mut MeshBuf,
    ranges: &mut Vec<ShadowRange>,
    casters: &[ShadowCaster],
) -> usize {
    buf.clear();
    ranges.clear();
    let local = [
        Vec3::new(-1.0, 0.0, -1.0),
        Vec3::new(1.0, 0.0, -1.0),
        Vec3::new(1.0, 0.0, 1.0),
        Vec3::new(-1.0, 0.0, 1.0),
    ];
    let mut written = 0;
    for kind in ShadowKind::ALL {
        let start = buf.indices.len() as u32;
        for caster in casters.iter().filter(|c| c.kind == kind) {
            if !shadow_caster_is_drawable(caster) {
                continue;
            }
            let scale = caster.scale;
            let matrix = ground_shadow_matrix(caster.pos, caster.yaw, scale);
            let corner = |v: Vec3| matrix.transform_point(v);
            buf.quad_uv(
                corner(local[0]),
                corner(local[1]),
                corner(local[2]),
                corner(local[3]),
                Vec3::UP,
                Vec2::ZERO,
                Vec2::ONE,
                Vec4::ONE,
            );
            written += 1;
        }
        let count = buf.indices.len() as u32 - start;
        if count > 0 {
            ranges.push(ShadowRange { kind, start, count });
        }
    }
    written
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::level::BoxCollider;
    use crate::vehicles::Car;
    use ow_render::gpu_deferred::{select_cascade_layer, taa_history_weight_at};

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
            let alpha = water_surface_color(&shade, v.basin_inset).1;
            if v.shore_inset <= 1e-4 {
                assert!(shade.foam > 0.99, "the shoreline itself must foam");
            }
            if v.basin_inset <= 1e-4 {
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
            if v.basin_inset >= WATER_EDGE_FADE {
                assert!(
                    alpha > 0.2,
                    "edge fade reaches past {} m: inset {}",
                    WATER_EDGE_FADE,
                    v.basin_inset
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
        let first = water_surface_color(&surface.shade(&v, 0.0), v.basin_inset).0;
        let mut previous = first;
        let mut spread = 0.0f32;
        for k in 1..=64 {
            let shade = surface.shade(&v, k as f32 / 64.0 * period);
            let colour = water_surface_color(&shade, v.basin_inset).0;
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

        // Same guarantee as `is_multiple_of(3)`, but it names what the loop
        // below needs: whole triangles and nothing stranded at the end.
        let (triangles, tail) = surface.indices.as_chunks::<3>();
        assert!(tail.is_empty(), "index buffer must hold whole triangles: {tail:?}");
        assert_eq!(surface.verts.len(), surface.base.len());
        for tri in triangles {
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

    /// The water pass rebuilds its vertices every frame; the buffers behind
    /// them must be reused, not reallocated. A moved pointer or a growing
    /// capacity here is exactly the per-frame allocation F8 is about.
    #[test]
    fn water_animation_reuses_its_buffers() {
        let level = bare_level();
        let (min, max) = water_bounds();
        let mut surface = WaterSurface::new(min, max);
        surface.apply_level(&level);

        let (vertices, vertex_capacity) = (surface.verts.as_ptr(), surface.verts.capacity());
        let (indices, index_capacity) = (surface.indices.as_ptr(), surface.indices.capacity());
        for k in 0..256 {
            surface.animate(k as f32 * 0.37);
            assert_eq!(surface.verts.len(), surface.base.len());
        }

        assert_eq!(surface.verts.as_ptr(), vertices, "per-frame vertex allocation");
        assert_eq!(surface.verts.capacity(), vertex_capacity);
        assert_eq!(surface.indices.as_ptr(), indices, "per-frame index allocation");
        assert_eq!(surface.indices.capacity(), index_capacity);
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

    #[test]
    fn geometry_shores_keep_their_foam_and_alpha() {
        // Regression for the conflated inset: when one field drove both the
        // foam and the alpha fade, the fade erased the surface exactly at
        // collider shores (kerb, buildings standing in the river).
        let level = Level::procedural();
        let (min, max) = water_bounds();
        let mut surface = WaterSurface::new(min, max);
        surface.apply_level(&level);

        let mut checked = 0;
        for v in &surface.base {
            let near_obstacle = level.colliders.iter().any(|c| {
                let (cmin, cmax) = (c.min(), c.max());
                if cmin.y > WATER_LEVEL || cmax.y <= WATER_LEVEL + 0.01 {
                    return false;
                }
                let dx = (cmin.x - v.x).max(0.0).max(v.x - cmax.x);
                let dz = (cmin.z - v.z).max(0.0).max(v.z - cmax.z);
                dx * dx + dz * dz < 0.25
            });
            if !near_obstacle || v.basin_inset < WATER_EDGE_FADE {
                continue;
            }
            let shade = surface.shade(v, 0.0);
            let alpha = water_surface_color(&shade, v.basin_inset).1;
            // The shore field alone would have faded this vertex out.
            assert!(
                smoothstep(0.0, WATER_EDGE_FADE, v.shore_inset) < 0.1,
                "expected a geometry shore, inset {}",
                v.shore_inset
            );
            assert!(shade.foam > 0.5, "no foam at an obstacle shore");
            assert!(alpha > 0.3, "alpha vanished at an obstacle shore: {alpha}");
            checked += 1;
        }
        assert!(checked > 0, "no obstacle shore inside the water bounds");
    }

    /// Snow geometry sits on two hostile-input boundaries at once: the packed
    /// flake floats and the camera basis. Neither may reach the blended batch as
    /// NaN, and a usable basis must keep producing exactly the old quad.
    #[test]
    fn snow_quads_drop_hostile_flakes_and_keep_a_finite_basis() {
        let flakes = [
            [1.0, 2.0, 3.0, 0.5, 1.0, 1.0, 1.0],
            [f32::NAN, 0.0, 0.0, 0.5, 1.0, 1.0, 1.0],
            [0.0, 0.0, 0.0, f32::INFINITY, 1.0, 1.0, 1.0],
            [0.0, 0.0, 0.0, 0.5, 1.0, f32::NAN, 1.0],
        ];

        // Poisoned basis: the XY fallback is used and only the valid flake is
        // emitted.
        let mut buf = MeshBuf::new();
        push_snow_quads(
            &mut buf,
            &flakes,
            Vec3::new(f32::NAN, 0.0, 0.0),
            Vec3::new(0.0, f32::INFINITY, 0.0),
        );
        assert_eq!(buf.verts.len(), 4, "only the finite flake is emitted");
        assert_eq!(buf.indices.len(), 6);
        for v in &buf.verts {
            assert!(
                v.position.x.is_finite() && v.position.y.is_finite() && v.position.z.is_finite(),
                "non-finite snow corner: {:?}",
                v.position
            );
            assert!((v.position.z - 3.0).abs() < 1.0e-6, "XY plane keeps depth");
            assert!((v.position.x - 1.0).abs() <= 0.5 + 1.0e-6);
            assert!((v.position.y - 2.0).abs() <= 0.5 + 1.0e-6);
        }

        // A degenerate (zero-length) basis takes the same fallback.
        let mut degenerate = MeshBuf::new();
        push_snow_quads(&mut degenerate, &flakes[..1], Vec3::ZERO, Vec3::ZERO);
        assert_eq!(degenerate.verts.len(), 4);
        assert_eq!(
            degenerate.verts[0].position, buf.verts[0].position,
            "zero basis must match the XY fallback"
        );

        // A usable basis drives the quad axes exactly as given.
        let mut sideways = MeshBuf::new();
        push_snow_quads(&mut sideways, &flakes[..1], Vec3::new(0.0, 0.0, 1.0), Vec3::UP);
        let spans = |axis: fn(&ow_render::mesh::Vertex) -> f32| {
            let values: Vec<f32> = sideways.verts.iter().map(axis).collect();
            values.iter().cloned().fold(f32::NEG_INFINITY, f32::max)
                - values.iter().cloned().fold(f32::INFINITY, f32::min)
        };
        assert!((spans(|v| v.position.x) - 0.0).abs() < 1.0e-6);
        assert!((spans(|v| v.position.z) - 1.0).abs() < 1.0e-6);
        assert!((spans(|v| v.position.y) - 1.0).abs() < 1.0e-6);
    }

    /// Pushes casters through the submission path and hands back everything the
    /// draw loop reads: the buffer, the ranges, and the blob count.
    fn submit_shadows(casters: &[ShadowCaster]) -> (MeshBuf, Vec<ShadowRange>, usize) {
        let mut buf = MeshBuf::new();
        let mut ranges = Vec::new();
        let written = push_ground_shadow_quads(&mut buf, &mut ranges, casters);
        (buf, ranges, written)
    }

    fn character_at(x: f32, y: f32, z: f32) -> ShadowCaster {
        ShadowCaster {
            pos: Vec3::new(x, y, z),
            yaw: 0.0,
            scale: ShadowKind::Character.footprint(),
            kind: ShadowKind::Character,
            grounded: true,
        }
    }

    fn vehicle_at(x: f32, y: f32, z: f32) -> ShadowCaster {
        ShadowCaster {
            pos: Vec3::new(x, y, z),
            yaw: 0.0,
            scale: ShadowKind::Vehicle.footprint(),
            kind: ShadowKind::Vehicle,
            grounded: true,
        }
    }

    /// X and Z extent of a run of shadow vertices.
    fn shadow_spans(verts: &[ow_render::mesh::Vertex]) -> (f32, f32) {
        let span = |mut values: Vec<f32>| {
            values.sort_by(|a, b| a.partial_cmp(b).expect("finite spans"));
            values[values.len() - 1] - values[0]
        };
        (
            span(verts.iter().map(|v| v.position.x).collect()),
            span(verts.iter().map(|v| v.position.z).collect()),
        )
    }

    /// Centre of a four-corner blob.
    fn blob_centre(blob: &[ow_render::mesh::Vertex]) -> Vec3 {
        let sum = blob.iter().fold(Vec3::ZERO, |sum, v| sum + v.position);
        sum * 0.25
    }

    /// The shadow pass draws one blob per grounded body, under that body's own
    /// XZ and at its own surface height, which is exactly what its doc comment
    /// claims. An airborne body casts nothing, and a frame with nobody on the
    /// ground submits no shadow draw at all.
    #[test]
    fn ground_shadow_submission_is_one_blob_per_grounded_actor() {
        let casters = [
            character_at(10.0, 0.0, -4.0),
            // On the bank: the blob must sit on the bank, not on the road plane.
            ShadowCaster {
                yaw: 1.2,
                ..character_at(-3.0, 1.75, 8.0)
            },
            // Airborne over the bank: jumped clear of the surface.
            ShadowCaster {
                grounded: false,
                ..character_at(20.0, 3.0, 2.0)
            },
        ];

        let (buf, ranges, written) = submit_shadows(&casters);
        assert_eq!(written, 2);
        assert_eq!(buf.verts.len(), 8, "two blobs, four corners each");
        assert_eq!(buf.indices.len(), 12);
        assert_eq!(
            ranges,
            [ShadowRange {
                kind: ShadowKind::Character,
                start: 0,
                count: 12,
            }],
            "one range, and it covers the whole buffer"
        );
        for v in &buf.verts {
            assert!(
                v.position.x.is_finite() && v.position.y.is_finite() && v.position.z.is_finite(),
                "non-finite shadow corner: {:?}",
                v.position
            );
        }

        // Blob N is quad N, centred on caster N.
        let grounded = [&casters[0], &casters[1]];
        for (blob, caster) in buf.verts.chunks(4).zip(grounded) {
            let centre = blob_centre(blob);
            assert!(
                (centre.x - caster.pos.x).abs() < 1.0e-5,
                "blob XZ follows the actor"
            );
            assert!(
                (centre.z - caster.pos.z).abs() < 1.0e-5,
                "blob XZ follows the actor"
            );
            assert!(
                (centre.y - (caster.pos.y + GROUND_SHADOW_LIFT)).abs() < 1.0e-5,
                "blob height follows the surface the actor stands on"
            );
        }
        // The airborne caster contributed nothing.
        let airborne = &casters[2];
        assert!(
            buf.verts
                .iter()
                .all(|v| (v.position.x - airborne.pos.x).abs() > 1.0),
            "an airborne actor must not cast a blob"
        );

        // Nobody grounded: nothing to draw, so the pass skips its call entirely.
        let (empty, no_ranges, none) = submit_shadows(&casters[2..]);
        assert_eq!(none, 0);
        assert!(empty.indices.is_empty());
        assert!(no_ranges.is_empty(), "an empty buffer has no ranges");

        // Hostile or degenerate footprints are dropped rather than baked in.
        let (hostile, hostile_ranges, hostile_count) = submit_shadows(&[
            ShadowCaster {
                pos: Vec3::new(f32::NAN, 0.0, 0.0),
                ..casters[0]
            },
            ShadowCaster {
                scale: Vec3::new(0.0, 1.0, 1.0),
                ..casters[0]
            },
            ShadowCaster {
                scale: Vec3::new(1.0, 1.0, -1.0),
                ..casters[0]
            },
            ShadowCaster {
                yaw: f32::INFINITY,
                ..casters[0]
            },
        ]);
        assert_eq!(hostile_count, 0);
        assert!(hostile.verts.is_empty());
        assert!(hostile_ranges.is_empty());
    }

    /// A mixed crowd needs both shader modes, so it costs exactly two calls over
    /// one buffer, plus the property the draw loop relies on: the ranges tile the
    /// index buffer, with no gap and no overlap, and each range holds only its
    /// own kind's blobs.
    #[test]
    fn mixed_crowd_submits_one_range_per_kind() {
        let casters = [
            character_at(0.0, 0.0, 0.0),
            character_at(1.0, 0.0, 0.0),
            vehicle_at(5.0, 0.0, 5.0),
        ];
        let (buf, ranges, written) = submit_shadows(&casters);
        assert_eq!(written, 3);
        assert_eq!(buf.verts.len(), 12);
        assert_eq!(buf.indices.len(), 18);
        assert_eq!(
            ranges,
            [
                ShadowRange {
                    kind: ShadowKind::Character,
                    start: 0,
                    count: 12,
                },
                ShadowRange {
                    kind: ShadowKind::Vehicle,
                    start: 12,
                    count: 6,
                },
            ],
            "characters first, then vehicles, tiling the buffer"
        );
        let mut next = 0;
        for range in &ranges {
            assert_eq!(range.start, next, "ranges must not overlap or skip");
            next += range.count;
        }
        assert_eq!(next as usize, buf.indices.len());

        // What each call binds, and which indices it draws: the walkers in the
        // character mode over the first index window, the car in vehicle mode
        // over the second. This is the value that reaches `u_shadow_type`.
        assert_eq!(
            shadow_draw_params(ranges[0]),
            (1, 0, 12),
            "walkers bind the on-foot mode"
        );
        assert_eq!(
            shadow_draw_params(ranges[1]),
            (0, 12, 18),
            "the car binds the vehicle mode"
        );

        // The character range covers exactly the two walkers (four corners each).
        let characters = &buf.verts[0..8];
        assert!((blob_centre(&characters[0..4]).x - 0.0).abs() < 1.0e-5);
        assert!((blob_centre(&characters[4..8]).x - 1.0).abs() < 1.0e-5);
        // The vehicle range covers exactly the car, on its own footprint.
        let vehicle = &buf.verts[8..12];
        let centre = blob_centre(vehicle);
        assert!((centre.x - 5.0).abs() < 1.0e-5);
        assert!((centre.z - 5.0).abs() < 1.0e-5);
        let (x_span, z_span) = shadow_spans(vehicle);
        assert!(
            (x_span - 2.7).abs() < 1.0e-5 && (z_span - 5.3).abs() < 1.0e-5,
            "a car blob is 2.7 x 5.3 m, not a walker footprint: {x_span} x {z_span}"
        );
    }

    /// Vehicles are submitted in the shader's vehicle mode with the vehicle
    /// footprint, and the range — not the caster — is what the draw loop reads
    /// its `u_shadow_type` from, so the mode is pinned where it is bound.
    #[test]
    fn vehicle_shadow_casters_draw_in_vehicle_mode() {
        assert_eq!(ShadowKind::Vehicle.shader_type(), 0);
        assert_eq!(ShadowKind::Character.shader_type(), 1);
        // The numbers, not the alias: a footprint that shrank to a walker's
        // would still satisfy `footprint() == VEHICLE_SHADOW_SCALE` while the
        // car rendered with two giant feet.
        assert_eq!(ShadowKind::Vehicle.footprint(), Vec3::new(1.35, 1.0, 2.65));
        assert_eq!(ShadowKind::Character.footprint(), Vec3::new(0.52, 1.0, 0.62));
        assert_eq!(ShadowKind::ALL, [ShadowKind::Character, ShadowKind::Vehicle]);

        let casters = [vehicle_at(2.0, 0.0, 5.0), vehicle_at(-7.0, 0.4, 1.0)];
        let (buf, ranges, written) = submit_shadows(&casters);
        assert_eq!(written, 2);
        assert_eq!(ranges.len(), 1);
        assert_eq!(
            ranges[0].kind.shader_type(),
            0,
            "the range carries the mode the draw binds"
        );
        assert_eq!(ranges[0].count, 12);
        // Each blob sits on its own car, at its own road height.
        for (blob, caster) in buf.verts.chunks(4).zip(&casters) {
            let centre = blob_centre(blob);
            assert!((centre.x - caster.pos.x).abs() < 1.0e-5);
            assert!((centre.z - caster.pos.z).abs() < 1.0e-5);
            assert!((centre.y - (caster.pos.y + GROUND_SHADOW_LIFT)).abs() < 1.0e-5);
            let (x_span, z_span) = shadow_spans(blob);
            assert!((x_span - 2.7).abs() < 1.0e-5);
            assert!((z_span - 5.3).abs() < 1.0e-5);
        }
    }

    /// A vehicle that is not grounded casts nothing, and it grounds against its
    /// own threshold rather than the walker's — the two are different questions.
    #[test]
    fn airborne_vehicle_casts_nothing_and_grounds_on_its_own_threshold() {
        let airborne = ShadowCaster {
            grounded: false,
            ..vehicle_at(1.0, 2.0, 1.0)
        };
        let (buf, ranges, written) = submit_shadows(&[airborne]);
        assert_eq!(written, 0);
        assert!(ranges.is_empty());
        assert!(buf.indices.is_empty());

        // A poisoned contact patch is dropped by the same policy as a walker's.
        let poisoned = ShadowCaster {
            pos: Vec3::new(f32::NAN, 0.0, 0.0),
            ..vehicle_at(1.0, 0.0, 1.0)
        };
        assert_eq!(submit_shadows(&[poisoned]).2, 0);

        // Suspension breathing (a metre per second of body motion) is contact;
        // a real launch is not.
        let patch = Vec3::new(1.0, 0.0, 1.0);
        assert!(vehicle_is_grounded(patch, Vec3::new(0.0, 1.2, 0.0)));
        assert!(!vehicle_is_grounded(patch, Vec3::new(0.0, 3.0, 0.0)));
        assert!(!vehicle_is_grounded(patch, Vec3::new(0.0, -9.0, 0.0)));
        assert!(!vehicle_is_grounded(
            Vec3::new(f32::NAN, 0.0, 0.0),
            Vec3::ZERO
        ));
        // The vehicle bound is deliberately looser than the walker's, and that
        // difference is the point: the same 1.2 m/s is a fall for a person.
        assert!(!actor_is_grounded(patch, Vec3::new(0.0, 1.2, 0.0)));
        assert!(vehicle_is_grounded(patch, Vec3::new(0.0, 1.2, 0.0)));
    }

    /// The footprint reaches the vertices: a long, thin blob turns with its
    /// body instead of staying axis-aligned.
    #[test]
    fn ground_shadow_blob_follows_its_actor_yaw() {
        let caster = ShadowCaster {
            scale: Vec3::new(0.5, 1.0, 1.5),
            ..character_at(4.0, 0.0, -6.0)
        };

        let (forward, _, _) = submit_shadows(&[caster]);
        let (x_span, z_span) = shadow_spans(&forward.verts);
        assert!((x_span - 1.0).abs() < 1.0e-5, "x half-extent 0.5");
        assert!((z_span - 3.0).abs() < 1.0e-5, "z half-extent 1.5");

        let (turned, _, _) = submit_shadows(&[ShadowCaster {
            yaw: std::f32::consts::FRAC_PI_2,
            ..caster
        }]);
        let (x_span, z_span) = shadow_spans(&turned.verts);
        assert!(
            (x_span - 3.0).abs() < 1.0e-5 && (z_span - 1.0).abs() < 1.0e-5,
            "a quarter turn swaps the footprint axes: {x_span} x {z_span}"
        );
    }

    /// The arbitration the frame driver applies to each walker: a walking bob is
    /// on the ground, a fall is not, and a poisoned position never is.
    #[test]
    fn actor_grounding_policy_separates_walking_from_falling() {
        assert!(actor_is_grounded(Vec3::new(1.0, 0.0, 2.0), Vec3::ZERO));
        assert!(actor_is_grounded(
            Vec3::new(1.0, 0.0, 2.0),
            Vec3::new(0.0, 0.3, 0.0)
        ));
        assert!(!actor_is_grounded(
            Vec3::new(1.0, 3.0, 2.0),
            Vec3::new(0.0, -5.0, 0.0)
        ));
        assert!(!actor_is_grounded(
            Vec3::new(f32::NAN, 0.0, 0.0),
            Vec3::ZERO
        ));
        assert!(!actor_is_grounded(
            Vec3::new(1.0, f32::INFINITY, 0.0),
            Vec3::ZERO
        ));
    }

    /// The upload table for each source kind must be exactly the set of names
    /// that source's GLSL declares.
    ///
    /// This is the anti-drift pin for the silent-wrong-image class: the
    /// HLSL-derived goldens put every uniform in a UBO block instance, a bare
    /// name then resolves to `-1`, `set_uniform_*` writes nothing and the pass
    /// draws with mode 0 and intensity 0 without a single GL error. Asserted
    /// against the *declared* names parsed out of the GLSL, not against a second
    /// hand-written list, so renaming a cbuffer or adding a uniform cannot leave
    /// the uploader behind.
    #[test]
    fn shadow_upload_names_match_the_declared_glsl_for_each_source() {
        use std::collections::BTreeSet;

        for kind in [
            shader::ShaderSourceKind::RustConstant,
            shader::ShaderSourceKind::HlslDerived,
        ] {
            let uniforms = shadow_upload_uniforms(kind);
            let table: BTreeSet<&str> = [uniforms.model, uniforms.view, uniforms.proj,
                uniforms.intensity, uniforms.kind]
                .into_iter()
                .collect();
            assert_eq!(table.len(), 5, "{kind:?}: the five names must be distinct");

            let (vertex, fragment) = shader::ground_shadow_sources_for(kind);
            // Each stage is validated on its own. `validate_program` also links
            // the stages by varying name, and the derived pair deliberately
            // renames varyings between stages (`out_var_TEXCOORD0`), so linking
            // would fail here for a reason that has nothing to do with uniforms.
            // A per-stage parse yields the declared names in the form
            // `glGetUniformLocation` takes them, which is exactly the form the
            // uploader hands to `set_uniform_*`.
            let declared: BTreeSet<String> = [
                (vertex, ow_render::ShaderStage::Vertex),
                (fragment, ow_render::ShaderStage::Fragment),
            ]
            .into_iter()
            .flat_map(|(source, stage)| {
                shader::validate_glsl(source, stage)
                    .unwrap_or_else(|error| panic!("{kind:?} {stage:?}: {error}"))
                    .uniform_location_names()
            })
            .collect();
            let declared: BTreeSet<&str> = declared.iter().map(String::as_str).collect();
            // Both directions, each named, because the two failures mean
            // different things: a name the GLSL does not declare resolves to
            // location -1 and writes nothing (the silent-wrong-image bug), while
            // a declared name the uploader never sets stays at its GL default and
            // draws black/zero. Neither ground-shadow interface has std140
            // padding members (`_sky_pad0`-style members belong to the sky and
            // downsample ports, not this pair); if one ever appears here, exclude
            // it by name with a comment — never by loosening this comparison.
            let not_declared: Vec<&str> = table.difference(&declared).copied().collect();
            let never_uploaded: Vec<&str> = declared.difference(&table).copied().collect();
            assert!(
                not_declared.is_empty(),
                "{kind:?}: the uploader names {not_declared:?}, which this GLSL does not \
                 declare — every lookup returns -1 and writes nothing"
            );
            assert!(
                never_uploaded.is_empty(),
                "{kind:?}: this GLSL declares {never_uploaded:?}, which the uploader never \
                 sets — those uniforms keep their GL defaults"
            );

            match kind {
                shader::ShaderSourceKind::RustConstant => {
                    assert!(
                        table.iter().all(|name| !name.contains('.')),
                        "the 130 constants declare plain uniforms: {table:?}"
                    );
                    assert!(vertex.starts_with("#version 130"));
                }
                shader::ShaderSourceKind::HlslDerived => {
                    assert!(
                        table.iter().all(|name| name.contains('.')),
                        "a UBO member is addressed as block.member, and a bare name \
                         resolves to -1: {table:?}"
                    );
                    assert!(vertex.starts_with("#version 450"));
                    let rust = shader::GROUND_SHADOW_UNIFORMS_RUST;
                    for bare in [rust.model, rust.view, rust.proj, rust.intensity, rust.kind] {
                        assert!(
                            !table.contains(bare),
                            "{bare} must not survive as a bare name on the derived source"
                        );
                    }
                }
            }
        }
    }

    /// The draw uploads through the table for the source it was built from.
    #[test]
    fn shadow_uploads_follow_the_selected_source_kind() {
        use shader::ShaderSourceKind::{HlslDerived, RustConstant};

        // The version gate itself: what a driver would justify, before the
        // shipped arm switch has its say.
        assert_eq!(
            shadow_upload_uniforms(shader::ground_shadow_gate("4.6.0")),
            &shader::GROUND_SHADOW_UNIFORMS_HLSL
        );
        assert_eq!(
            shadow_upload_uniforms(shader::ground_shadow_gate("3.3.0 (Core Profile)")),
            &shader::GROUND_SHADOW_UNIFORMS_RUST
        );
        // A driver string that says nothing must keep the constants.
        assert_eq!(
            shadow_upload_uniforms(shader::ground_shadow_gate("")),
            &shader::GROUND_SHADOW_UNIFORMS_RUST
        );

        // The shipped selector is the driver gate now that the arm is enabled:
        // a 4.5+ driver gets the derived names (which the pass uploads through
        // the std140 blocks), everything below that floor keeps the Rust ones.
        for version in ["4.6.0", "4.5.0", "4.5"] {
            assert_eq!(
                shadow_upload_uniforms(shader::select_ground_shadow_program(version)),
                &shader::GROUND_SHADOW_UNIFORMS_HLSL,
                "{version:?}: a 4.5+ driver can compile the derived pair"
            );
        }
        for version in ["4.4.0 ATI", "3.3.0 (Core Profile)", ""] {
            assert_eq!(
                shadow_upload_uniforms(shader::select_ground_shadow_program(version)),
                &shader::GROUND_SHADOW_UNIFORMS_RUST,
                "{version:?}: the derived pair is GLSL 450, so it must not be selected"
            );
        }

        // Both arms exist and differ in every name: collapsing them (the exact
        // bug this test exists for) fails here before any GL call.
        let rust = shadow_upload_uniforms(RustConstant);
        let hlsl = shadow_upload_uniforms(HlslDerived);
        for (bare, qualified) in [
            (rust.model, hlsl.model),
            (rust.view, hlsl.view),
            (rust.proj, hlsl.proj),
            (rust.intensity, hlsl.intensity),
            (rust.kind, hlsl.kind),
        ] {
            assert_ne!(bare, qualified, "both arms must name their own source");
        }
    }

    /// The `(name, value)` pairs the draw emits, recorded without a GL context.
    ///
    /// Written this way because asserting `GROUND_SHADOW_INTENSITY == 0.78` proves
    /// nothing about the frame: inlining `0.7` at the call site keeps such a pin
    /// green. The plan carries the value each `set_uniform_*` would receive, so a
    /// wrong argument at `draw_ground_shadows`'s call site fails here — verified
    /// by mutating the argument, not the constant (`left: Float("u_shadow_intensity",
    /// 0.7)` against `right: Float("u_shadow_intensity", 0.78)`).
    #[test]
    fn ground_shadow_uploads_record_the_names_and_values_the_draw_emits() {
        // Distinct, non-default matrices so a swapped or dropped value cannot pass.
        let mut proj = Mat4::IDENTITY;
        proj.m[0] = 7.5;
        let mut view = Mat4::IDENTITY;
        view.m[5] = -3.25;

        for kind in [
            shader::ShaderSourceKind::RustConstant,
            shader::ShaderSourceKind::HlslDerived,
        ] {
            let plan = ground_shadow_uploads(kind, &proj, &view);
            let names = shadow_upload_uniforms(kind);
            assert_eq!(
                plan.setup,
                [
                    ShadowUpload::Mat4(names.proj, proj),
                    ShadowUpload::Mat4(names.view, view),
                    ShadowUpload::Float(names.intensity, GROUND_SHADOW_INTENSITY),
                ],
                "{kind:?}: projection, then view, then intensity"
            );
            assert_eq!(
                plan.model,
                ShadowUpload::Mat4(names.model, Mat4::IDENTITY),
                "{kind:?}: the blob transform is baked into the vertices"
            );
            assert_eq!(plan.kind, names.kind, "{kind:?}: the per-range mode name");
            assert_eq!(
                plan.setup[2],
                ShadowUpload::Float(names.intensity, 0.78),
                "{kind:?}: the strength the pass has always used"
            );
        }

        // The two arms must record different names; a plan that ignores its kind
        // is the drift this pair of pins exists for.
        let rust = ground_shadow_uploads(shader::ShaderSourceKind::RustConstant, &proj, &view);
        let hlsl = ground_shadow_uploads(shader::ShaderSourceKind::HlslDerived, &proj, &view);
        assert_ne!(rust.setup, hlsl.setup);
        assert_ne!(rust.model, hlsl.model);
        assert_ne!(rust.kind, hlsl.kind);
    }

    /// The sky upload names are the table's, per arm, and the two arms never
    /// share one: a bare name on the derived source resolves to -1 silently.
    #[test]
    fn sky_upload_names_follow_the_selected_source() {
        use shader::ShaderSourceKind::{HlslDerived, RustConstant};
        for kind in [RustConstant, HlslDerived] {
            assert_eq!(sky_upload_uniforms(kind), shader::sky_dome_uniforms_for(kind));
        }
        let rust = sky_upload_uniforms(RustConstant);
        let hlsl = sky_upload_uniforms(HlslDerived);
        for (bare, qualified) in [
            (rust.view_no_trans, hlsl.view_no_trans),
            (rust.proj, hlsl.proj),
            (rust.sun_dir, hlsl.sun_dir),
            (rust.sun_color, hlsl.sun_color),
            (rust.env_mode, hlsl.env_mode),
        ] {
            assert_ne!(bare, qualified, "both arms must name their own source");
        }
    }

    // -- ground-shadow HLSL arm on the GPU -----------------------------------

    /// Edge of the parity probe's framebuffer, in pixels.
    const SHADOW_PROBE_SIZE: i32 = 256;

    /// Whether the shadow fragment touched a probe pixel.
    ///
    /// The target is cleared to opaque white and the fragment blends a
    /// near-black colour by its alpha, so a channel that fell by more than the
    /// 8-bit rounding band is coverage. The alpha channel is not used: with
    /// `SRC_ALPHA` blending it becomes `1 - a + a²`, which is not monotonic.
    fn shadow_probe_covered(pixel: &[u8; 4]) -> bool {
        pixel[..3].iter().any(|&channel| channel < 247)
    }

    /// Runs the pass's real draw site into `framebuffer` and returns top-down
    /// RGBA8 rows.
    ///
    /// `Renderer::draw_ground_shadows` is the code under test, not a copy of
    /// it: this binds a target, clears it, calls the pass and reads it back.
    unsafe fn probe_shadow_pass(
        renderer: &mut Renderer,
        framebuffer: u32,
        proj: &Mat4,
        view: &Mat4,
    ) -> Vec<[u8; 4]> {
        gl::glBindFramebuffer(gl::GL_FRAMEBUFFER, framebuffer);
        gl::glViewport(0, 0, SHADOW_PROBE_SIZE, SHADOW_PROBE_SIZE);
        gl::glClearColor(1.0, 1.0, 1.0, 1.0);
        gl::glClear(gl::GL_COLOR_BUFFER_BIT);
        renderer.draw_ground_shadows(proj, view);
        gl::glFinish();

        let width = SHADOW_PROBE_SIZE as usize;
        let mut raw = vec![0u8; width * width * 4];
        gl::glReadPixels(
            0,
            0,
            SHADOW_PROBE_SIZE,
            SHADOW_PROBE_SIZE,
            gl::GL_RGBA,
            gl::GL_UNSIGNED_BYTE,
            raw.as_mut_ptr() as *mut _,
        );
        let mut out = vec![[0u8; 4]; width * width];
        for y in 0..width {
            for x in 0..width {
                let source = ((width - 1 - y) * width + x) * 4;
                out[y * width + x] =
                    [raw[source], raw[source + 1], raw[source + 2], raw[source + 3]];
            }
        }
        out
    }

    /// Desktop-GL parity oracle for the HLSL-derived ground-shadow arm through
    /// the pass's real draw site.
    ///
    /// Renders the pass's real geometry (both shadow kinds, so both per-range
    /// mode uploads run) with `Renderer::draw_ground_shadows` for both source
    /// pairs: the Rust `#version 130` constants addressed by `glUniform*`, and
    /// the `#version 450` goldens addressed through their std140 uniform
    /// blocks. The derived image must have the same coverage and the same
    /// colour on every covered pixel: this is the GPU comparison the decision
    /// to enable the arm rests on.
    #[test]
    #[ignore = "requires a GPU and a desktop session"]
    fn hlsl_ground_shadow_arm_matches_the_rust_constant_through_the_pass() {
        use shader::ShaderSourceKind;

        let window = ow_platform::NativeWindow::from_config(&ow_platform::WindowConfig {
            title: "ferge-prologue ground-shadow parity probe".to_string(),
            width: SHADOW_PROBE_SIZE as u32,
            height: SHADOW_PROBE_SIZE as u32,
            visible: false,
            ..ow_platform::WindowConfig::default()
        })
        .expect("hidden window");
        window.init_gl_context().expect("GL context");
        println!(
            "  GL version: {}",
            gl::get_driver_string(gl::GL_VERSION)
        );

        let level = bare_level();
        let mut renderer =
            Renderer::new(SHADOW_PROBE_SIZE as u32, SHADOW_PROBE_SIZE as u32, &level)
                .expect("renderer");
        // One caster per kind: the pass then issues two draws, and the second
        // only draws correctly if the per-range mode reached the program.
        let casters = [
            ShadowCaster {
                pos: Vec3::new(-1.6, 0.0, 0.4),
                yaw: 0.3,
                scale: ShadowKind::Character.footprint(),
                kind: ShadowKind::Character,
                grounded: true,
            },
            ShadowCaster {
                pos: Vec3::new(1.2, 0.0, -0.3),
                yaw: -0.4,
                scale: ShadowKind::Vehicle.footprint(),
                kind: ShadowKind::Vehicle,
                grounded: true,
            },
        ];
        assert_eq!(renderer.build_ground_shadows(&casters), 2);
        assert_eq!(renderer.shadow_ranges.len(), 2, "one range per kind");

        let proj = Mat4::perspective(60f32.to_radians(), 1.0, 0.1, 10.0);
        let view = Mat4::look_at(Vec3::new(0.0, 4.0, 5.0), Vec3::ZERO, Vec3::UP);

        unsafe {
            let mut framebuffer = 0u32;
            gl::glGenFramebuffers(1, &mut framebuffer);
            gl::glBindFramebuffer(gl::GL_FRAMEBUFFER, framebuffer);
            let mut color = 0u32;
            gl::glGenTextures(1, &mut color);
            gl::glBindTexture(gl::GL_TEXTURE_2D, color);
            gl::glTexImage2D(
                gl::GL_TEXTURE_2D,
                0,
                gl::GL_RGBA as i32,
                SHADOW_PROBE_SIZE,
                SHADOW_PROBE_SIZE,
                0,
                gl::GL_RGBA,
                gl::GL_UNSIGNED_BYTE,
                std::ptr::null(),
            );
            gl::glTexParameteri(gl::GL_TEXTURE_2D, gl::GL_TEXTURE_MIN_FILTER, gl::GL_NEAREST as i32);
            gl::glTexParameteri(gl::GL_TEXTURE_2D, gl::GL_TEXTURE_MAG_FILTER, gl::GL_NEAREST as i32);
            gl::glFramebufferTexture2D(
                gl::GL_FRAMEBUFFER,
                gl::GL_COLOR_ATTACHMENT0,
                gl::GL_TEXTURE_2D,
                color,
                0,
            );
            assert_eq!(
                gl::glCheckFramebufferStatus(gl::GL_FRAMEBUFFER),
                gl::GL_FRAMEBUFFER_COMPLETE,
                "the probe target must be complete"
            );
            gl::glDisable(gl::GL_DEPTH_TEST);
            gl::glDisable(gl::GL_BLEND);
            gl::glDisable(gl::GL_CULL_FACE);

            // Reference: the Rust constant arm, uploaded by name.
            let (rust_vertex, rust_fragment) =
                shader::ground_shadow_sources_for(ShaderSourceKind::RustConstant);
            renderer.shadow = GlProgram::from_source(rust_vertex, rust_fragment)
                .expect("the Rust ground-shadow pair compiles");
            renderer.shadow_source = ShaderSourceKind::RustConstant;
            renderer.shadow_blocks = None;
            let reference = probe_shadow_pass(&mut renderer, framebuffer, &proj, &view);

            // Candidate: the derived pair, uploaded through its uniform blocks.
            let (derived_vertex, derived_fragment) =
                shader::ground_shadow_sources_for(ShaderSourceKind::HlslDerived);
            renderer.shadow = GlProgram::from_source(derived_vertex, derived_fragment)
                .expect("the HLSL-derived ground-shadow pair compiles");
            renderer.shadow_source = ShaderSourceKind::HlslDerived;
            renderer.shadow.bind();
            renderer.shadow_blocks = Some(
                GroundShadowBlocks::new(&renderer.shadow).expect("the derived blocks bind"),
            );
            let candidate = probe_shadow_pass(&mut renderer, framebuffer, &proj, &view);

            let reference_covered: Vec<bool> =
                reference.iter().map(shadow_probe_covered).collect();
            let candidate_covered: Vec<bool> =
                candidate.iter().map(shadow_probe_covered).collect();
            let reference_count = reference_covered.iter().filter(|c| **c).count();
            let candidate_count = candidate_covered.iter().filter(|c| **c).count();
            let missing = reference_covered
                .iter()
                .zip(&candidate_covered)
                .filter(|(reference, candidate)| **reference && !**candidate)
                .count();
            let extra = reference_covered
                .iter()
                .zip(&candidate_covered)
                .filter(|(reference, candidate)| !**reference && **candidate)
                .count();
            let mut sum = 0.0f64;
            let mut count = 0usize;
            for (index, (reference, candidate)) in reference.iter().zip(&candidate).enumerate() {
                if !reference_covered[index] && !candidate_covered[index] {
                    continue;
                }
                for channel in 0..3 {
                    sum += (reference[channel] as f64 - candidate[channel] as f64).abs();
                }
                count += 3;
            }
            let mae = sum / count.max(1) as f64;
            println!(
                "  ground-shadow pass parity (derived UBO vs Rust glUniform): MAE {mae:.6} | \
                 coverage rust {reference_count} px, hlsl {candidate_count} px, missing \
                 {missing}, extra {extra}"
            );
            assert!(
                reference_count > 200,
                "the probe must cover a real area: {reference_count} px"
            );
            assert_eq!(candidate_count, reference_count, "the arms must cover the same area");
            assert_eq!(missing, 0, "pixels the Rust arm drew and the derived arm did not");
            assert_eq!(extra, 0, "pixels the derived arm drew and the Rust arm did not");
            assert_eq!(mae, 0.0, "the derived program must reproduce the Rust image exactly");

            let error = gl::glGetError();
            assert_eq!(error, 0, "GL error {error:#x}");

            gl::glBindFramebuffer(gl::GL_FRAMEBUFFER, 0);
            gl::glDeleteFramebuffers(1, &framebuffer);
            gl::glDeleteTextures(1, &color);
        }
    }

    // -- sky-dome HLSL arm on the GPU ----------------------------------------

    /// Edge of the sky parity probe's framebuffer, in pixels.
    const SKY_PROBE_SIZE: i32 = 256;

    /// What one sky parity comparison measured.
    #[derive(Clone, Copy, Debug)]
    struct SkyParity {
        /// Mean absolute difference over the three colour channels.
        mae: f64,
        /// Largest single-channel difference, 0-255.
        worst_channel: i32,
        /// Pixels whose colour is not identical.
        differing_pixels: usize,
    }

    /// Compares two top-down RGBA8 images over their colour channels.
    ///
    /// The dome covers every pixel (its depth trick writes the far plane and
    /// the disc closes the hemisphere), so there is no coverage set to exclude:
    /// every pixel is compared, and alpha is not (both arms write 1.0).
    fn sky_parity(reference: &[[u8; 4]], candidate: &[[u8; 4]]) -> SkyParity {
        assert_eq!(reference.len(), candidate.len(), "probes must be the same size");
        let mut sum = 0f64;
        let mut worst_channel = 0i32;
        let mut differing_pixels = 0usize;
        for (reference, candidate) in reference.iter().zip(candidate) {
            let mut differs = false;
            for channel in 0..3 {
                let difference = (reference[channel] as i32 - candidate[channel] as i32).abs();
                differs |= difference != 0;
                worst_channel = worst_channel.max(difference);
                sum += difference as f64;
            }
            if differs {
                differing_pixels += 1;
            }
        }
        SkyParity {
            mae: sum / (reference.len() * 3).max(1) as f64,
            worst_channel,
            differing_pixels,
        }
    }

    /// Runs the pass's real sky draw into `framebuffer` and returns top-down
    /// RGBA8 rows.
    ///
    /// `Renderer::draw_sky` is the code under test, not a copy of it.
    unsafe fn probe_sky_pass(
        renderer: &mut Renderer,
        framebuffer: u32,
        proj: &Mat4,
        view: &Mat4,
        env: Env,
    ) -> Vec<[u8; 4]> {
        gl::glBindFramebuffer(gl::GL_FRAMEBUFFER, framebuffer);
        gl::glViewport(0, 0, SKY_PROBE_SIZE, SKY_PROBE_SIZE);
        gl::glDisable(gl::GL_DEPTH_TEST);
        gl::glDisable(gl::GL_BLEND);
        gl::glClearColor(0.0, 0.0, 0.0, 1.0);
        gl::glClear(gl::GL_COLOR_BUFFER_BIT);
        renderer.draw_sky(proj, view, env);
        gl::glFinish();

        let width = SKY_PROBE_SIZE as usize;
        let mut raw = vec![0u8; width * width * 4];
        gl::glReadPixels(
            0,
            0,
            SKY_PROBE_SIZE,
            SKY_PROBE_SIZE,
            gl::GL_RGBA,
            gl::GL_UNSIGNED_BYTE,
            raw.as_mut_ptr() as *mut _,
        );
        let mut out = vec![[0u8; 4]; width * width];
        for y in 0..width {
            for x in 0..width {
                let source = ((width - 1 - y) * width + x) * 4;
                out[y * width + x] =
                    [raw[source], raw[source + 1], raw[source + 2], raw[source + 3]];
            }
        }
        out
    }

    /// Desktop-GL parity oracle for the HLSL-derived sky-dome arm through the
    /// pass's real draw site.
    ///
    /// Draws the real dome with `Renderer::draw_sky` for both source pairs and
    /// all three environment modes: the Rust `#version 130` constants addressed
    /// by `glUniform*`, and the `#version 450` goldens addressed through their
    /// std140 blocks. The derived image must reproduce the Rust image exactly.
    /// The negative controls re-draw the same derived program with a different
    /// environment (and, outside the flat vault mode, a narrower projection):
    /// if the upload path were disconnected the shader would read one fixed
    /// state and those images could not move.
    #[test]
    #[ignore = "requires a GPU and a desktop session"]
    fn hlsl_sky_dome_arm_matches_the_rust_constant_through_the_pass() {
        use shader::ShaderSourceKind;

        let window = ow_platform::NativeWindow::from_config(&ow_platform::WindowConfig {
            title: "ferge-prologue sky-dome parity probe".to_string(),
            width: SKY_PROBE_SIZE as u32,
            height: SKY_PROBE_SIZE as u32,
            visible: false,
            ..ow_platform::WindowConfig::default()
        })
        .expect("hidden window");
        window.init_gl_context().expect("GL context");
        println!("  GL version: {}", gl::get_driver_string(gl::GL_VERSION));

        let level = bare_level();
        let mut renderer =
            Renderer::new(SKY_PROBE_SIZE as u32, SKY_PROBE_SIZE as u32, &level)
                .expect("renderer");

        let proj = Mat4::perspective(60f32.to_radians(), 1.0, 0.1, 900.0);
        // A rotated, translated camera so the view matrix is not a diagonal
        // special case: the vertex arm's whole job is this product.
        let view = Mat4::look_at(
            Vec3::new(2.0, 3.0, 5.0),
            Vec3::new(0.0, 3.0, 0.0),
            Vec3::UP,
        );

        unsafe {
            let mut framebuffer = 0u32;
            gl::glGenFramebuffers(1, &mut framebuffer);
            gl::glBindFramebuffer(gl::GL_FRAMEBUFFER, framebuffer);
            let mut color = 0u32;
            gl::glGenTextures(1, &mut color);
            gl::glBindTexture(gl::GL_TEXTURE_2D, color);
            gl::glTexImage2D(
                gl::GL_TEXTURE_2D,
                0,
                gl::GL_RGBA as i32,
                SKY_PROBE_SIZE,
                SKY_PROBE_SIZE,
                0,
                gl::GL_RGBA,
                gl::GL_UNSIGNED_BYTE,
                std::ptr::null(),
            );
            gl::glTexParameteri(gl::GL_TEXTURE_2D, gl::GL_TEXTURE_MIN_FILTER, gl::GL_NEAREST as i32);
            gl::glTexParameteri(gl::GL_TEXTURE_2D, gl::GL_TEXTURE_MAG_FILTER, gl::GL_NEAREST as i32);
            gl::glFramebufferTexture2D(
                gl::GL_FRAMEBUFFER,
                gl::GL_COLOR_ATTACHMENT0,
                gl::GL_TEXTURE_2D,
                color,
                0,
            );
            assert_eq!(
                gl::glCheckFramebufferStatus(gl::GL_FRAMEBUFFER),
                gl::GL_FRAMEBUFFER_COMPLETE,
                "the probe target must be complete"
            );
            gl::glDisable(gl::GL_DEPTH_TEST);
            gl::glDisable(gl::GL_BLEND);
            gl::glDisable(gl::GL_CULL_FACE);

            for env in [Env::BlizzardDusk, Env::BlizzardDay, Env::VaultInterior] {
                // Reference: the Rust constant arm, uploaded by name.
                let (rust_vertex, rust_fragment) =
                    shader::sky_dome_sources_for(ShaderSourceKind::RustConstant);
                renderer.sky = GlProgram::from_source(rust_vertex, rust_fragment)
                    .expect("the Rust sky pair compiles");
                renderer.sky_source = ShaderSourceKind::RustConstant;
                renderer.sky_blocks = None;
                let reference = probe_sky_pass(&mut renderer, framebuffer, &proj, &view, env);

                // Candidate: the derived pair, uploaded through its blocks.
                let (derived_vertex, derived_fragment) =
                    shader::sky_dome_sources_for(ShaderSourceKind::HlslDerived);
                renderer.sky = GlProgram::from_source(derived_vertex, derived_fragment)
                    .expect("the HLSL-derived sky pair compiles");
                renderer.sky_source = ShaderSourceKind::HlslDerived;
                renderer.sky.bind();
                renderer.sky_blocks = Some(
                    SkyBlocks::new(&renderer.sky).expect("the derived sky blocks bind"),
                );
                let candidate = probe_sky_pass(&mut renderer, framebuffer, &proj, &view, env);

                let parity = sky_parity(&reference, &candidate);
                println!(
                    "  [{env:?}] sky-dome pass parity (derived UBO vs Rust glUniform): MAE {:.6} | \
                     worst channel delta {} | differing pixels {} / {}",
                    parity.mae,
                    parity.worst_channel,
                    parity.differing_pixels,
                    reference.len()
                );
                assert_eq!(
                    parity.worst_channel, 0,
                    "[{env:?}] the derived program must reproduce the Rust image exactly"
                );
                if env != Env::VaultInterior {
                    assert!(
                        reference.iter().any(|pixel| *pixel != reference[0]),
                        "[{env:?}] the probe image must vary or exact equality proves nothing"
                    );
                }

                // Negative control 1 (params block): the same derived program
                // drawn with another environment must move. If the upload were
                // disconnected the shader would read one fixed state and both
                // probes would be identical.
                let other_env = match env {
                    Env::BlizzardDusk => Env::VaultInterior,
                    _ => Env::BlizzardDusk,
                };
                let moved =
                    sky_parity(&reference, &probe_sky_pass(&mut renderer, framebuffer, &proj, &view, other_env));
                println!(
                    "  [{env:?}] [{other_env:?} control] sky vs Rust: MAE {:.6} | differing pixels {} / {}",
                    moved.mae,
                    moved.differing_pixels,
                    reference.len()
                );
                assert!(
                    moved.mae > 1.0,
                    "[{env:?}] changing the environment changed almost nothing (MAE {:.6}): \
                     the params upload is not what the shader reads",
                    moved.mae
                );

                // Negative control 2 (frame block): a narrower projection must
                // move the image wherever the sky depends on the ray direction
                // (the vault mode is a flat colour by design).
                if env != Env::VaultInterior {
                    let narrow = Mat4::perspective(30f32.to_radians(), 1.0, 0.1, 900.0);
                    let moved = sky_parity(
                        &reference,
                        &probe_sky_pass(&mut renderer, framebuffer, &narrow, &view, env),
                    );
                    println!(
                        "  [{env:?}] [narrow projection control] sky vs Rust: MAE {:.6} | differing pixels {} / {}",
                        moved.mae,
                        moved.differing_pixels,
                        reference.len()
                    );
                    assert!(
                        moved.mae > 0.05,
                        "[{env:?}] changing the projection changed almost nothing (MAE {:.6}): \
                         the frame upload is not what the shader reads",
                        moved.mae
                    );
                }
            }

            let error = gl::glGetError();
            assert_eq!(error, 0, "GL error {error:#x}");

            gl::glBindFramebuffer(gl::GL_FRAMEBUFFER, 0);
            gl::glDeleteFramebuffers(1, &framebuffer);
            gl::glDeleteTextures(1, &color);
        }
    }

    // -- instanced district PBR HLSL arm on the GPU -------------------------

    /// Edge of the instanced-PBR parity probe's framebuffer, in pixels.
    const PBR_PROBE_SIZE: i32 = 256;

    /// Clear colour the probe treats as "not covered".
    ///
    /// Magenta is not reachable as the opaque shading of any district material
    /// family, so a pixel equal to it is the untouched clear.
    const PBR_PROBE_CLEAR: [u8; 3] = [255, 0, 255];

    /// Whether the district fragment touched a probe pixel.
    fn pbr_probe_covered(pixel: &[u8; 4]) -> bool {
        pixel[..3] != PBR_PROBE_CLEAR
    }

    /// What one instanced-PBR parity comparison measured.
    #[derive(Clone, Copy, Debug)]
    struct DistrictParity {
        /// Mean absolute difference over the colour channels of the covered
        /// union of both arms.
        mae: f64,
        /// Largest single-channel difference, 0-255.
        worst_channel: i32,
        reference_covered: usize,
        candidate_covered: usize,
        missing: usize,
        extra: usize,
    }

    /// Compares two top-down RGBA8 images of the district probe.
    ///
    /// A pixel is compared when either arm covered it, so a pixel one arm
    /// dropped counts in both MAE directions instead of vanishing from the
    /// average. Alpha is not compared: both arms write 1.0.
    fn district_parity(reference: &[[u8; 4]], candidate: &[[u8; 4]]) -> DistrictParity {
        assert_eq!(reference.len(), candidate.len(), "image sizes differ");
        let reference_covered: Vec<bool> = reference.iter().map(pbr_probe_covered).collect();
        let candidate_covered: Vec<bool> = candidate.iter().map(pbr_probe_covered).collect();
        let reference_count = reference_covered.iter().filter(|c| **c).count();
        let candidate_count = candidate_covered.iter().filter(|c| **c).count();
        let missing = reference_covered
            .iter()
            .zip(&candidate_covered)
            .filter(|(reference, candidate)| **reference && !**candidate)
            .count();
        let extra = reference_covered
            .iter()
            .zip(&candidate_covered)
            .filter(|(reference, candidate)| !**reference && **candidate)
            .count();
        let mut sum = 0.0f64;
        let mut count = 0usize;
        let mut worst = 0i32;
        for (index, (reference, candidate)) in reference.iter().zip(candidate).enumerate() {
            if !reference_covered[index] && !candidate_covered[index] {
                continue;
            }
            for channel in 0..3 {
                let delta = (reference[channel] as i32 - candidate[channel] as i32).abs();
                sum += delta as f64;
                worst = worst.max(delta);
                count += 1;
            }
        }
        DistrictParity {
            mae: sum / count.max(1) as f64,
            worst_channel: worst,
            reference_covered: reference_count,
            candidate_covered: candidate_count,
            missing,
            extra,
        }
    }

    /// Runs the pass's real instanced district draw into `framebuffer` and
    /// returns top-down RGBA8 rows.
    ///
    /// `Renderer::draw_district` is the code under test, not a copy of it.
    #[allow(clippy::too_many_arguments)]
    unsafe fn probe_district_pass(
        renderer: &mut Renderer,
        framebuffer: u32,
        plan: &DistrictPlan,
        proj: &Mat4,
        view: &Mat4,
        env: Env,
        camera_pos: Vec3,
        textures: DistrictTextures,
    ) -> Vec<[u8; 4]> {
        gl::glBindFramebuffer(gl::GL_FRAMEBUFFER, framebuffer);
        gl::glViewport(0, 0, PBR_PROBE_SIZE, PBR_PROBE_SIZE);
        gl::glDisable(gl::GL_DEPTH_TEST);
        gl::glDisable(gl::GL_BLEND);
        gl::glDisable(gl::GL_CULL_FACE);
        gl::glClearColor(1.0, 0.0, 1.0, 1.0);
        gl::glClear(gl::GL_COLOR_BUFFER_BIT);
        renderer.draw_district(plan, proj, view, env, camera_pos, textures);
        gl::glFinish();

        let width = PBR_PROBE_SIZE as usize;
        let mut raw = vec![0u8; width * width * 4];
        gl::glReadPixels(
            0,
            0,
            PBR_PROBE_SIZE,
            PBR_PROBE_SIZE,
            gl::GL_RGBA,
            gl::GL_UNSIGNED_BYTE,
            raw.as_mut_ptr() as *mut _,
        );
        let mut out = vec![[0u8; 4]; width * width];
        for y in 0..width {
            for x in 0..width {
                let source = ((width - 1 - y) * width + x) * 4;
                out[y * width + x] =
                    [raw[source], raw[source + 1], raw[source + 2], raw[source + 3]];
            }
        }
        out
    }

    /// Desktop-GL parity oracle for the HLSL-derived instanced district PBR
    /// arm through the pass's real draw site.
    ///
    /// Draws the same planned district frame with `Renderer::draw_district`
    /// for both programs: the Rust `#version 130` pair addressed by
    /// `glUniform*`, and the `#version 450` goldens addressed through their
    /// std140 blocks. The derived image must match the Rust image over the same
    /// coverage. The negative control drops the blocks from the derived
    /// program: its members then read zero, so the image must move.
    #[test]
    #[ignore = "requires a GPU and a desktop session"]
    fn hlsl_pbr_instanced_arm_matches_the_rust_constant_through_the_pass() {
        use shader::ShaderSourceKind;

        let window = ow_platform::NativeWindow::from_config(&ow_platform::WindowConfig {
            title: "ferge-prologue instanced-PBR parity probe".to_string(),
            width: PBR_PROBE_SIZE as u32,
            height: PBR_PROBE_SIZE as u32,
            visible: false,
            ..ow_platform::WindowConfig::default()
        })
        .expect("hidden window");
        window.init_gl_context().expect("GL context");
        println!("  GL version: {}", gl::get_driver_string(gl::GL_VERSION));

        let level = bare_level();
        let mut renderer = Renderer::new(PBR_PROBE_SIZE as u32, PBR_PROBE_SIZE as u32, &level)
            .expect("renderer");
        assert!(
            renderer.pbr_instanced.is_some(),
            "this GPU/driver must expose the instancing entry points"
        );

        // One prototype under all four material families, several instances
        // each, close enough to be on LOD0: several batches, so the per-batch
        // material upload runs repeatedly.
        let mut scene = DistrictScene::new();
        let prototype = scene
            .register_prototype(district_group(LodMetric::Distance, [f32::INFINITY; 3]))
            .expect("prototype");
        for (material_index, material) in DistrictMaterial::ALL.into_iter().enumerate() {
            for instance in 0..4u32 {
                scene.add_object(DistrictObject::new(
                    prototype,
                    material,
                    Mat4::translation(Vec3::new(
                        instance as f32 * 1.5 - 2.25,
                        0.0,
                        5.0 + material_index as f32 * 1.5,
                    )),
                    0,
                ));
            }
        }
        renderer.set_district(scene);

        let camera = CameraView {
            pos: Vec3::new(0.0, 2.5, 0.0),
            look: Vec3::new(0.0, 1.0, 5.0),
            fov_deg: 60.0,
        };
        let proj = Mat4::perspective(camera.fov_deg.to_radians(), 1.0, CAMERA_NEAR, CAMERA_FAR);
        let view = Mat4::look_at(camera.pos, camera.look, Vec3::UP);
        let district_camera =
            DistrictCamera::from_view(&camera, PBR_PROBE_SIZE as u32, PBR_PROBE_SIZE as u32);
        let plan = renderer.district().plan(&district_camera);
        assert!(!plan.batches.is_empty(), "the probe scene must submit batches");
        println!(
            "  probe plan: {} batches, {} instances, {} triangles",
            plan.stats.batches, plan.stats.visible, plan.stats.triangles
        );

        let textures = DistrictTextures {
            street: renderer.water_normal_tex,
            bank: renderer.water_normal_tex,
            realbank: renderer.water_normal_tex,
        };
        let env = Env::BlizzardDusk;

        unsafe {
            let mut framebuffer = 0u32;
            gl::glGenFramebuffers(1, &mut framebuffer);
            gl::glBindFramebuffer(gl::GL_FRAMEBUFFER, framebuffer);
            let mut color = 0u32;
            gl::glGenTextures(1, &mut color);
            gl::glBindTexture(gl::GL_TEXTURE_2D, color);
            gl::glTexImage2D(
                gl::GL_TEXTURE_2D,
                0,
                gl::GL_RGBA as i32,
                PBR_PROBE_SIZE,
                PBR_PROBE_SIZE,
                0,
                gl::GL_RGBA,
                gl::GL_UNSIGNED_BYTE,
                std::ptr::null(),
            );
            gl::glTexParameteri(gl::GL_TEXTURE_2D, gl::GL_TEXTURE_MIN_FILTER, gl::GL_NEAREST as i32);
            gl::glTexParameteri(gl::GL_TEXTURE_2D, gl::GL_TEXTURE_MAG_FILTER, gl::GL_NEAREST as i32);
            gl::glFramebufferTexture2D(
                gl::GL_FRAMEBUFFER,
                gl::GL_COLOR_ATTACHMENT0,
                gl::GL_TEXTURE_2D,
                color,
                0,
            );
            assert_eq!(
                gl::glCheckFramebufferStatus(gl::GL_FRAMEBUFFER),
                gl::GL_FRAMEBUFFER_COMPLETE,
                "the probe target must be complete"
            );

            // Reference: the Rust constant pair, uploaded by name.
            renderer.pbr_instanced =
                Some(district_pbr_program(ShaderSourceKind::RustConstant)
                    .expect("the Rust instanced PBR pair compiles"));
            let reference = probe_district_pass(
                &mut renderer,
                framebuffer,
                &plan,
                &proj,
                &view,
                env,
                camera.pos,
                textures,
            );

            // Candidate: the derived pair, uploaded through its std140 blocks.
            renderer.pbr_instanced = Some(
                district_pbr_program(ShaderSourceKind::HlslDerived)
                    .expect("the HLSL-derived instanced PBR pair compiles"),
            );
            let candidate = probe_district_pass(
                &mut renderer,
                framebuffer,
                &plan,
                &proj,
                &view,
                env,
                camera.pos,
                textures,
            );

            let parity = district_parity(&reference, &candidate);
            println!(
                "  instanced district PBR pass parity (derived UBO vs Rust glUniform): MAE {:.6} | \
                 worst channel delta {} | coverage rust {} px, hlsl {} px, missing {}, extra {}",
                parity.mae,
                parity.worst_channel,
                parity.reference_covered,
                parity.candidate_covered,
                parity.missing,
                parity.extra
            );
            assert!(
                parity.reference_covered > 500,
                "the probe must cover a real area: {} px",
                parity.reference_covered
            );
            assert_eq!(
                parity.candidate_covered, parity.reference_covered,
                "the arms must cover the same area"
            );
            assert_eq!(parity.missing, 0, "pixels the Rust arm drew and the derived arm did not");
            assert_eq!(parity.extra, 0, "pixels the derived arm drew and the Rust arm did not");
            // The PBR port is interface-equivalent, not pixel-equivalent
            // (shaders/hlsl/PbrFragment.hlsl says so): both programs implement
            // the same math, but the two compilers contract FMA and lower
            // `pow` differently, so a handful of 8-bit LSBs is expected. The
            // bound is deliberately tight - two 8-bit steps and a sub-LSB mean -
            // because a wrong block offset or a transposed matrix would move
            // the image by far more.
            assert!(
                parity.mae < 0.5 && parity.worst_channel <= 2,
                "the derived program must reproduce the Rust image within rounding \
                 (MAE {}, worst {})",
                parity.mae,
                parity.worst_channel
            );

            // Negative control: the same derived program with its blocks
            // dropped. Every block member then reads zero, so if the upload is
            // what made parity above, this image must move.
            let mut control = district_pbr_program(ShaderSourceKind::HlslDerived)
                .expect("the HLSL-derived instanced PBR pair compiles");
            control.blocks = None;
            renderer.pbr_instanced = Some(control);
            let unbound = probe_district_pass(
                &mut renderer,
                framebuffer,
                &plan,
                &proj,
                &view,
                env,
                camera.pos,
                textures,
            );
            let moved = district_parity(&reference, &unbound);
            println!(
                "  [blocks unbound control] district PBR vs Rust: MAE {:.6} | coverage {} px",
                moved.mae, moved.candidate_covered
            );
            assert!(
                moved.candidate_covered == 0 || moved.mae > 1.0,
                "the control drew the same image (MAE {:.6}, {} px): the block upload is not \
                 what the shader reads",
                moved.mae,
                moved.candidate_covered
            );

            let error = gl::glGetError();
            assert_eq!(error, 0, "GL error {error:#x}");

            gl::glBindFramebuffer(gl::GL_FRAMEBUFFER, 0);
            gl::glDeleteFramebuffers(1, &framebuffer);
            gl::glDeleteTextures(1, &color);
        }
    }

    /// End-to-end pin of the deferred district path: a thousand instances of
    /// one prototype cost one G-buffer draw (the counter the frame increments
    /// per instanced batch), not a thousand, and the plan is one batch.
    #[test]
    #[ignore = "requires a GPU and a desktop session"]
    fn deferred_district_submits_one_instanced_draw_per_batch() {
        let window = ow_platform::NativeWindow::from_config(&ow_platform::WindowConfig {
            title: "ferge-prologue deferred instancing probe".to_string(),
            width: 256,
            height: 256,
            visible: false,
            ..ow_platform::WindowConfig::default()
        })
        .expect("hidden window");
        window.init_gl_context().expect("GL context");

        let level = bare_level();
        let mut renderer = Renderer::new(256, 256, &level).expect("renderer");
        renderer.use_gpu_deferred = true;

        // 1,000 instances of one prototype, all inside the view and all on the
        // same LOD level, so the plan is exactly one batch.
        let mut scene = DistrictScene::new();
        let prototype = scene
            .register_prototype(district_group(LodMetric::Distance, [f32::INFINITY; 3]))
            .expect("prototype");
        for i in 0..1_000u32 {
            let x = (i % 20) as f32 * 0.4 - 4.0;
            let y = (i / 20) as f32 * 0.05;
            scene.add_object(DistrictObject::new(
                prototype,
                DistrictMaterial::Street,
                Mat4::translation(Vec3::new(x, y, 8.0 + (i % 7) as f32 * 0.5)),
                0,
            ));
        }
        renderer.set_district(scene);

        renderer.render(&CameraView::default(), Env::BlizzardDay, 0, 0, 0);

        let stats = renderer.district_stats();
        assert_eq!(stats.visible, 1_000);
        assert_eq!(stats.culled, 0);
        assert_eq!(stats.batches, 1, "one prototype, material and LOD is one batch");
        let gpu = renderer.gpu_deferred.as_ref().expect("deferred pipeline");
        assert!(
            gpu.supports_instancing(),
            "this GPU/driver must expose the instancing entry points"
        );
        let counts = gpu.last_instanced_draws();
        assert_eq!(counts.batches, 1, "1,000 instances are one G-buffer draw");
        assert_eq!(counts.instances, 1_000);
        // Five static groups, the dynamic actor batch and the district batch;
        // forward overlays do not add to this counter.
        assert!(
            renderer.draw_calls <= 8,
            "1,000 instances cost {} draws",
            renderer.draw_calls
        );
    }

    /// End-to-end pin of the presenter fallback and the supersampling gate.
    ///
    /// The presenter allocation is failed through the test hook (the only way
    /// to hit that arm on a working driver): the deferred composite must then
    /// be told to draw the full window, not the sub-native corner. Also pins
    /// that a >1.0 scale is refused while the forward path is active and
    /// accepted once the deferred composite is.
    #[test]
    #[ignore = "requires a GPU and a desktop session"]
    fn presenter_failure_covers_the_window_and_forward_path_refuses_supersampling() {
        let window = ow_platform::NativeWindow::from_config(&ow_platform::WindowConfig {
            title: "ferge-prologue presenter fallback probe".to_string(),
            width: 256,
            height: 256,
            visible: false,
            ..ow_platform::WindowConfig::default()
        })
        .expect("hidden window");
        window.init_gl_context().expect("GL context");

        let level = bare_level();
        let mut renderer = Renderer::new(256, 256, &level).expect("renderer");

        // Forward path: no composite, so 2.0 is refused and the menu value
        // (read back from the renderer) stays the effective 1.00X.
        assert!(
            !renderer.set_render_scale(2.0),
            "the forward path cannot supersample"
        );
        assert_eq!(renderer.render_scale(), 1.0);

        // Deferred path: the composite resolves 2.0, so it is accepted.
        renderer.use_gpu_deferred = true;
        assert!(renderer.set_render_scale(2.0));
        assert_eq!(renderer.render_scale(), 2.0);

        // Presenter failure at 0.5: the copy surface cannot be allocated, so
        // the composite must present at the window size instead of a corner.
        assert!(renderer.set_render_scale(0.5));
        renderer.force_presenter_failure = true;
        renderer.begin_frame(0);
        renderer.render(&CameraView::default(), Env::BlizzardDay, 0, 0, 0);
        let gpu = renderer.gpu_deferred.as_ref().expect("deferred pipeline");
        assert_eq!(
            gpu.output_size(),
            (256, 256),
            "a failed presenter must fall back to the whole window, not a 128x128 corner"
        );
        assert_eq!(
            (gpu.width(), gpu.height()),
            (128, 128),
            "the scene target stays window x scale"
        );
    }

    /// `NaN <= 0.002` is false, so the early-out alone would upload NaN into GL
    /// state; the tint is sanitised with the same policy.
    #[test]
    fn screen_flash_drops_non_finite_gain_and_tint() {
        assert_eq!(screen_flash_color(f32::NAN, [1.0; 4]), None);
        assert_eq!(screen_flash_color(f32::INFINITY, [1.0; 4]), None);
        assert_eq!(screen_flash_color(0.001, [1.0; 4]), None);
        assert_eq!(screen_flash_color(-1.0, [1.0; 4]), None);
        assert_eq!(screen_flash_color(3.0, [1.0; 4]), Some([1.0, 1.0, 1.0, 1.0]));
        assert_eq!(
            screen_flash_color(0.5, [1.0, 0.5, f32::NAN, 0.8]),
            Some([1.0, 0.5, 0.0, 0.4])
        );
    }

    #[test]
    fn resize_commits_the_new_size_only_after_the_deferred_rebuild() {
        // A minimised window is skipped: no rebuild, no commit.
        let mut rebuilt = false;
        let result = commit_resize(
            (1280, 720),
            (0, 0),
            (0, 0),
            true,
            Some((1280, 720)),
            |_, _| {
                rebuilt = true;
                Ok(())
            },
        );
        assert_eq!(result, Ok(None));
        assert!(!rebuilt);

        // An unchanged size is a no-op.
        let result = commit_resize(
            (1280, 720),
            (1280, 720),
            (1280, 720),
            true,
            Some((1280, 720)),
            |_, _| panic!("unchanged size must not rebuild"),
        );
        assert_eq!(result, Ok(None));

        // A failed recreation keeps the old size, so the app retries.
        let mut attempts = 0;
        let result = commit_resize(
            (1280, 720),
            (1920, 1080),
            (1920, 1080),
            true,
            Some((1280, 720)),
            |w, h| {
                attempts += 1;
                assert_eq!((w, h), (1920, 1080));
                Err("out of memory".to_string())
            },
        );
        assert_eq!(attempts, 1);
        assert_eq!(result, Err("out of memory".to_string()));

        // A successful recreation commits the new size.
        let result = commit_resize(
            (1280, 720),
            (1920, 1080),
            (1920, 1080),
            true,
            Some((1280, 720)),
            |_, _| Ok(()),
        );
        assert_eq!(result, Ok(Some((1920, 1080))));

        // Targets already sized correctly: commit without rebuilding.
        let result = commit_resize(
            (1280, 720),
            (1600, 900),
            (1600, 900),
            true,
            Some((1600, 900)),
            |_, _| panic!("targets already have the requested size"),
        );
        assert_eq!(result, Ok(Some((1600, 900))));

        // Deferred disabled: the viewport follows without touching the
        // unused pipeline.
        let result = commit_resize(
            (1280, 720),
            (1600, 900),
            (1600, 900),
            false,
            None,
            |_, _| panic!("the unused deferred path must not be rebuilt"),
        );
        assert_eq!(result, Ok(Some((1600, 900))));

        // A stale pipeline is rebuilt even when the tracked size already
        // matches, but the size is not re-committed.
        let mut stale_rebuilt = false;
        let result = commit_resize(
            (1280, 720),
            (1280, 720),
            (1280, 720),
            true,
            Some((640, 360)),
            |w, h| {
                stale_rebuilt = true;
                assert_eq!((w, h), (1280, 720));
                Ok(())
            },
        );
        assert!(stale_rebuilt, "a mismatched pipeline must be rebuilt");
        assert_eq!(result, Ok(None));

        // At render scale 0.5 the targets are half the window: a pipeline
        // still at window size is stale and is rebuilt to 640x360 while the
        // committed window size stays 1280x720.
        let mut scaled = None;
        let result = commit_resize(
            (1280, 720),
            (1280, 720),
            (640, 360),
            true,
            Some((1280, 720)),
            |w, h| {
                scaled = Some((w, h));
                Ok(())
            },
        );
        assert_eq!(scaled, Some((640, 360)));
        assert_eq!(result, Ok(None));
    }

    /// The package pin: `0.5` halves the deferred targets, `1.0` is the
    /// identity arm - the target is the window and no presenter pass runs, so
    /// the 1280x720 reference image is exactly today's - and above 1.0 the
    /// target grows past the window while the output stays the window.
    #[test]
    fn render_scale_halves_the_targets_and_is_the_identity_at_one() {
        assert_eq!(scaled_target_size(1280, 720, 0.5), (640, 360));
        assert_eq!(scaled_target_size(1920, 1080, 0.5), (960, 540));
        assert_eq!(effective_target_size((1280, 720), 0.5), (640, 360));
        // Below native the target is the output, so the presenter runs.
        assert_eq!(
            output_size((1280, 720), effective_target_size((1280, 720), 0.5)),
            (640, 360)
        );
        assert!(needs_present((1280, 720), (640, 360)));

        assert_eq!(scaled_target_size(1280, 720, 1.0), (1280, 720));
        assert_eq!(effective_target_size((1280, 720), 1.0), (1280, 720));
        assert!(
            !needs_present((1280, 720), (1280, 720)),
            "1.0 must add no presenter pass: that is what keeps the golden byte-identical"
        );
        assert!(needs_present((1280, 720), (640, 360)));
    }

    #[test]
    fn render_scale_policy_clamps_and_falls_back() {
        // Same policy as `EngineSettings::sanitized`: non-finite falls back to
        // 1.0, everything else clamps to the schema range.
        assert_eq!(sanitize_render_scale(f32::NAN), 1.0);
        assert_eq!(sanitize_render_scale(f32::INFINITY), 1.0);
        assert_eq!(sanitize_render_scale(f32::NEG_INFINITY), 1.0);
        assert_eq!(sanitize_render_scale(0.0), RENDER_SCALE_MIN);
        assert_eq!(sanitize_render_scale(0.1), RENDER_SCALE_MIN);
        assert_eq!(sanitize_render_scale(99.0), RENDER_SCALE_MAX);
        // A hand-edited INI value in range is kept, not snapped.
        assert_eq!(sanitize_render_scale(0.37), 0.37);
        // A degenerate product still gets a usable 1x1 target.
        assert_eq!(scaled_target_size(1, 1, RENDER_SCALE_MIN), (1, 1));
    }

    /// Supersampling is real now: above 1.0 the target follows the scale
    /// instead of being capped at the window, because `GpuDeferred` has an
    /// output size distinct from its targets and resolves the larger target
    /// down to the window at composite time. The presenter must stay bypassed
    /// on that arm - the composite already wrote a window-sized image - and
    /// keep running below native, where the target is the presented image.
    #[test]
    fn effective_render_target_follows_the_scale_and_presents_only_below_native() {
        let window = (1280, 720);
        // 2.0: the target is twice the window, the output is the window.
        let target = effective_target_size(window, 2.0);
        assert_eq!(target, (2560, 1440));
        assert_eq!(output_size(window, target), window);
        assert!(
            !needs_present(window, output_size(window, target)),
            "the supersampled target resolves to the window: no presenter pass"
        );
        // 1.5: the same arm at a non-integer supersample.
        let target = effective_target_size(window, 1.5);
        assert_eq!(target, (1920, 1080));
        assert!(!needs_present(window, output_size(window, target)));
        // Below native the target shrinks and the presenter stretches it.
        for (scale, expected) in [(0.75, (960, 540)), (0.25, (320, 180))] {
            let target = effective_target_size(window, scale);
            assert_eq!(target, expected);
            assert_eq!(output_size(window, target), expected);
            assert!(needs_present(window, output_size(window, target)));
        }
    }

    /// An odd window only loses the half pixel: rounding is to nearest, so
    /// 1279x719 at 0.5 is 640x360, not the 639x359 a truncation would give.
    #[test]
    fn scaled_target_rounds_odd_extents_to_nearest() {
        assert_eq!(scaled_target_size(1279, 719, 0.5), (640, 360));
        assert_eq!(scaled_target_size(1279, 719, 0.25), (320, 180));
        // A product just above a half still rounds up.
        assert_eq!(scaled_target_size(1281, 721, 0.5), (641, 361));
    }

    /// A failed presenter allocation must fall back to the whole window.
    ///
    /// The bug this pins: the failure path reset only the local output, while
    /// the deferred composite kept its target-sized output and wrote a corner
    /// into a window-sized frame (and `present_scaled` was then a no-op).
    #[test]
    fn presenter_failure_falls_back_to_the_full_window_output() {
        let window = (1280, 720);
        let target = effective_target_size(window, 0.5);
        // The presenter exists: the composite stays at the small output and
        // the presenter stretches it.
        assert_eq!(present_output(window, target, true), (640, 360));
        // Allocation failed: the composite itself now covers the window.
        assert_eq!(present_output(window, target, false), window);
        // Native and supersampled frames need no presenter either way.
        assert_eq!(present_output(window, window, false), window);
        assert_eq!(present_output(window, (2560, 1440), false), window);
    }

    /// The presenter's allocation is only accepted with both names non-zero
    /// and a complete framebuffer. A zero framebuffer is the *default*
    /// framebuffer, whose status is COMPLETE, so the status alone cannot catch
    /// it - the name check must run first.
    #[test]
    fn present_target_rejects_zero_names_before_the_status() {
        assert_eq!(
            present_target_status(0, 7, true),
            Err(PresentTargetError::TextureAllocation)
        );
        assert_eq!(
            present_target_status(5, 0, true),
            Err(PresentTargetError::FramebufferAllocation),
            "a zero framebuffer reports COMPLETE: it must be rejected by name"
        );
        assert_eq!(
            present_target_status(5, 7, false),
            Err(PresentTargetError::IncompleteFramebuffer)
        );
        assert_eq!(present_target_status(5, 7, true), Ok(()));
    }

    /// `resize` must rebuild the deferred targets at `window x scale`.
    ///
    /// A revert to passing the raw window would rebuild a full-size pipeline
    /// under a sub-native scale (and the presenter would stretch an image that
    /// is already window-sized).
    #[test]
    fn resize_rebuilds_at_the_scaled_target_not_the_window() {
        let mut rebuilt = None;
        let result = resize_targets(
            (1280, 720),
            (1280, 720),
            0.5,
            true,
            Some((1280, 720)),
            |w, h| {
                rebuilt = Some((w, h));
                Ok(())
            },
        );
        assert_eq!(
            rebuilt,
            Some((640, 360)),
            "resize passed the window instead of window x scale"
        );
        assert_eq!(result, Ok(None), "the window size itself is unchanged");

        // At 2.0 the same rule grows the targets past the window.
        let mut rebuilt = None;
        let result = resize_targets(
            (1280, 720),
            (1280, 720),
            2.0,
            true,
            Some((1280, 720)),
            |w, h| {
                rebuilt = Some((w, h));
                Ok(())
            },
        );
        assert_eq!(rebuilt, Some((2560, 1440)));
        assert_eq!(result, Ok(None));
    }

    /// Above native only the deferred composite can resolve; the forward path
    /// refuses the request, so the menu (which formats the value read back)
    /// never shows a scale the frame does not render at.
    #[test]
    fn forward_path_refuses_supersampling_so_the_menu_shows_the_effective_scale() {
        assert!(render_scale_supported(2.0, true));
        assert!(
            !render_scale_supported(2.0, false),
            "no composite, no supersampling"
        );
        assert!(render_scale_supported(1.0, false));
        assert!(render_scale_supported(0.5, false));

        // The menu row is `format!("{:.2}X", renderer.render_scale())`: a
        // refused 2.0 keeps 1.00X on the forward path and only the deferred
        // path ever displays 2.00X.
        let menu = |current: f32, requested: f32, supersampling: bool| {
            let requested = sanitize_render_scale(requested);
            if render_scale_supported(requested, supersampling) {
                requested
            } else {
                current
            }
        };
        assert_eq!(format!("{:.2}X", menu(1.0, 2.0, false)), "1.00X");
        assert_eq!(format!("{:.2}X", menu(1.0, 2.0, true)), "2.00X");
    }

    #[test]
    fn stepped_render_scale_snaps_to_the_menu_grid() {
        assert_eq!(stepped_render_scale(1.0, RENDER_SCALE_STEP), 1.05);
        assert_eq!(stepped_render_scale(0.25, -RENDER_SCALE_STEP), RENDER_SCALE_MIN);
        assert_eq!(stepped_render_scale(2.0, RENDER_SCALE_STEP), RENDER_SCALE_MAX);
        // Repeated steps do not drift off the grid.
        let mut scale = 1.0f32;
        for _ in 0..20 {
            scale = stepped_render_scale(scale, RENDER_SCALE_STEP);
        }
        assert_eq!(scale, 2.0);
    }

    #[test]
    fn terrain_march_refines_the_shore_distance() {
        // The shore sits between two 1 m march steps: the bisection must land
        // within a quarter metre instead of snapping to the next step.
        let shore = march_shore(50.0, 1.0, 2, |d| d >= 10.3);
        assert!((10.3..10.55).contains(&shore), "quantised shore: {shore}");
        // A shore exactly on a step is exact.
        assert_eq!(march_shore(50.0, 1.0, 2, |d| d >= 10.0), 10.0);
        // No shore within the limit: the full distance comes back.
        assert_eq!(march_shore(50.0, 1.0, 2, |_| false), 50.0);
    }

    #[test]
    fn terrain_march_is_skipped_when_no_vertex_is_dry() {
        let wet = WaterVertexBase {
            x: 0.0,
            z: 0.0,
            terrain: WATER_LEVEL - 0.5,
            bed: -1.0,
            basin_inset: 10.0,
            shore_inset: 0.0,
            splat_foam: 0.0,
        };
        let dry = WaterVertexBase {
            terrain: WATER_LEVEL + 0.5,
            ..wet
        };
        assert!(!terrain_march_needed(&[wet, wet], WATER_LEVEL));
        assert!(terrain_march_needed(&[wet, dry], WATER_LEVEL));
    }

    #[test]
    fn neutral_material_uses_conventional_sampler_units() {
        let state = NEUTRAL_MATERIAL;
        assert_eq!(state.albedo_map, 0);
        assert_eq!(state.normal_map, 1);
        assert_eq!(state.specular_map, 2);
        assert_ne!(state.albedo_map, state.normal_map);
        assert_ne!(state.normal_map, state.specular_map);
        assert_eq!(state.has_texture, 0);
        assert_eq!(state.has_normal_map, 0);
        assert_eq!(state.has_specular_map, 0);
        assert_eq!(state.num_point_lights, 0);
    }

    #[test]
    fn overlay_order_draws_emissive_after_water() {
        let position = |pass| OVERLAY_ORDER.iter().position(|p| *p == pass).unwrap();
        assert!(position(OverlayPass::Water) < position(OverlayPass::Emissive));
        assert!(position(OverlayPass::Emissive) < position(OverlayPass::Particles));
    }

    #[test]
    fn long_thin_geometry_splats_foam_along_its_span() {
        let mut level = bare_level();
        // One wall crossing the whole river: all its vertices are far outside
        // the water bounds, so a vertex-based splat would contribute nothing.
        let mut mesh = MeshBuf::new();
        mesh.quad(
            Vec3::new(-220.0, -1.0, -200.0),
            Vec3::new(220.0, -1.0, -200.0),
            Vec3::new(220.0, 2.0, -200.0),
            Vec3::new(-220.0, 2.0, -200.0),
            Vec3::UP,
            Vec4::ONE,
        );
        level.batches.push(crate::level::StaticBatch {
            name: "long wall".to_string(),
            texture: TextureSlot::Snow,
            mesh,
            metallic: 0.0,
            roughness: 1.0,
            env_mode: 0,
        });
        let (min, max) = water_bounds();
        let mut surface = WaterSurface::new(min, max);
        surface.apply_level(&level);

        let on_span = vertex_at(&surface, -40.0, -200.0);
        assert!(
            on_span.splat_foam > 0.9,
            "long geometry splatted nothing: {}",
            on_span.splat_foam
        );
        let away = vertex_at(&surface, -40.0, -100.0);
        assert!(away.splat_foam < 0.01);
    }

    #[test]
    fn water_tangent_frame_is_orthonormal_and_right_handed() {
        let level = bare_level();
        let (min, max) = water_bounds();
        let mut surface = WaterSurface::new(min, max);
        surface.apply_level(&level);
        surface.animate(3.1);
        for (i, v) in surface.verts.iter().enumerate() {
            let (t, b, n) = (v.tangent, v.bitangent, v.normal);
            assert!((t.length() - 1.0).abs() < 1e-4, "tangent {i} not unit");
            assert!((b.length() - 1.0).abs() < 1e-4, "bitangent {i} not unit");
            assert!(t.dot(&n).abs() < 1e-4, "tangent {i} not perpendicular");
            assert!(b.dot(&n).abs() < 1e-4, "bitangent {i} not perpendicular");
            // Right-handed: T x B = N (the default RIGHT/FORWARD pair is
            // left-handed and mirrors the normal map in V).
            let cross = t.cross(b);
            assert!(
                (cross - n).length() < 1e-4,
                "frame {i} is not right-handed: {cross:?} vs {n:?}"
            );
        }
    }

    #[test]
    fn water_clock_stays_precise_at_large_elapsed() {
        // Past 2^20 s an f32 clock can no longer advance by 1/60 s.
        let mut elapsed = 1_048_576.0_f64;
        let before = elapsed.rem_euclid(WATER_TIME_WRAP) as f32;
        advance_water_clock(&mut elapsed, crate::FIXED_DT as f64);
        let after = elapsed.rem_euclid(WATER_TIME_WRAP) as f32;
        assert!(
            (after - before).abs() > 1e-3,
            "water clock stopped: {before} -> {after}"
        );

        // Premise of the regression: the old f32 clock is frozen there.
        let mut f32_clock = 1_048_576.0_f32;
        let f32_before = f32_clock;
        f32_clock += crate::FIXED_DT;
        assert_eq!(f32_before, f32_clock, "f32 clock should have stopped");
    }

    /// Final water clock after `seconds` of play presented at `hz`, with a
    /// fixed-step accumulator handing each present its share of the 60 Hz
    /// simulation steps (0 steps on some high-refresh presents, several on a
    /// caught-up 30 fps one).
    fn water_clock_at(hz: u32, seconds: u32) -> f64 {
        const SIM_HZ: u32 = 60;
        let mut elapsed = 0.0;
        let mut budget = 0;
        for _ in 0..hz * seconds {
            budget += SIM_HZ;
            let steps = budget / hz;
            budget %= hz;
            advance_water_clock_steps(&mut elapsed, steps);
        }
        assert_eq!(budget, 0, "a whole number of seconds must spend the budget");
        elapsed
    }

    #[test]
    fn water_clock_depends_on_steps_not_presentation_rate() {
        // Five simulated minutes (wrapping the clock at least once) presented
        // at 144 Hz, 60 Hz and 30 fps: the same 18000 steps in different
        // groupings.
        let at_144 = water_clock_at(144, 300);
        let at_60 = water_clock_at(60, 300);
        let at_30 = water_clock_at(30, 300);
        // Premise of the regression: a clock advanced once per *present*
        // (the old behaviour) drifts badly - at 144 Hz it ages 720 s worth of
        // water over 300 simulated seconds, and at 30 fps only 150 s.
        for hz in [144u32, 30] {
            let mut per_present = 0.0;
            for _ in 0..hz * 300 {
                advance_water_clock(&mut per_present, crate::FIXED_DT as f64);
            }
            assert!(
                (per_present - at_60).abs() > 1.0,
                "{hz} Hz per-present clock should drift from the step clock"
            );
        }
        // f64 ulp at the wrap is ~3e-14 s, so 18000 accumulated steps stay far
        // inside this bound.
        for (hz, clock) in [(144, at_144), (30, at_30)] {
            assert!(
                (clock - at_60).abs() < 1e-9,
                "{hz} Hz water clock {clock} drifted from 60 Hz {at_60}"
            );
            // The water consumes the clock as f32: the visible phase is equal.
            assert_eq!(
                clock as f32, at_60 as f32,
                "{hz} Hz water phase differs from 60 Hz"
            );
        }

        // At 60 Hz one present carries one step, exactly the advance the
        // renderer made per frame before the clock was step-driven, so the
        // per-frame visuals there are unchanged.
        let mut clock = 0.0;
        let mut old_60hz = 0.0;
        for _ in 0..600 {
            advance_water_clock_steps(&mut clock, 1);
            advance_water_clock(&mut old_60hz, crate::FIXED_DT as f64);
        }
        assert_eq!(clock, old_60hz, "60 Hz must keep the per-present advance");

        // A redraw that simulated nothing (a high-refresh present) must not
        // age the water.
        let frozen = clock;
        advance_water_clock_steps(&mut clock, 0);
        assert_eq!(clock, frozen, "a 0-step present must not advance the water");
    }

    #[test]
    fn water_clock_wrap_is_seamless() {
        let water = river_water();
        let pos = Vec3::new(-40.0, 0.0, -120.0);
        for t in [0.0f32, 0.7, 12.3, 111.1] {
            let wrapped = (t as f64 + WATER_TIME_WRAP) as f32;
            let delta =
                (water.surface_height(pos, t) - water.surface_height(pos, wrapped)).abs();
            assert!(delta < 1e-4, "wave jumps across the wrap at {t}: {delta}");
        }
        // The uv scroll also wraps: a whole number of tiles per period.
        let flow = water.flow_velocity();
        let tiles = flow.z.abs() * WATER_TIME_WRAP as f32 * 0.02;
        assert!(
            (tiles - tiles.round()).abs() < 1e-3,
            "uv scroll does not wrap: {tiles}"
        );
    }

    #[test]
    fn water_normal_texture_teardown_is_idempotent() {
        // Fake GL resource recorder: the teardown contract needs no context.
        let mut deleted = Vec::new();
        let mut handle = 17u32;

        release_texture(&mut handle, &mut |id| deleted.push(id));
        assert_eq!(deleted, [17], "the live texture must be deleted");
        assert_eq!(handle, 0, "the handle must be cleared after deletion");

        // Explicit shutdown followed by `Drop` must not double-delete.
        release_texture(&mut handle, &mut |id| deleted.push(id));
        assert_eq!(deleted, [17], "a cleared handle must never be deleted again");
    }

    #[test]
    fn textured_range_material_reaches_the_deferred_gpu_material() {
        let material = MaterialTextures {
            diffuse: 11,
            normal: 12,
            specular: 13,
            detail: 14,
            wrinkle: 15,
            detail_scale: Vec2::new(2.5, 3.5),
            wrinkle_strength: 0.25,
        };
        let gpu = gpu_material_for_textured_range(&material);
        assert_eq!(gpu.albedo, 11);
        assert_eq!(gpu.normal, 12);
        // The GTA specular map is not a packed surface map.
        assert_eq!(gpu.surface, 0);
        assert_eq!(gpu.detail, 14, "detail map must reach the deferred shader");
        assert_eq!(
            gpu.wrinkle, 15,
            "wrinkle map must reach the deferred shader"
        );
        assert_eq!(gpu.detail_scale, Vec2::new(2.5, 3.5));
        assert_eq!(gpu.wrinkle_strength, 0.25);
        // Absent maps keep the shared actor surface constants.
        assert_eq!(gpu.roughness, ACTOR_ROUGHNESS);
        assert_eq!(gpu.metallic, ACTOR_METALLIC);

        // The neutral default is an unscaled detail map and a full wrinkle.
        let default = MaterialTextures::default();
        assert_eq!(default.detail_scale, Vec2::ONE);
        assert_eq!(default.wrinkle_strength, 1.0);
    }

    /// Builds a textured batch from `(material, first index, count, skin)`.
    fn textured_batch(entries: &[(MaterialTextures, u32, u32, RangeSkin)]) -> TexturedBatch {
        let mut batch = TexturedBatch::default();
        for (material, start, count, skin) in entries {
            batch.ranges.push((*material, *start, *count));
            batch.range_skins.push(*skin);
        }
        batch
    }

    /// Runs one frame of the real id pipeline (layout tracker -> object
    /// history) and returns the previous model each range was submitted with.
    fn tracked_range_previous(
        history: &mut TexturedRunHistory,
        objects: &mut ObjectBatch,
        batch: &TexturedBatch,
        frame: u64,
    ) -> Vec<Option<Mat4>> {
        let ids = history.track(batch, frame);
        let vertices = [Vertex::new(Vec3::ZERO)];
        let indices = [0u32];
        let mut submission = objects.begin();
        for (index, id) in ids.iter().enumerate() {
            let model = batch
                .range_skins
                .get(index)
                .map(|skin| skin.model)
                .unwrap_or(Mat4::IDENTITY);
            submission.push_tracked(
                *id,
                GpuObject {
                    vertices: &vertices,
                    indices: &indices,
                    model,
                    material: GpuMaterial::flat(0.5, 0.0),
                    bones: None,
                    bone_count: 0,
                },
            );
        }
        submission
            .as_history()
            .iter()
            .map(|entry| entry.previous_model)
            .collect()
    }

    /// A moving actor's material ranges are submitted with the actor's
    /// previous model, and every range of one actor shares that answer.
    #[test]
    fn a_moving_textured_actor_keeps_its_previous_model() {
        let material = MaterialTextures::default();
        let model_a = Mat4::translation(Vec3::new(1.0, 0.0, 0.0));
        let model_b = Mat4::translation(Vec3::new(3.0, 0.0, 0.0));
        let mut history = TexturedRunHistory::default();
        let mut objects = ObjectBatch::new();

        // One actor with two material ranges, then a second actor.
        let skin_a = RangeSkin { bone_start: 0, bone_count: 2, model: model_a, entity_id: None };
        let skin_b = RangeSkin { bone_start: 2, bone_count: 2, model: model_b, entity_id: None };
        let first = textured_batch(&[
            (material, 0, 6, skin_a),
            (material, 6, 6, skin_a),
            (material, 12, 6, skin_b),
        ]);
        assert_eq!(
            tracked_range_previous(&mut history, &mut objects, &first, 1),
            [None, None, None],
            "first frame of every actor"
        );

        // Same layout, both actors moved: the ranges of one actor all read
        // that actor's previous model.
        let moved_a = Mat4::translation(Vec3::new(1.5, 0.0, 0.0));
        let moved_b = Mat4::translation(Vec3::new(2.5, 0.0, 0.0));
        let second = textured_batch(&[
            (material, 0, 6, RangeSkin { bone_start: 0, bone_count: 2, model: moved_a, entity_id: None }),
            (material, 6, 6, RangeSkin { bone_start: 0, bone_count: 2, model: moved_a, entity_id: None }),
            (material, 12, 6, RangeSkin { bone_start: 2, bone_count: 2, model: moved_b, entity_id: None }),
        ]);
        assert_eq!(
            tracked_range_previous(&mut history, &mut objects, &second, 2),
            [Some(model_a), Some(model_a), Some(model_b)]
        );
    }

    /// The old residual: two identical actors - same material, same palette
    /// slice, same layout - swapping slots in one frame. The layout alone
    /// cannot tell them apart, so the entity id is what keeps each one's
    /// history.
    #[test]
    fn two_identical_actors_swapping_slots_keep_their_histories() {
        let material = MaterialTextures::default();
        let first = next_entity_id();
        let second = next_entity_id();
        assert_ne!(first, second, "one id per entity");
        let model_a = Mat4::translation(Vec3::new(1.0, 0.0, 0.0));
        let model_b = Mat4::translation(Vec3::new(2.0, 0.0, 0.0));
        let mut history = TexturedRunHistory::default();
        let mut objects = ObjectBatch::new();

        // Two ranges with one identical layout - same material, same index
        // extent, same palette slice - so only the entity id tells them apart.
        let frame = |slots: [(u64, Mat4); 2]| {
            textured_batch(&[
                (
                    material,
                    0,
                    6,
                    RangeSkin {
                        bone_start: 0,
                        bone_count: 2,
                        model: slots[0].1,
                        entity_id: Some(slots[0].0),
                    },
                ),
                (
                    material,
                    6,
                    6,
                    RangeSkin {
                        bone_start: 0,
                        bone_count: 2,
                        model: slots[1].1,
                        entity_id: Some(slots[1].0),
                    },
                ),
            ])
        };
        assert_eq!(
            tracked_range_previous(
                &mut history,
                &mut objects,
                &frame([(first, model_a), (second, model_b)]),
                1
            ),
            [None, None]
        );

        // They swap slots and keep moving: each is reprojected from its own
        // previous model, never the other's. The layout is byte-identical
        // between the frames, which is exactly the case layout ids cannot see.
        let moved_a = Mat4::translation(Vec3::new(1.5, 0.0, 0.0));
        let moved_b = Mat4::translation(Vec3::new(2.5, 0.0, 0.0));
        assert_eq!(
            tracked_range_previous(
                &mut history,
                &mut objects,
                &frame([(second, moved_b), (first, moved_a)]),
                2
            ),
            [Some(model_b), Some(model_a)],
            "each identical actor keeps its own history across the swap"
        );
    }

    /// A despawned entity's id is retired: an absence - even one frame - drops
    /// its previous transform, and the allocator never hands the id out again.
    #[test]
    fn a_despawned_entity_id_is_retired() {
        let material = MaterialTextures::default();
        let actor = next_entity_id();
        let other = next_entity_id();
        let model = Mat4::translation(Vec3::new(1.0, 0.0, 0.0));
        let other_model = Mat4::translation(Vec3::new(4.0, 0.0, 0.0));
        let mut history = TexturedRunHistory::default();
        let mut objects = ObjectBatch::new();
        let batch = |entity: u64, model: Mat4| {
            textured_batch(&[(
                material,
                0,
                6,
                RangeSkin {
                    bone_start: 0,
                    bone_count: 2,
                    model,
                    entity_id: Some(entity),
                },
            )])
        };

        assert_eq!(
            tracked_range_previous(&mut history, &mut objects, &batch(actor, model), 1),
            [None]
        );
        // The actor despawns; another entity draws in the same layout slot.
        assert_eq!(
            tracked_range_previous(&mut history, &mut objects, &batch(other, other_model), 2),
            [None]
        );
        // The retired id cannot be inherited back, not even by itself: the
        // id was dropped while absent and is never reissued.
        assert_eq!(
            tracked_range_previous(&mut history, &mut objects, &batch(actor, model), 3),
            [None],
            "a despawned entity's id is retired, not recycled"
        );
        assert_ne!(actor, next_entity_id(), "ids are never reused");
        assert_ne!(other, next_entity_id(), "ids are never reused");
    }

    /// The previous model the entity history hands a moving actor is the one
    /// the TAA resolve validates: its motion vector disagrees with the
    /// camera-only reprojection (so it takes the supplied-transform branch)
    /// and the depth it carries is the previous surface's own clip `w` (so
    /// that branch accepts it instead of rejecting it as a disocclusion).
    #[test]
    fn a_moving_actor_history_is_accepted_by_the_taa_rule() {
        use ow_render::gpu_deferred::{
            motion_vector_between, reproject_previous, reproject_with_velocity,
        };

        let resolution = Vec2::new(1280.0, 720.0);
        let inv_resolution = Vec2::new(1.0 / resolution.x, 1.0 / resolution.y);
        // Both the camera and the actor move between the two frames.
        let previous_view = Mat4::look_at(
            Vec3::new(0.0, 2.0, -4.0),
            Vec3::new(0.0, 1.2, 1.0),
            Vec3::UP,
        );
        let current_view = Mat4::look_at(
            Vec3::new(0.3, 2.1, -3.6),
            Vec3::new(0.0, 1.2, 1.0),
            Vec3::UP,
        );
        let projection = Mat4::perspective(58.0f32.to_radians(), resolution.x / resolution.y, 0.08, 900.0);
        let previous_view_projection = projection * previous_view;
        let current_view_projection = projection * current_view;

        let material = MaterialTextures::default();
        let entity = next_entity_id();
        let previous_model = Mat4::translation(Vec3::new(1.0, 0.0, 0.5));
        let current_model = Mat4::translation(Vec3::new(1.4, 0.0, 0.9));
        let mut history = TexturedRunHistory::default();
        let mut objects = ObjectBatch::new();
        let frame = |model| {
            textured_batch(&[(
                material,
                0,
                6,
                RangeSkin {
                    bone_start: 0,
                    bone_count: 2,
                    model,
                    entity_id: Some(entity),
                },
            )])
        };
        assert_eq!(
            tracked_range_previous(&mut history, &mut objects, &frame(previous_model), 1),
            [None]
        );
        let previous = tracked_range_previous(&mut history, &mut objects, &frame(current_model), 2);
        assert_eq!(
            previous,
            [Some(previous_model)],
            "the history follows the entity"
        );

        // The vertex the geometry pass sees, in the actor's local space.
        let local = Vec3::new(0.0, 1.0, 0.0);
        let previous_world = previous_model.transform_point(local);
        let current_world = current_model.transform_point(local);
        let (velocity, motion_z) = motion_vector_between(
            &previous_view_projection,
            &current_view_projection,
            previous_world,
            current_world,
            resolution,
        )
        .expect("both frames put the actor on screen");
        let current_uv = reproject_previous(&current_view_projection, current_world)
            .expect("current position is on screen");
        let previous_uv = reproject_with_velocity(current_uv, velocity, inv_resolution)
            .expect("the vector stays on screen");

        // Branch selection: the vector names a different pixel than the
        // camera reprojection of the same point, so this is object motion.
        let camera_only = reproject_previous(&previous_view_projection, current_world)
            .expect("current position was on screen before too");
        let velocity_error_px = Vec2::new(
            (previous_uv.x - camera_only.x) * resolution.x,
            (previous_uv.y - camera_only.y) * resolution.y,
        )
        .length();
        assert!(
            velocity_error_px > 1.0,
            "a moving actor must not pass as a static surface ({velocity_error_px} px)"
        );

        // Acceptance: the previous position buffer holds the actor's previous
        // surface, and its own clip w is the depth the vector carried.
        let previous_clip =
            previous_view_projection * Vec4::new(previous_world.x, previous_world.y, previous_world.z, 1.0);
        assert!(previous_clip.w > 0.0);
        let tolerance = (0.02 * previous_clip.w.abs()).max(0.05);
        assert!(
            (motion_z - previous_clip.w).abs() <= tolerance,
            "the vector's depth must match the surface stored at its previous pixel"
        );

        // Negative control: a different surface 40 m behind that pixel has a
        // depth gap far beyond the tolerance, so the same test rejects it.
        let background = previous_world + Vec3::new(0.0, 0.0, -40.0);
        let background_clip =
            previous_view_projection * Vec4::new(background.x, background.y, background.z, 1.0);
        let background_tolerance = (0.02 * background_clip.w.abs()).max(0.05);
        assert!(
            (motion_z - background_clip.w).abs() > background_tolerance,
            "a disoccluded background must be rejected"
        );
    }

    /// Two actors standing on the exact same transform are still two runs:
    /// identity comes from the palette slice, not from the model matrix.
    #[test]
    fn coincident_actors_keep_separate_history() {
        let material = MaterialTextures::default();
        let model = Mat4::translation(Vec3::new(1.0, 0.0, 0.0));
        let batch = textured_batch(&[
            (material, 0, 6, RangeSkin { bone_start: 0, bone_count: 2, model, entity_id: None }),
            (material, 6, 6, RangeSkin { bone_start: 2, bone_count: 2, model, entity_id: None }),
        ]);
        let mut history = TexturedRunHistory::default();
        let ids = history.track(&batch, 1);
        assert_ne!(ids[0], ids[1], "equal models must not merge two actors");
        // Next frame the same two actors keep their own ids.
        assert_eq!(history.track(&batch, 2), ids);
    }

    /// A slot whose layout changed - another actor or a removed one - never
    /// inherits the previous occupant's transform.
    #[test]
    fn a_recycled_textured_slot_starts_without_history() {
        let material = MaterialTextures::default();
        let model = Mat4::translation(Vec3::new(1.0, 0.0, 0.0));
        let other = Mat4::translation(Vec3::new(9.0, 0.0, 0.0));
        let mut history = TexturedRunHistory::default();
        let mut objects = ObjectBatch::new();

        let actor = textured_batch(&[(
            material,
            0,
            6,
            RangeSkin { bone_start: 0, bone_count: 2, model, entity_id: None },
        )]);
        assert_eq!(
            tracked_range_previous(&mut history, &mut objects, &actor, 1),
            [None]
        );

        // Same range index, different skeleton: a different actor.
        let replacement = textured_batch(&[(
            material,
            0,
            6,
            RangeSkin { bone_start: 0, bone_count: 5, model: other, entity_id: None },
        )]);
        assert_eq!(
            tracked_range_previous(&mut history, &mut objects, &replacement, 2),
            [None],
            "a recycled slot must not inherit its predecessor"
        );

        // Removal, then a fresh actor in the same slot.
        let empty = TexturedBatch::default();
        assert!(tracked_range_previous(&mut history, &mut objects, &empty, 3).is_empty());
        assert_eq!(
            tracked_range_previous(&mut history, &mut objects, &actor, 4),
            [None]
        );
    }

    /// A frame that did not draw retires the remembered layout: a transform
    /// from two frames ago is not a previous transform.
    #[test]
    fn a_skipped_frame_retires_textured_history() {
        let material = MaterialTextures::default();
        let model = Mat4::translation(Vec3::new(1.0, 0.0, 0.0));
        let actor = textured_batch(&[(
            material,
            0,
            6,
            RangeSkin { bone_start: 0, bone_count: 2, model, entity_id: None },
        )]);
        let mut history = TexturedRunHistory::default();
        let mut objects = ObjectBatch::new();

        assert_eq!(tracked_range_previous(&mut history, &mut objects, &actor, 1), [None]);
        assert_eq!(
            tracked_range_previous(&mut history, &mut objects, &actor, 3),
            [None],
            "frame 2 never drew, so frame 1 is not the previous frame"
        );
    }

    /// The non-finite model policy reaches the prologue path: a poisoned actor
    /// is never reprojected and drops its history for the next frame.
    #[test]
    fn a_non_finite_actor_model_is_never_reprojected() {
        let material = MaterialTextures::default();
        let model = Mat4::translation(Vec3::new(1.0, 0.0, 0.0));
        let poisoned = Mat4 { m: [f32::NAN; 16] };
        let later = Mat4::translation(Vec3::new(4.0, 0.0, 0.0));
        let mut history = TexturedRunHistory::default();
        let mut objects = ObjectBatch::new();
        let frame = |model| {
            textured_batch(&[(
                material,
                0,
                6,
                RangeSkin { bone_start: 0, bone_count: 2, model, entity_id: None },
            )])
        };

        assert_eq!(tracked_range_previous(&mut history, &mut objects, &frame(model), 1), [None]);
        assert_eq!(
            tracked_range_previous(&mut history, &mut objects, &frame(poisoned), 2),
            [None]
        );
        assert_eq!(
            tracked_range_previous(&mut history, &mut objects, &frame(later), 3),
            [None],
            "the poisoned frame must not become the previous transform"
        );
        assert_eq!(
            tracked_range_previous(&mut history, &mut objects, &frame(model), 4),
            [Some(later)]
        );
    }

    // -- per-entity dynamic runs -------------------------------------------

    /// Runs split the merged actor buffer in append order and leave every gap
    /// as a plain identity draw; an overlapping run is trimmed, never drawn
    /// twice.
    #[test]
    fn dyn_actor_runs_split_the_merged_buffer_into_entities_and_gaps() {
        let model = Mat4::translation(Vec3::new(1.0, 0.0, 0.0));
        let runs = [
            ActorRun { entity_id: 1, index_start: 6, index_count: 6, model },
            ActorRun { entity_id: 2, index_start: 30, index_count: 3, model },
        ];
        let mut visited = Vec::new();
        for_each_dyn_segment(&runs, 40, |run, start, count| {
            visited.push((run.map(|run| run.entity_id), start, count));
        });
        assert_eq!(
            visited,
            [
                (None, 0, 6),
                (Some(1), 6, 6),
                (None, 12, 18),
                (Some(2), 30, 3),
                (None, 33, 7),
            ]
        );

        // A hostile run claiming past the buffer is clamped to what remains.
        let overlapping = [ActorRun {
            entity_id: 3,
            index_start: 2,
            index_count: 50,
            model,
        }];
        let mut visited = Vec::new();
        for_each_dyn_segment(&overlapping, 10, |run, start, count| {
            visited.push((run.map(|run| run.entity_id), start, count));
        });
        assert_eq!(visited, [(None, 0, 2), (Some(3), 2, 8)]);

        // Nothing recorded: the whole buffer is the old single plain draw.
        let mut visited = Vec::new();
        for_each_dyn_segment(&[], 12, |run, start, count| {
            visited.push((run.map(|run| run.entity_id), start, count));
        });
        assert_eq!(visited, [(None, 0, 12)]);
    }

    /// A vehicle run is tracked by its entity id: the second frame carries the
    /// first model, and an absence retires the id instead of recycling it.
    #[test]
    fn a_vehicle_run_keeps_its_history_and_a_despawn_retires_it() {
        let mut car = Car::suv(Vec3::new(0.0, 0.0, 2.0), 0.0);
        let id = car.render_id;
        let mut mesh = MeshBuf::new();
        let first_model = car.build_local(&mut mesh, None);
        let indices: Vec<u32> = mesh.indices.clone();

        car.vehicle.position = Vec3::new(1.5, 0.0, 4.0);
        car.yaw = 0.2;
        let mut mesh = MeshBuf::new();
        let second_model = car.build_local(&mut mesh, None);

        let vertices = [Vertex::new(Vec3::ZERO)];
        let mut objects = ObjectBatch::new();
        let submit = |objects: &mut ObjectBatch, model: Mat4| {
            let mut frame = objects.begin();
            frame.push_tracked(
                id,
                GpuObject {
                    vertices: &vertices,
                    indices: &indices,
                    model,
                    material: GpuMaterial::flat(0.5, 0.0),
                    bones: None,
                    bone_count: 0,
                },
            );
            frame.as_history()[0].previous_model
        };
        assert_eq!(submit(&mut objects, first_model), None);
        assert_eq!(submit(&mut objects, second_model), Some(first_model));
        // The car despawns for a frame; the id cannot be inherited back.
        objects.begin();
        assert_eq!(submit(&mut objects, first_model), None);
        assert_ne!(car.render_id, Car::suv(Vec3::ZERO, 0.0).render_id);
    }

    /// One sample through the TAA resolve's acceptance rules.
    ///
    /// `stored` is the world position the previous position buffer holds at
    /// the reprojected pixel (the surface that was there), `motion` the
    /// geometry pass's vector and carried depth. Returns whether history was
    /// accepted and the resolved colour.
    #[allow(clippy::too_many_arguments)]
    fn resolve_sample(
        prev_view_projection: &Mat4,
        current_view_projection: &Mat4,
        stored: Vec3,
        current_world: Vec3,
        (velocity, motion_z): (Vec2, f32),
        current: Vec3,
        history: Vec3,
        inv_resolution: Vec2,
    ) -> (bool, Vec3) {
        use ow_render::gpu_deferred::{
            reproject_previous, reproject_with_velocity, resolve_history,
        };
        let Some(current_uv) = reproject_previous(current_view_projection, current_world)
        else {
            return (false, current);
        };
        let Some(prev_uv) = reproject_with_velocity(current_uv, velocity, inv_resolution)
        else {
            return (false, current);
        };
        let clip = *prev_view_projection
            * Vec4::new(current_world.x, current_world.y, current_world.z, 1.0);
        if clip.w <= 0.0 {
            return (false, current);
        }
        let expected = Vec2::new(
            clip.x / clip.w * 0.5 + 0.5,
            clip.y / clip.w * 0.5 + 0.5,
        );
        let velocity_error_px = Vec2::new(
            (prev_uv.x - expected.x) / inv_resolution.x,
            (prev_uv.y - expected.y) / inv_resolution.y,
        )
        .length();
        let accept = if velocity_error_px <= 1.0 {
            let tolerance = (0.02 * clip.w).max(0.05);
            (motion_z - clip.w).abs() <= tolerance
                && (stored - current_world).length() <= tolerance
        } else {
            let previous_clip = *prev_view_projection
                * Vec4::new(stored.x, stored.y, stored.z, 1.0);
            let tolerance = (0.02 * previous_clip.w.abs()).max(0.05);
            previous_clip.w > 0.0 && (motion_z - previous_clip.w).abs() <= tolerance
        };
        let resolved = if accept {
            resolve_history(
                current,
                history,
                current - Vec3::splat(0.05),
                current + Vec3::splat(0.05),
                0.9,
            )
        } else {
            current
        };
        (accept, resolved)
    }

    /// A driving vehicle keeps its TAA history.
    ///
    /// With the car's own previous model every sampled surface point is
    /// reprojected onto the previous car and the resolve blends it. The old
    /// merged submission had no previous model: its camera-only vector names
    /// the pixel the car would cover if it had not moved, which holds the
    /// background, so the same samples are rejected as disocclusions - zero
    /// blended pixels.
    #[test]
    fn a_driving_vehicle_keeps_its_taa_history() {
        use ow_render::gpu_deferred::motion_vector_between;

        let resolution = Vec2::new(1280.0, 720.0);
        let inv_resolution = Vec2::new(1.0 / resolution.x, 1.0 / resolution.y);
        // Both the camera and the car move between the frames.
        let previous_view = Mat4::look_at(
            Vec3::new(0.0, 2.4, -5.0),
            Vec3::new(0.0, 1.0, 2.0),
            Vec3::UP,
        );
        let current_view = Mat4::look_at(
            Vec3::new(0.4, 2.5, -4.4),
            Vec3::new(0.0, 1.0, 2.0),
            Vec3::UP,
        );
        let projection = Mat4::perspective(
            58.0f32.to_radians(),
            resolution.x / resolution.y,
            0.08,
            900.0,
        );
        let previous_view_projection = projection * previous_view;
        let current_view_projection = projection * current_view;

        // The real local build: the car is parked on the first frame and has
        // driven (position and yaw) by the second.
        let mut car = Car::suv(Vec3::new(0.0, 0.0, 2.0), 0.0);
        let id = car.render_id;
        let mut first = MeshBuf::new();
        let first_model = car.build_local(&mut first, None);
        car.vehicle.position = Vec3::new(0.9, 0.0, 3.4);
        car.yaw = 0.15;
        let mut second = MeshBuf::new();
        let current_model = car.build_local(&mut second, None);

        // The previous model comes from the real run history, not from the
        // test holding on to the first build.
        let mut objects = ObjectBatch::new();
        let mut tracked_previous = None;
        for (model, indices) in [(first_model, &first.indices), (current_model, &second.indices)]
        {
            let mut frame = objects.begin();
            frame.push_tracked(
                id,
                GpuObject {
                    vertices: &second.verts,
                    indices,
                    model,
                    material: GpuMaterial::flat(0.5, 0.0),
                    bones: None,
                    bone_count: 0,
                },
            );
            tracked_previous = frame.as_history()[0].previous_model;
        }
        let previous_model = tracked_previous.expect("the driving car keeps its history");
        assert_eq!(previous_model, first_model);

        let current = Vec3::new(0.2, 0.2, 0.2);
        let history = Vec3::new(0.9, 0.9, 0.9);
        let camera = current_view.inverse().expect("a view is invertible").transform_point(Vec3::ZERO);
        // Pixels the resolve actually blended (resolved differs from current).
        let mut blended_tracked = BTreeSet::new();
        let mut blended_camera_only = BTreeSet::new();
        let mut camera_only_evaluated = 0usize;
        for vertex in &second.verts {
            let local = vertex.position;
            let now = current_model.transform_point(local);
            let before = previous_model.transform_point(local);
            let Some(current_uv) = ow_render::gpu_deferred::reproject_previous(
                &current_view_projection,
                now,
            ) else {
                continue;
            };
            let pixel = ((current_uv.x * resolution.x) as i32, (current_uv.y * resolution.y) as i32);

            // Tracked: the entity's own previous model built the vector.
            let Some((velocity, motion_z)) =
                motion_vector_between(&previous_view_projection, &current_view_projection, before, now, resolution)
            else {
                continue;
            };
            let (_, tracked) = resolve_sample(
                &previous_view_projection,
                &current_view_projection,
                before,
                now,
                (velocity, motion_z),
                current,
                history,
                inv_resolution,
            );
            if (tracked - current).length() > 1.0e-6 {
                blended_tracked.insert(pixel);
            }

            // Old: no previous model, so the vector is the camera
            // reprojection of the current point. The pixel it names held the
            // background (the car had not moved there yet).
            let Some(camera_prev_uv) = ow_render::gpu_deferred::reproject_previous(
                &previous_view_projection,
                now,
            ) else {
                continue;
            };
            let camera_velocity = Vec2::new(
                (camera_prev_uv.x - current_uv.x) * resolution.x,
                (camera_prev_uv.y - current_uv.y) * resolution.y,
            );
            let camera_motion_z = (previous_view_projection
                * Vec4::new(now.x, now.y, now.z, 1.0))
                .w;
            let background = now + (now - camera).normalize() * 30.0;
            let (camera_only_accepted, untracked) = resolve_sample(
                &previous_view_projection,
                &current_view_projection,
                background,
                now,
                (camera_velocity, camera_motion_z),
                current,
                history,
                inv_resolution,
            );
            camera_only_evaluated += 1;
            assert!(
                !camera_only_accepted,
                "the camera-only vector must be rejected against the background"
            );
            if (untracked - current).length() > 1.0e-6 {
                blended_camera_only.insert(pixel);
            }
        }
        assert!(
            !blended_tracked.is_empty(),
            "the driving car must keep its TAA history"
        );
        assert!(
            camera_only_evaluated > 0,
            "the old submission must be evaluated, not skipped"
        );
        assert!(
            blended_camera_only.is_empty(),
            "the old identity-model submission blended no pixel: {blended_camera_only:?}"
        );
    }

    /// A skinned actor keeps its history across a pose change: the previous
    /// bone palette is the one the last pose submitted, so bone motion is
    /// reprojected onto the surface the previous frame actually stored. A
    /// model-only history cannot see the pose change, and a despawn retires
    /// the palette.
    #[test]
    fn a_skinned_actor_keeps_history_across_a_pose_change() {
        use ow_render::gpu_deferred::motion_vector_between;

        let entity = next_entity_id();
        let model = Mat4::translation(Vec3::new(0.4, 0.0, 2.0));
        // One bone that swings the vertex from +x to +y around the origin.
        let bind = Mat4::IDENTITY;
        let swung = Mat4::rotation_z(std::f32::consts::FRAC_PI_2);
        let mut bones = BoneHistory::default();
        bones.begin(1);
        bones.record(entity, &[bind]);
        bones.begin(2);
        assert_eq!(
            bones.previous(entity),
            Some(&[bind][..]),
            "the previous pose is the animator's last submitted palette"
        );

        // The vertex is bind-pose (1,0,0); the current pose moved it to
        // (0,1,0) and the model to `model`.
        let local = Vec3::new(1.0, 0.0, 0.0);
        let previous_skinned = bind.transform_point(local);
        let current_skinned = swung.transform_point(local);
        let previous_world = model.transform_point(previous_skinned);
        let current_world = model.transform_point(current_skinned);

        let previous_view =
            Mat4::look_at(Vec3::new(0.0, 2.0, -4.0), Vec3::new(0.0, 1.0, 2.0), Vec3::UP);
        let current_view =
            Mat4::look_at(Vec3::new(0.2, 2.1, -3.8), Vec3::new(0.0, 1.0, 2.0), Vec3::UP);
        let projection = Mat4::perspective(58.0f32.to_radians(), 16.0 / 9.0, 0.08, 900.0);
        let previous_view_projection = projection * previous_view;
        let current_view_projection = projection * current_view;

        // With the previous bones, the vector names the stored surface and
        // carries its depth.
        let (velocity, motion_z) = motion_vector_between(
            &previous_view_projection,
            &current_view_projection,
            previous_world,
            current_world,
            Vec2::new(1280.0, 720.0),
        )
        .expect("both frames put the actor on screen");
        let previous_clip = previous_view_projection
            * Vec4::new(previous_world.x, previous_world.y, previous_world.z, 1.0);
        let tolerance = (0.02 * previous_clip.w.abs()).max(0.05);
        assert!(
            (motion_z - previous_clip.w).abs() <= tolerance,
            "the previous palette must reproduce the stored surface"
        );
        assert!(velocity.length() > 0.0);

        // A model-only history re-skins with the current palette, so its
        // notion of the previous surface is the wrong point.
        let model_only_previous = model.transform_point(current_skinned);
        assert!(
            (model_only_previous - previous_world).length() > tolerance,
            "a pose change is invisible to a model-only history"
        );

        // Despawn: the next frame has no palette for the entity.
        bones.begin(3);
        assert_eq!(bones.previous(entity), None);
    }

    /// The history pairing: a deferred entry gets a previous palette only for
    /// an entity-stamped range that submits bones, and only from the directly
    /// preceding frame.
    #[test]
    fn bone_history_pairs_only_entity_stamped_skinned_ranges() {
        let entity = next_entity_id();
        let other = next_entity_id();
        let palette = [Mat4::IDENTITY, Mat4::translation(Vec3::new(0.0, 1.0, 0.0))];
        let mut bones = BoneHistory::default();
        bones.begin(1);
        bones.record(entity, &palette);
        bones.begin(2);

        assert_eq!(
            previous_bone_palette(&bones, Some(entity), palette.len() as u32),
            Some(&palette[..]),
            "a skinned range of a recorded entity is paired"
        );
        assert_eq!(
            previous_bone_palette(&bones, Some(entity), 0),
            None,
            "a range with no bones has no previous palette"
        );
        assert_eq!(
            previous_bone_palette(&bones, None, palette.len() as u32),
            None,
            "an anonymous range has no entity identity"
        );
        assert_eq!(
            previous_bone_palette(&bones, Some(other), palette.len() as u32),
            None,
            "an entity that was not submitted has no previous pose"
        );

        // A skipped frame is not a previous frame.
        bones.begin(4);
        assert_eq!(
            previous_bone_palette(&bones, Some(entity), palette.len() as u32),
            None,
            "a skipped frame retires the palette"
        );
    }

    /// One actor submits one palette for all of its material ranges; the
    /// history keeps exactly that one palette per entity and pairs every range
    /// of it on the next frame.
    #[test]
    fn bone_history_keeps_one_palette_per_entity() {
        let entity = next_entity_id();
        let palette = [Mat4::IDENTITY, Mat4::translation(Vec3::new(0.0, 1.0, 0.0))];
        let mut bones = BoneHistory::default();
        bones.begin(1);
        // Every range of the actor records the same slice.
        for _ in 0..3 {
            bones.record(entity, &palette);
        }
        bones.begin(2);
        assert_eq!(bones.previous(entity), Some(&palette[..]));

        // A range without a palette records nothing, and the entity is
        // retired once it stops submitting one.
        bones.begin(3);
        bones.record(entity, &[]);
        bones.begin(4);
        assert_eq!(bones.previous(entity), None, "an empty palette is not a pose");
    }

    /// Two different palettes for one entity in one frame would be silently
    /// collapsed to the last one; the documented rule is enforced instead.
    #[test]
    #[should_panic(expected = "two bone palettes")]
    fn bone_history_rejects_two_palettes_for_one_entity() {
        let entity = next_entity_id();
        let mut bones = BoneHistory::default();
        bones.begin(1);
        bones.record(entity, &[Mat4::IDENTITY]);
        bones.record(entity, &[Mat4::translation(Vec3::new(0.0, 1.0, 0.0))]);
    }

    /// Every material range of one actor is stamped with the same palette
    /// slice: the invariant [`BoneHistory::record`] enforces, and the reason
    /// one palette per entity can pair all of the entity's ranges.
    #[test]
    fn an_actor_submits_one_palette_for_all_of_its_ranges() {
        use crate::skinned::tiny_test_model;
        use ow_animation::{BoneMapping, Pose};

        let source = tiny_test_model();
        let mut model = tiny_test_model();
        // A multi-material actor: three ranges over the same mesh.
        model.material_ranges = vec![(0, 0, 1), (0, 0, 1), (0, 0, 1)];
        let mut batch = TexturedBatch {
            gpu_skinning: true,
            entity_id: Some(next_entity_id()),
            ..TexturedBatch::default()
        };
        assert!(model.append_pose_retargeted_textured(
            &mut batch,
            Vec3::ZERO,
            0.0,
            Vec4::ONE,
            &source,
            &Pose::identity(1),
            &BoneMapping { pairs: vec![(0, 0)] },
            &[],
        ));
        assert_eq!(batch.range_skins.len(), 3);
        let first = batch.range_skins[0];
        assert!(first.bone_count > 0, "the deferred path submits a palette");
        assert!(
            batch.range_skins.iter().all(|skin| {
                skin.bone_start == first.bone_start && skin.bone_count == first.bone_count
            }),
            "all ranges of one actor must share one palette slice"
        );
    }

    /// The textured-actor skinning decision: the deferred pipeline (the only
    /// history consumer) must submit the bone palette whenever TAA will
    /// reproject, and the forward fallback never does.
    #[test]
    fn bone_palettes_follow_the_deferred_history_consumer() {
        // Forward fallback: its shader has no bone inputs, flag or not.
        assert!(!submits_bone_palette(false, false, false));
        assert!(!submits_bone_palette(false, true, false));
        assert!(!submits_bone_palette(false, false, true));
        // Deferred: the explicit opt-in still selects GPU skinning...
        assert!(submits_bone_palette(true, true, false));
        // ...and TAA makes it mandatory: a CPU-skinned pose change cannot be
        // reprojected without the palette.
        assert!(submits_bone_palette(true, false, true));
        assert!(submits_bone_palette(true, true, true));
    }

    /// A CPU-skinned textured actor keeps TAA history across a pose change.
    ///
    /// On the deferred path with TAA on (and no `--gpu-skinning`) the batch now
    /// submits bind-pose vertices with the bone palette, so the resolve
    /// reprojects the previous pose instead of treating the actor as static.
    /// The old model-only submission blends nothing, and a despawn retires the
    /// palette.
    #[test]
    fn a_cpu_skinned_actor_keeps_taa_history_across_a_pose_change() {
        use crate::skinned::{tiny_test_model, SkinnedModel};
        use ow_animation::{BoneMapping, Pose};
        use ow_render::gpu_deferred::motion_vector_between;

        // Deferred frame with TAA on and the GPU-skinning flag off: the
        // history consumer must still get the palette.
        let palette_submitted = submits_bone_palette(true, false, true);
        assert!(palette_submitted);

        let source = tiny_test_model();
        let mapping = BoneMapping {
            pairs: vec![(0, 0)],
        };
        let textures: Vec<MaterialTextures> = Vec::new();
        let entity = next_entity_id();
        let mut bones = BoneHistory::default();

        // Appends one CPU-skinned pose and records its palette exactly like
        // the geometry pass does for entity-stamped ranges.
        let mut append = |model: &mut SkinnedModel, offset: Vec3, frame: u64| -> Vec<Mat4> {
            let mut pose = Pose::identity(1);
            pose.locals[0].position = offset;
            let mut batch = TexturedBatch {
                gpu_skinning: palette_submitted,
                entity_id: Some(entity),
                ..TexturedBatch::default()
            };
            assert!(model.append_pose_retargeted_textured(
                &mut batch,
                Vec3::ZERO,
                0.0,
                Vec4::ONE,
                &source,
                &pose,
                &mapping,
                &textures,
            ));
            let skin = batch.range_skins[0];
            assert!(
                skin.bone_count > 0,
                "the deferred history path must submit a bone palette"
            );
            let palette = batch.bone_palettes
                [skin.bone_start as usize..(skin.bone_start + skin.bone_count) as usize]
                .to_vec();
            bones.begin(frame);
            bones.record(entity, &palette);
            palette
        };

        let mut model = tiny_test_model();
        let first = append(&mut model, Vec3::ZERO, 1);
        let second = append(&mut model, Vec3::new(0.0, 2.0, 0.0), 2);
        let previous = bones.previous(entity).expect("the previous pose is kept");
        assert_eq!(previous, first.as_slice());
        assert_ne!(previous, second.as_slice());

        // The resolve sample the previous palette produces: the vertex is
        // bind-pose, so the previous pose is the previous palette applied to
        // it, and that is the surface stored at the reprojected pixel.
        let resolution = Vec2::new(1280.0, 720.0);
        let inv_resolution = Vec2::new(1.0 / resolution.x, 1.0 / resolution.y);
        let previous_view =
            Mat4::look_at(Vec3::new(0.0, 2.0, -4.0), Vec3::new(0.0, 1.0, 2.0), Vec3::UP);
        let current_view =
            Mat4::look_at(Vec3::new(0.2, 2.1, -3.8), Vec3::new(0.0, 1.0, 2.0), Vec3::UP);
        let projection =
            Mat4::perspective(58.0f32.to_radians(), resolution.x / resolution.y, 0.08, 900.0);
        let previous_view_projection = projection * previous_view;
        let current_view_projection = projection * current_view;

        let bind = model.base_positions[0];
        let previous_world = previous[0].transform_point(bind);
        let current_world = second[0].transform_point(bind);
        let current = Vec3::new(0.2, 0.2, 0.2);
        let history = Vec3::new(0.9, 0.9, 0.9);

        let (velocity, motion_z) = motion_vector_between(
            &previous_view_projection,
            &current_view_projection,
            previous_world,
            current_world,
            resolution,
        )
        .expect("both poses are on screen");
        let (accepted, tracked) = resolve_sample(
            &previous_view_projection,
            &current_view_projection,
            previous_world,
            current_world,
            (velocity, motion_z),
            current,
            history,
            inv_resolution,
        );
        assert!(accepted, "the previous palette must reproduce the stored surface");
        assert!(
            (tracked - current).length() > 1.0e-6,
            "the resolve must actually blend the tracked history"
        );

        // Old behaviour: no palette, so `prev_local` is the current posed
        // vertex. The vector is the camera reprojection of the current pose,
        // and the pixel it names holds the previous pose - rejected.
        let (camera_velocity, camera_z) = motion_vector_between(
            &previous_view_projection,
            &current_view_projection,
            current_world,
            current_world,
            resolution,
        )
        .expect("the current pose is on screen");
        let (accepted, untracked) = resolve_sample(
            &previous_view_projection,
            &current_view_projection,
            previous_world,
            current_world,
            (camera_velocity, camera_z),
            current,
            history,
            inv_resolution,
        );
        assert!(!accepted, "a model-only history cannot reproject a pose change");
        assert_eq!(untracked, current, "the old submission blended no pixel");

        // Despawn: the last submitted pose is still the previous frame's, and
        // the frame after the absence drops it.
        bones.begin(3);
        assert_eq!(bones.previous(entity), Some(second.as_slice()));
        bones.begin(4);
        assert_eq!(bones.previous(entity), None, "a despawned entity is retired");
    }

    #[test]
    fn non_finite_detail_inputs_are_sanitised_for_both_paths() {
        let hostile = MaterialTextures {
            detail_scale: Vec2::new(f32::NAN, f32::INFINITY),
            wrinkle_strength: f32::NAN,
            ..MaterialTextures::default()
        };
        // Same policy as the software deferred path: fall back per component
        // and clamp the strength instead of uploading NaN/inf to GL.
        let gpu = gpu_material_for_textured_range(&hostile);
        assert_eq!(gpu.detail_scale, Vec2::ONE);
        assert_eq!(gpu.wrinkle_strength, 0.0);
        let forward = forward_detail_inputs(&hostile);
        assert_eq!(forward.detail_scale, Vec2::ONE);
        assert_eq!(forward.wrinkle_strength, 0.0);

        // Finite values keep their authored scale and are clamped.
        let strong = MaterialTextures {
            detail_scale: Vec2::new(2.0, 3.0),
            wrinkle_strength: 7.0,
            ..MaterialTextures::default()
        };
        assert_eq!(
            gpu_material_for_textured_range(&strong).detail_scale,
            Vec2::new(2.0, 3.0)
        );
        assert_eq!(gpu_material_for_textured_range(&strong).wrinkle_strength, 1.0);
        assert_eq!(forward_detail_inputs(&strong).wrinkle_strength, 1.0);

        // Negative strength clamps to zero, never negative.
        let negative = MaterialTextures {
            wrinkle_strength: -3.0,
            ..MaterialTextures::default()
        };
        assert_eq!(gpu_material_for_textured_range(&negative).wrinkle_strength, 0.0);
        assert_eq!(forward_detail_inputs(&negative).wrinkle_strength, 0.0);
    }

    /// Pins the forward-fallback interface: `draw_textured` binds the detail and
    /// wrinkle maps on units 7/8 and the shared forward PBR shader declares the
    /// matching samplers, flags and scalars. Keeping this in lockstep with the
    /// shader is what stops the forward path silently dropping a populated slot.
    #[test]
    fn forward_fallback_shader_declares_detail_and_wrinkle_inputs() {
        for declaration in [
            "uniform sampler2D u_detail_map;",
            "uniform sampler2D u_wrinkle_map;",
            "uniform int u_has_detail;",
            "uniform int u_has_wrinkle;",
            "uniform vec2 u_detail_scale;",
            "uniform float u_wrinkle_strength;",
        ] {
            assert!(
                PBR_FRAGMENT_SHADER.contains(declaration),
                "forward PBR shader is missing {declaration}"
            );
        }
        // Same math as the deferred path: clamped albedo multiplier at the
        // scaled UV, wrinkle through the raw TBN blended by strength.
        assert!(PBR_FRAGMENT_SHADER.contains("texture(u_detail_map, v_uv * u_detail_scale)"));
        // The wrinkle map resolves through the same `uv * scale` as the detail
        // map, matching `DetailBinding::sample` in deferred.rs (one scaled UV
        // feeds both fetches). Pin the exact expression so the unscaled lookup
        // cannot silently come back.
        assert!(PBR_FRAGMENT_SHADER.contains("texture(u_wrinkle_map, v_uv * u_detail_scale)"));
        assert!(!PBR_FRAGMENT_SHADER.contains("texture(u_wrinkle_map, v_uv)"));
        assert!(PBR_FRAGMENT_SHADER.contains("albedo *= clamp(detail.rgb, 0.0, 1.0);"));
        assert!(PBR_FRAGMENT_SHADER.contains("T * wrinkle.x + B * wrinkle.y + N * wrinkle.z"));
        assert!(PBR_FRAGMENT_SHADER.contains("clamp(u_wrinkle_strength, 0.0, 1.0)"));
        assert!(PBR_FRAGMENT_SHADER.contains("N * (1.0 - strength) + perturbed * strength"));
    }

    #[test]
    fn forward_textured_material_carries_detail_inputs() {
        let material = MaterialTextures {
            detail: 14,
            wrinkle: 15,
            detail_scale: Vec2::new(2.5, 3.5),
            wrinkle_strength: 0.25,
            ..MaterialTextures::default()
        };
        let forward = forward_detail_inputs(&material);
        assert_eq!(forward.has_detail, 1, "detail map must be sampled");
        assert_eq!(forward.has_wrinkle, 1, "wrinkle map must be sampled");
        assert_eq!(forward.detail_scale, Vec2::new(2.5, 3.5));
        assert_eq!(forward.wrinkle_strength, 0.25);
        // Units match the deferred G-buffer and do not collide with 0/1/2.
        assert_eq!(forward.detail_unit, 7);
        assert_eq!(forward.wrinkle_unit, 8);

        // Absent maps disable sampling while keeping the neutral scalars.
        let absent = forward_detail_inputs(&MaterialTextures::default());
        assert_eq!(absent.has_detail, 0);
        assert_eq!(absent.has_wrinkle, 0);
        assert_eq!(absent.detail_scale, Vec2::ONE);
        assert_eq!(absent.wrinkle_strength, 1.0);
    }

    #[test]
    fn neutral_forward_material_disables_detail_and_wrinkle() {
        assert_eq!(NEUTRAL_MATERIAL.has_detail, 0);
        assert_eq!(NEUTRAL_MATERIAL.has_wrinkle, 0);
        assert_eq!(NEUTRAL_MATERIAL.detail_map, DETAIL_TEXTURE_UNIT as i32);
        assert_eq!(NEUTRAL_MATERIAL.wrinkle_map, WRINKLE_TEXTURE_UNIT as i32);
    }

    /// Every `u_has_*` flag the forward shader declares is written by the
    /// explicit forward state, so no pass can inherit one from the previous.
    ///
    /// This is the anti-drift pin for `ForwardMapFlags`: the declared set is
    /// parsed out of the shader, not restated, so adding a sixth `u_has_*`
    /// uniform fails here until the state covers it.
    #[test]
    fn explicit_forward_map_flags_cover_every_declared_has_flag() {
        use std::collections::BTreeSet;

        let declared: BTreeSet<&str> = PBR_FRAGMENT_SHADER
            .lines()
            .filter_map(|line| {
                line.trim()
                    .strip_prefix("uniform int ")
                    .and_then(|rest| rest.strip_suffix(';'))
                    .filter(|name| name.starts_with("u_has_"))
            })
            .collect();
        assert_eq!(
            declared,
            [
                "u_has_texture",
                "u_has_normal_map",
                "u_has_specular_map",
                "u_has_detail",
                "u_has_wrinkle"
            ]
            .into_iter()
            .collect::<BTreeSet<_>>(),
            "the forward shader's has-flags changed; extend ForwardMapFlags"
        );

        // Every state the explicit blocks use writes all of them exactly once,
        // and only `draw_textured` ever enables detail/wrinkle.
        for flags in [
            ForwardMapFlags::new(true, false, false),
            ForwardMapFlags::new(false, false, false),
            ForwardMapFlags::new(false, true, false),
        ] {
            let uploads = flags.uploads();
            let names: BTreeSet<&str> = uploads.iter().map(|(name, _)| *name).collect();
            assert_eq!(names, declared, "{flags:?} must write every declared flag");
            assert_eq!(uploads.len(), declared.len(), "{flags:?}: duplicate writes");
            assert_eq!(flags.has_detail, 0);
            assert_eq!(flags.has_wrinkle, 0);
        }
    }

    /// The textured draw writes every `u_has_*` the forward shader declares,
    /// with detail/wrinkle enabled exactly when the range binds those maps.
    ///
    /// The declared set is parsed out of the shader like the wave-11 L4 pin, so
    /// a new flag cannot be added without the textured path covering it.
    #[test]
    fn textured_forward_draw_sets_every_declared_has_flag() {
        use std::collections::BTreeSet;

        let declared: BTreeSet<&str> = PBR_FRAGMENT_SHADER
            .lines()
            .filter_map(|line| {
                line.trim()
                    .strip_prefix("uniform int ")
                    .and_then(|rest| rest.strip_suffix(';'))
                    .filter(|name| name.starts_with("u_has_"))
            })
            .collect();

        // A fully populated range writes every flag once, all enabled.
        let full = MaterialTextures {
            diffuse: 1,
            normal: 2,
            specular: 3,
            detail: 4,
            wrinkle: 5,
            ..MaterialTextures::default()
        };
        let flags = forward_textured_flags(&full, forward_detail_inputs(&full));
        let uploads = flags.uploads();
        let names: BTreeSet<&str> = uploads.iter().map(|(name, _)| *name).collect();
        assert_eq!(
            names, declared,
            "a textured draw must write every declared flag"
        );
        assert_eq!(uploads.len(), declared.len(), "duplicate writes");
        assert_eq!(
            (
                flags.has_texture,
                flags.has_normal_map,
                flags.has_specular_map
            ),
            (1, 1, 1)
        );
        assert_eq!((flags.has_detail, flags.has_wrinkle), (1, 1));

        // An absent map still gets its flag written, just disabled: the shader
        // must never sample unit 7/8 when the range bound nothing there.
        let neutral = MaterialTextures::default();
        let flags = forward_textured_flags(&neutral, forward_detail_inputs(&neutral));
        assert_eq!(flags.uploads().len(), declared.len());
        assert_eq!((flags.has_detail, flags.has_wrinkle), (0, 0));
    }

    #[test]
    fn textured_range_counts_are_clamped_to_the_index_buffer() {
        let indices = [10u32, 11, 12, 13];
        // A public range can overstate its count: the draw must stay inside
        // the index buffer.
        let (range, count) = range_indices(&indices, 1, 99).unwrap();
        assert_eq!(range, &indices[1..]);
        assert_eq!(count, 3);
        // Empty and out-of-bounds ranges are skipped, never drawn.
        assert!(range_indices(&indices, 4, 1).is_none());
        assert!(range_indices(&indices, 2, 0).is_none());
        assert!(range_indices(&indices, 9, 1).is_none());
        // A well-formed range is passed through unchanged.
        let (range, count) = range_indices(&indices, 0, 2).unwrap();
        assert_eq!(range, &indices[..2]);
        assert_eq!(count, 2);
    }

    #[test]
    fn hostile_camera_views_are_sanitised_before_uniforms() {
        let nan = CameraView {
            pos: Vec3::splat(f32::NAN),
            look: Vec3::splat(f32::INFINITY),
            fov_deg: f32::NAN,
        };
        let clean = sanitized_camera_view(&nan);
        assert!([clean.pos.x, clean.pos.y, clean.pos.z]
            .iter()
            .all(|v| v.is_finite()));
        assert!([clean.look.x, clean.look.y, clean.look.z]
            .iter()
            .all(|v| v.is_finite()));
        assert!(clean.fov_deg.is_finite());

        // The matrices derived from the sanitised view are finite too.
        let proj = Mat4::perspective(
            clean.fov_deg.to_radians(),
            16.0 / 9.0,
            CAMERA_NEAR,
            CAMERA_FAR,
        );
        assert!(proj.m.iter().all(|v| v.is_finite()));
        let view = Mat4::look_at(clean.pos, clean.look, Vec3::UP);
        assert!(view.m.iter().all(|v| v.is_finite()));

        // Legitimate values pass through untouched; an impossible fov is
        // clamped to the invertible range.
        let normal = CameraView::default();
        assert_eq!(sanitized_camera_view(&normal).fov_deg, normal.fov_deg);
        let wide = CameraView {
            fov_deg: 400.0,
            ..normal
        };
        assert_eq!(sanitized_camera_view(&wide).fov_deg, 179.0);
    }

    #[test]
    fn taa_toggle_is_only_available_on_the_deferred_path() {
        // Both the active path and a live pipeline are required.
        assert!(taa_available(true, true));
        assert!(!taa_available(false, true), "forward path has no TAA");
        assert!(!taa_available(true, false), "no pipeline, no TAA");
        assert!(!taa_available(false, false));
    }

    /// The overlays join the HDR chain only when a TAA resolve will
    /// accumulate them; every other combination keeps the legacy chain, which
    /// is the exact pre-TAA-05 image. The GPU crawl pin measures both arms.
    #[test]
    fn overlays_join_the_hdr_chain_only_when_taa_accumulates() {
        assert!(overlays_join_hdr(true, true));
        assert!(
            !overlays_join_hdr(true, false),
            "the legacy arm must stay available for the exact pre-TAA-05 image"
        );
        assert!(
            !overlays_join_hdr(false, true),
            "there is no history to join without TAA"
        );
        assert!(!overlays_join_hdr(false, false));
    }

    /// The overlay policy is a setting now, but its history contract is not
    /// optional: a change moves the overlays to the other chain, whose colours
    /// the history still holds, so exactly one drop is requested per change -
    /// and none for re-applying the same value (startup, unrelated saves).
    #[test]
    fn changing_the_overlay_policy_requests_exactly_one_history_drop() {
        let mut policy = OverlayPolicy::default();
        assert!(policy.in_hdr, "the default must reproduce today's image");
        assert!(overlays_join_hdr(true, policy.in_hdr));

        assert!(!policy.set(true), "re-applying the default is a no-op");
        assert_eq!(policy.resets, 0, "a no-op must not drop history");

        assert!(policy.set(false), "a toggle changes the policy");
        assert_eq!(policy.resets, 1, "one change requests exactly one drop");
        assert!(
            !overlays_join_hdr(true, policy.in_hdr),
            "the toggle must change the routing"
        );

        assert!(!policy.set(false));
        assert_eq!(policy.resets, 1, "the same value must not drop again");

        assert!(policy.set(true));
        assert_eq!(policy.resets, 2);
        assert!(overlays_join_hdr(true, policy.in_hdr));

        // Pin the single production call site: a second unguarded reset in
        // the setter (or elsewhere in the renderer) would throw history away.
        let source = include_str!("render.rs");
        let production = &source[..source.find("mod tests {").expect("the test module")];
        assert_eq!(
            production.matches("reset_taa_history()").count(),
            1,
            "only the overlay policy setter may request a TAA history drop"
        );
    }

    /// Presented frames before the settled TAA decay starts: the first jitter
    /// cycle keeps the exact frame-counted running mean `n / (n + 1)`, which
    /// is deliberately independent of frame time and so carries no rate
    /// information to pin.
    const TAA_RUNNING_MEAN_FRAMES: u32 = 16;

    /// Per-second log decay of the TAA history when `seconds` of simulated
    /// time are presented at `hz`, with `frame_time` mapping a present's fixed
    /// steps to the seconds it forwards.
    ///
    /// Mirrors the app loop: the fixed-step accumulator hands each present its
    /// share of 60 Hz simulation steps, `begin_frame` forwards exactly those
    /// steps as the frame time, and the resolve weights the history by
    /// [`taa_history_weight_at`]. Only presents past the running-mean window
    /// are measured, and the result is normalised by their simulated time, so
    /// the schedules are compared on the settled decay alone.
    fn replay_taa_decay(hz: u32, seconds: u32, frame_time: impl Fn(u32) -> f32) -> f32 {
        const SIM_HZ: u32 = 60;
        let mut budget = 0;
        let mut steps_total = 0u32;
        let mut log_history = 0.0f64;
        let mut simulated = 0.0f64;
        for frame in 0..hz * seconds {
            budget += SIM_HZ;
            let steps = budget / hz;
            budget %= hz;
            steps_total += steps;
            let dt = frame_time(steps);
            let weight = taa_history_weight_at(frame, dt);
            if frame >= TAA_RUNNING_MEAN_FRAMES {
                log_history += (weight as f64).ln();
                // Normalise by the time actually simulated, never by what a
                // (possibly defective) forwarder claimed: the unwired replay
                // must show its real per-second decay.
                simulated += steps as f64 * crate::FIXED_DT as f64;
            }
        }
        assert_eq!(budget, 0, "a whole number of seconds must spend the budget");
        assert_eq!(
            steps_total,
            SIM_HZ * seconds,
            "every schedule must simulate the same number of steps"
        );
        (log_history / simulated) as f32
    }

    #[test]
    fn taa_decay_follows_simulated_time_not_presentation_rate() {
        // The 60 fps reference: `ln(0.9) * 60` per second, the ghost time
        // constant the fixed per-frame 0.9 weight had only at 60 Hz.
        let reference = 60.0 * 0.9f32.ln();
        let at_60 = replay_taa_decay(60, 30, taa_frame_seconds);
        assert!(
            (at_60 - reference).abs() <= reference.abs() * 1e-3,
            "the 60 Hz replay {at_60} is not the reference decay {reference}"
        );
        for hz in [20u32, 144] {
            let rate = replay_taa_decay(hz, 30, taa_frame_seconds);
            assert!(
                (rate - at_60).abs() <= at_60.abs() * 1e-4,
                "{hz} Hz decays at {rate} per second, the 60 Hz reference at {at_60}"
            );
            // Premise of the regression: without the forwarding the resolve
            // keeps the 60 fps reference frame time, and the same schedules
            // decay at `ln(0.9) * hz` instead - a different time constant at
            // both rates, so the assertions above are exactly what a revert
            // to a constant frame time breaks.
            let unwired = replay_taa_decay(hz, 30, |_| crate::FIXED_DT);
            assert!(
                (unwired - at_60).abs() > at_60.abs() * 0.5,
                "{hz} Hz already matches without the forwarding ({unwired}), \
                 the replay is not discriminating"
            );
        }

        // One present forwards exactly the time it simulated: a redraw that
        // simulated nothing is no elapsed time (the history is kept whole),
        // and a caught-up present ages the history by all its steps.
        assert_eq!(taa_frame_seconds(0), 0.0);
        assert_eq!(taa_frame_seconds(1), crate::FIXED_DT);
        assert_eq!(taa_frame_seconds(3), 3.0 * crate::FIXED_DT);
        assert_eq!(taa_history_weight_at(100, taa_frame_seconds(0)), 1.0);
    }

    #[test]
    fn remote_entities_keep_kind_model_pose_and_build_geometry() {
        let entities = [
            NetplayEntity::new(
                1,
                Vec3::new(2.0, 0.0, -1.0),
                Vec3::ZERO,
                std::f32::consts::FRAC_PI_2,
            )
            .with_kind(EntityKind::Vehicle)
            .with_model(1),
            NetplayEntity::new(2, Vec3::new(-3.0, 1.0, 4.0), Vec3::ZERO, 0.0)
                .with_kind(EntityKind::Ped)
                .with_model(2),
        ];

        let draws = remote_entity_draws(&entities);
        assert_eq!(draws.len(), 2);
        assert_eq!(
            (draws[0].id, draws[0].kind, draws[0].model),
            (1, EntityKind::Vehicle, 1)
        );
        assert_eq!(draws[0].position, entities[0].position);
        assert_eq!(draws[0].heading, entities[0].yaw);
        // Kind and model both shape the body.
        assert_ne!(draws[0].half_extents(), draws[1].half_extents());
        assert_ne!(draws[0].color(), draws[1].color());

        let mut out = MeshBuf::new();
        assert_eq!(push_remote_entities(&mut out, &entities), 2);
        assert_eq!(out.tri_count(), 24, "two boxes are 12 triangles each");
        assert!(out.verts.iter().all(|v| {
            v.position.x.is_finite() && v.position.y.is_finite() && v.position.z.is_finite()
        }));

        // The first box is centred on the replicated pose...
        let first = &out.verts[..24];
        let center = first
            .iter()
            .fold(Vec3::ZERO, |sum, v| sum + v.position)
            * (1.0 / 24.0);
        assert!((center - draws[0].center()).length() < 1e-4);
        // ...and the heading turned the long vehicle axis onto x.
        let min_x = first
            .iter()
            .map(|v| v.position.x)
            .fold(f32::INFINITY, f32::min);
        let max_x = first
            .iter()
            .map(|v| v.position.x)
            .fold(f32::NEG_INFINITY, f32::max);
        assert!(
            ((max_x - min_x) * 0.5 - draws[0].half_extents().z).abs() < 1e-4,
            "a quarter-turn vehicle must extend by its half length along x"
        );
    }

    #[test]
    fn remote_entities_skip_poisoned_poses_and_ground_like_bodies() {
        let poisoned = NetplayEntity::new(9, Vec3::new(f32::NAN, 0.0, 0.0), Vec3::ZERO, 0.0);
        assert!(remote_entity_draws(&[poisoned]).is_empty());
        let mut out = MeshBuf::new();
        assert_eq!(push_remote_entities(&mut out, &[poisoned]), 0);
        assert!(out.is_empty(), "a poisoned pose must write no vertices");

        let entities = [
            NetplayEntity::new(1, Vec3::new(0.0, 0.0, 0.0), Vec3::ZERO, 0.0)
                .with_kind(EntityKind::Player),
            NetplayEntity::new(2, Vec3::new(4.0, 0.0, 0.0), Vec3::ZERO, 0.0)
                .with_kind(EntityKind::Vehicle),
        ];
        let mut casters = Vec::new();
        assert_eq!(push_remote_shadow_casters(&mut casters, &entities), 2);
        assert_eq!(casters[0].kind, ShadowKind::Character);
        assert_eq!(casters[1].kind, ShadowKind::Vehicle);
        assert!(casters.iter().all(|caster| caster.grounded));
        assert_eq!(casters[0].pos, entities[0].position);
        assert_eq!(casters[0].yaw, entities[0].yaw);
    }

    /// The production remote path: each replicated body is emitted in local
    /// space with its own run, so the history can follow one entity by id and
    /// place its slice with the entity's model. The world-space helper
    /// expresses neither.
    #[test]
    fn remote_entity_runs_pair_each_body_with_its_model() {
        let entities = [
            NetplayEntity::new(
                1,
                Vec3::new(2.0, 0.0, -1.0),
                Vec3::ZERO,
                std::f32::consts::FRAC_PI_2,
            )
            .with_kind(EntityKind::Vehicle)
            .with_model(1),
            NetplayEntity::new(2, Vec3::new(-3.0, 1.0, 4.0), Vec3::ZERO, 0.0)
                .with_kind(EntityKind::Ped)
                .with_model(2),
        ];
        let draws = remote_entity_draws(&entities);
        let mut out = MeshBuf::new();
        let mut runs = Vec::new();
        assert_eq!(push_remote_entity_runs(&mut out, &mut runs, &entities), 2);
        assert_eq!(runs.len(), 2, "one run per drawn entity");

        // The runs partition the merged index buffer in submission order and
        // carry each entity's identity and placement.
        let mut cursor = 0;
        for (run, draw) in runs.iter().zip(&draws) {
            assert_eq!(run.entity_id, remote_entity_id(draw.id));
            assert_eq!(run.index_start, cursor);
            assert_eq!(run.index_count, 36, "one box is 12 triangles");
            assert_eq!(run.model, draw.transform());
            cursor += run.index_count;
        }
        assert_eq!(cursor as usize, out.indices.len());

        // Every body is local-space (its vertices centre on the origin); the
        // run's model is what puts it at the replicated pose.
        for (run, draw) in runs.iter().zip(&draws) {
            let start = run.index_start as usize;
            let end = start + run.index_count as usize;
            let mut used: Vec<u32> = out.indices[start..end].to_vec();
            used.sort_unstable();
            used.dedup();
            let center = used.iter().fold(Vec3::ZERO, |sum, index| {
                sum + out.verts[*index as usize].position
            }) * (1.0 / used.len() as f32);
            assert!(
                center.length() < 1e-5,
                "the body must be emitted at the origin"
            );
            let placed = run.model.transform_point(center);
            assert!(
                (placed - draw.center()).length() < 1e-4,
                "the run's model must place the body at the replicated pose"
            );
        }
    }

    /// A replicated pose the GPU cannot take is dropped before it writes a
    /// vertex or a run: a run without geometry would index an empty slice.
    #[test]
    fn remote_entity_runs_skip_poisoned_poses() {
        let poisoned = NetplayEntity::new(9, Vec3::new(f32::NAN, 0.0, 0.0), Vec3::ZERO, 0.0);
        let mut out = MeshBuf::new();
        let mut runs = Vec::new();
        assert_eq!(push_remote_entity_runs(&mut out, &mut runs, &[poisoned]), 0);
        assert!(out.is_empty(), "a poisoned pose must write no vertices");
        assert!(runs.is_empty(), "a poisoned pose must leave no run");
    }

    // -- district batching -------------------------------------------------

    /// Allowed number of objects the conservative sphere test may keep beyond
    /// the brute-force 1280x720 reference view.
    ///
    /// The sphere test never drops a visible object; it can only keep one whose
    /// box corners all fell outside the clip volume because the sphere
    /// straddles a plane. The reference scene measures zero extras today; the
    /// tolerance keeps a couple of legitimate boundary keeps from turning a
    /// future, slightly different prop mesh into a false failure.
    const REFERENCE_FRAME_TOLERANCE: usize = 4;

    /// LOD mesh for one level: a full box at LOD0 and a flat quad below it, so
    /// triangle counts differ between levels.
    fn district_lod_mesh(level: usize) -> Mesh {
        let mut buf = MeshBuf::new();
        if level == 0 {
            buf.aabb(Vec3::ZERO, Vec3::splat(0.5), Vec4::ONE, 1.0);
        } else {
            buf.quad(
                Vec3::new(-0.5, 0.0, -0.5),
                Vec3::new(0.5, 0.0, -0.5),
                Vec3::new(0.5, 0.0, 0.5),
                Vec3::new(-0.5, 0.0, 0.5),
                Vec3::UP,
                Vec4::ONE,
            );
        }
        Mesh::new(format!("prop-lod{level}"))
            .with_vertices(buf.verts)
            .with_indices(buf.indices)
    }

    /// A three-level prototype chain with the given LOD bounds.
    fn district_group(metric: LodMetric, bounds: [f32; 3]) -> MeshLodGroup {
        let mut group = MeshLodGroup::new(metric);
        for (level, bound) in bounds.into_iter().enumerate() {
            group = group.with_level(district_lod_mesh(level), bound);
        }
        group
    }

    /// Camera at `position` looking at `look`, built like the Prologue's own.
    fn district_camera(
        position: Vec3,
        look: Vec3,
        fov_deg: f32,
        width: u32,
        height: u32,
    ) -> DistrictCamera {
        DistrictCamera::from_view(
            &CameraView {
                pos: position,
                look,
                fov_deg,
            },
            width,
            height,
        )
    }

    /// Whether a world point lands inside the OpenGL clip volume.
    fn point_in_clip(view_projection: &Mat4, point: Vec3) -> bool {
        let clip = *view_projection * Vec4::new(point.x, point.y, point.z, 1.0);
        clip.w > 0.0
            && clip.x.abs() <= clip.w
            && clip.y.abs() <= clip.w
            && clip.z.abs() <= clip.w
    }

    /// Every transform the plan submits, as exact bits.
    fn planned_transforms(plan: &DistrictPlan) -> std::collections::BTreeSet<[u32; 16]> {
        plan.batches
            .iter()
            .flat_map(|batch| batch.instances.iter())
            .map(|instance| instance.transform.m.map(f32::to_bits))
            .collect()
    }

    /// A district-sized crowd must cost a handful of batch draws, not one
    /// draw per object, and the triangle counter must be the selected LOD
    /// levels' geometry, not LOD0's.
    #[test]
    fn district_crowd_submits_in_batches_not_per_object() {
        let mut scene = DistrictScene::new();
        let prototype = scene
            .register_prototype(district_group(
                LodMetric::Distance,
                [30.0, 80.0, f32::INFINITY],
            ))
            .expect("prototype");

        // 10,000 props across the four materials, spread far enough along +Z
        // that all three LOD levels are selected, all inside the frustum.
        const PER_MATERIAL: u32 = 2_500;
        for material in DistrictMaterial::ALL {
            for i in 0..PER_MATERIAL {
                let x = (i % 10) as f32 - 5.0;
                let z = 10.0 + (i / 10) as f32 * 0.5;
                scene.add_object(DistrictObject::new(
                    prototype,
                    material,
                    Mat4::translation(Vec3::new(x, 0.0, z)),
                    0,
                ));
            }
        }
        let camera = district_camera(Vec3::ZERO, Vec3::new(0.0, 0.0, 1.0), 58.0, 1280, 720);
        let plan = scene.plan(&camera);

        assert_eq!(plan.stats.objects, 10_000);
        assert_eq!(plan.stats.resident, 10_000);
        assert_eq!(plan.stats.invalid, 0);
        assert_eq!(plan.stats.unresolved, 0);
        assert_eq!(plan.stats.culled, 0, "every prop was placed inside the view");
        assert_eq!(plan.stats.visible, 10_000);
        // One key per (prototype, LOD, material): 1 * 3 * 4 = 12.
        assert_eq!(plan.stats.batches, 12);
        assert_eq!(plan.batches.len() as u32, plan.stats.batches);
        assert_eq!(
            plan.stats.visible,
            plan.batches
                .iter()
                .map(|batch| batch.instances.len() as u32)
                .sum::<u32>()
        );
        assert_eq!(
            plan.stats.lod_instances.iter().sum::<u32>(),
            plan.stats.visible
        );
        assert!(plan.stats.lod_instances[..3].iter().all(|count| *count > 0));
        assert_eq!(plan.stats.lod_instances[3], 0, "only three levels exist");

        // The counter is the drawn geometry: every batch contributes its
        // selected level's triangles per instance.
        let expected: u32 = plan
            .batches
            .iter()
            .map(|batch| {
                let group = &scene.prototypes[batch.key.mesh_id as usize];
                group.levels[batch.key.lod as usize].mesh.triangle_count() as u32
                    * batch.instances.len() as u32
            })
            .sum();
        assert_eq!(plan.stats.triangles, expected);
        let full_detail: u32 = 10_000 * district_lod_mesh(0).triangle_count() as u32;
        assert!(
            plan.stats.triangles < full_detail / 2,
            "LOD saved nothing: {} of {full_detail} triangles",
            plan.stats.triangles
        );

        println!(
            "district batching: {} objects -> {} batches, {} triangles (LOD0 would be {full_detail})",
            plan.stats.visible, plan.stats.batches, plan.stats.triangles
        );
    }

    /// Objects behind the camera (or outside the cone or the far plane) are
    /// rejected; the one in front is submitted. The frustum stays
    /// conservative at a boundary instead of dropping a straddling sphere.
    #[test]
    fn district_culling_rejects_objects_behind_the_camera() {
        let mut scene = DistrictScene::new();
        let prototype = scene
            .register_prototype(district_group(LodMetric::Distance, [f32::INFINITY; 3]))
            .expect("prototype");
        for position in [
            Vec3::new(0.0, 0.0, 10.0),
            Vec3::new(0.0, 0.0, -10.0),
            Vec3::new(100.0, 0.0, 10.0),
            Vec3::new(0.0, 0.0, CAMERA_FAR + 50.0),
        ] {
            scene.add_object(DistrictObject::new(
                prototype,
                DistrictMaterial::Street,
                Mat4::translation(position),
                0,
            ));
        }
        let camera = district_camera(Vec3::ZERO, Vec3::new(0.0, 0.0, 1.0), 58.0, 1280, 720);
        let plan = scene.plan(&camera);

        assert_eq!(plan.stats.objects, 4);
        assert_eq!(plan.stats.culled, 3);
        assert_eq!(plan.stats.visible, 1);
        let drawn = planned_transforms(&plan);
        assert!(drawn.contains(
            &Mat4::translation(Vec3::new(0.0, 0.0, 10.0))
                .m
                .map(f32::to_bits)
        ));

        // Conservative at the boundary: a sphere reaching into the frustum is
        // kept even when its centre is behind the near plane.
        let mut boundary = DistrictScene::new();
        let mut big = MeshBuf::new();
        big.aabb(Vec3::ZERO, Vec3::splat(5.0), Vec4::ONE, 1.0);
        let big = Mesh::new("big")
            .with_vertices(big.verts)
            .with_indices(big.indices);
        let prototype = boundary
            .register_prototype(
                MeshLodGroup::new(LodMetric::Distance).with_level(big, f32::INFINITY),
            )
            .expect("prototype");
        boundary.add_object(DistrictObject::new(
            prototype,
            DistrictMaterial::Street,
            Mat4::translation(Vec3::new(0.0, 0.0, -5.0)),
            0,
        ));
        assert_eq!(
            boundary.plan(&camera).stats.visible,
            1,
            "a straddling sphere must be kept"
        );
    }

    /// Deterministic street-sized reference scene for the 1280x720 pin: a
    /// grid of props with three prototypes, all four materials and two stream
    /// chunks, all resident.
    fn reference_district() -> DistrictScene {
        let mut scene = DistrictScene::new();
        let prototypes: Vec<u32> = (0..3)
            .map(|i| {
                scene
                    .register_prototype(district_group(
                        LodMetric::Distance,
                        [25.0 + i as f32 * 5.0, 80.0, f32::INFINITY],
                    ))
                    .expect("prototype")
            })
            .collect();
        let mut index = 0u32;
        for row in 0..16 {
            for col in 0..16 {
                let prototype = prototypes[(row + col) % prototypes.len()];
                let material = DistrictMaterial::ALL[(row * col) % DistrictMaterial::ALL.len()];
                let transform = Mat4::translation(Vec3::new(
                    col as f32 * 4.0 - 30.0,
                    0.0,
                    row as f32 * 6.0 - 6.0,
                )) * Mat4::rotation_y((index % 8) as f32 * 0.125);
                scene.add_object(DistrictObject::new(
                    prototype,
                    material,
                    transform,
                    index % 2,
                ));
                index += 1;
            }
        }
        scene
    }

    /// The 1280x720 reference frame on the fixed camera: nothing the brute
    /// force clip test calls visible may be culled, and the conservative
    /// sphere test may only add objects that straddle a frustum plane.
    #[test]
    fn district_reference_frame_at_1280x720_stays_within_tolerance() {
        let scene = reference_district();
        let camera = DistrictCamera::from_view(&CameraView::default(), 1280, 720);
        let plan = scene.plan(&camera);

        // Independent reference: project every corner of each object's LOD0
        // box and keep the object when any corner lands in the clip volume.
        let mut reference: Vec<Mat4> = Vec::new();
        for object in &scene.objects {
            if !scene.chunk_is_resident(object.chunk)
                || !object.transform.m.iter().all(|value| value.is_finite())
            {
                continue;
            }
            let group = &scene.prototypes[object.prototype as usize];
            let (min, max) = group.levels[0].mesh.bounding_box;
            let corners = (0..8).map(|corner| {
                Vec3::new(
                    if corner & 1 == 0 { min.x } else { max.x },
                    if corner & 2 == 0 { min.y } else { max.y },
                    if corner & 4 == 0 { min.z } else { max.z },
                )
            });
            if corners
                .map(|corner| object.transform.transform_point(corner))
                .any(|point| point_in_clip(&camera.view_projection, point))
            {
                reference.push(object.transform);
            }
        }

        let planned = planned_transforms(&plan);
        for transform in &reference {
            assert!(
                planned.contains(&transform.m.map(f32::to_bits)),
                "a reference-visible object was culled: {transform:?}"
            );
        }
        assert!(
            plan.stats.visible as usize >= reference.len(),
            "the plan lost reference-visible objects"
        );
        let extra = plan.stats.visible as usize - reference.len();
        assert!(
            extra <= REFERENCE_FRAME_TOLERANCE,
            "{extra} conservative extras over the brute-force view \
             (tolerance {REFERENCE_FRAME_TOLERANCE})"
        );
        assert_eq!(planned.len(), plan.stats.visible as usize);

        println!(
            "1280x720 reference frame: {} objects, {} visible (brute force {}), \
             {} batches, {} triangles",
            plan.stats.objects,
            plan.stats.visible,
            reference.len(),
            plan.stats.batches,
            plan.stats.triangles
        );
    }

    /// Snapshot of the Prologue's private frustum predicate, exactly as it was
    /// before the refactor to [`Frustum`].
    ///
    /// Test-only oracle: the shipped code keeps the engine type, and this copy
    /// exists so the pins below can prove the visible set did not move. It is
    /// the old code verbatim, including its quirks (a NaN radius is infinite,
    /// a negative infinite one is not), so it must never be "fixed".
    struct LegacyFrustum {
        planes: [Vec4; 6],
    }

    impl LegacyFrustum {
        fn from_view_projection(view_projection: &Mat4) -> Self {
            let m = &view_projection.m;
            let row = |r: usize| Vec4::new(m[r], m[4 + r], m[8 + r], m[12 + r]);
            let (x, y, z, w) = (row(0), row(1), row(2), row(3));
            Self {
                planes: [
                    legacy_normalize_plane(w + x),
                    legacy_normalize_plane(w - x),
                    legacy_normalize_plane(w + y),
                    legacy_normalize_plane(w - y),
                    legacy_normalize_plane(w + z),
                    legacy_normalize_plane(w - z),
                ],
            }
        }

        fn intersects_sphere(&self, center: Vec3, radius: f32) -> bool {
            if !vec3_is_finite(center) {
                return true;
            }
            let radius = if radius.is_nan() {
                f32::INFINITY
            } else {
                radius
            };
            self.planes.iter().all(|plane| {
                plane.x * center.x + plane.y * center.y + plane.z * center.z + plane.w
                    >= -radius
            })
        }
    }

    fn legacy_normalize_plane(plane: Vec4) -> Vec4 {
        let length = Vec3::new(plane.x, plane.y, plane.z).length();
        if !length.is_finite() || length <= 1.0e-6 {
            return Vec4::new(0.0, 0.0, 0.0, 1.0);
        }
        plane * (1.0 / length)
    }

    /// The refactor to [`Frustum`] keeps the 1280x720 reference frame exactly:
    /// the same counters and the same submitted transforms as the private
    /// predicate produced. The expected transform set is recomputed from the
    /// legacy snapshot instead of stored, so the pin follows the scene if a
    /// future change adds props while still demanding plan == old predicate.
    #[test]
    fn district_reference_frame_is_unchanged_by_the_frustum_refactor() {
        let scene = reference_district();
        let camera = DistrictCamera::from_view(&CameraView::default(), 1280, 720);
        let plan = scene.plan(&camera);

        // Captured from the private predicate before the refactor.
        assert_eq!(plan.stats.objects, 256);
        assert_eq!(plan.stats.resident, 256);
        assert_eq!(plan.stats.invalid, 0);
        assert_eq!(plan.stats.unresolved, 0);
        assert_eq!(plan.stats.culled, 60);
        assert_eq!(plan.stats.visible, 196);
        assert_eq!(plan.stats.batches, 35);
        assert_eq!(plan.stats.triangles, 702);

        // Every object the old predicate kept is submitted, and nothing else.
        let legacy = LegacyFrustum::from_view_projection(&camera.view_projection);
        let mut expected = std::collections::BTreeSet::new();
        for object in &scene.objects {
            if !scene.chunk_is_resident(object.chunk)
                || !object.transform.m.iter().all(|value| value.is_finite())
            {
                continue;
            }
            let group = &scene.prototypes[object.prototype as usize];
            let (center, radius) = group.levels[0].mesh.bounding_sphere;
            let world_center = object.transform.transform_point(center);
            let world_radius = sphere_world_radius(radius, &object.transform);
            if legacy.intersects_sphere(world_center, world_radius) {
                expected.insert(object.transform.m.map(f32::to_bits));
            }
        }
        assert_eq!(planned_transforms(&plan), expected);
    }

    /// The per-object scale cache must agree with the transform it was built
    /// from under non-uniform scale: the planner culls exactly what an
    /// independent bounding-sphere test on the full transform rejects.
    ///
    /// The other district pins only place translated/rotated props (unit
    /// scale), so this is the one that would catch a cached scale going stale
    /// or being paired with the wrong object.
    #[test]
    fn district_scale_cache_matches_the_transform() {
        let mut scene = DistrictScene::new();
        let prototype = scene
            .register_prototype(district_group(LodMetric::Distance, [f32::INFINITY; 3]))
            .expect("prototype");
        for (index, scale) in [
            Vec3::new(2.0, 0.5, 1.0),
            Vec3::new(0.25, 4.0, 0.5),
            Vec3::new(3.0, 3.0, 3.0),
        ]
        .into_iter()
        .enumerate()
        {
            for z in [-60.0f32, 5.0, 40.0] {
                scene.add_object(DistrictObject::new(
                    prototype,
                    DistrictMaterial::Street,
                    Mat4::translation(Vec3::new(index as f32 * 2.0, 0.0, z))
                        * Mat4::rotation_y(0.6)
                        * Mat4::identity().scale(scale),
                    0,
                ));
            }
        }
        let camera = district_camera(Vec3::ZERO, Vec3::new(0.0, 0.0, 1.0), 58.0, 1280, 720);
        let plan = scene.plan(&camera);

        let frustum = Frustum::from_view_projection(&camera.view_projection);
        let (center, radius) = scene.prototype(prototype).expect("prototype").levels[0]
            .mesh
            .bounding_sphere;
        let expected: std::collections::BTreeSet<[u32; 16]> = scene
            .objects()
            .iter()
            .filter(|object| {
                let world_center = object.transform.transform_point(center);
                let world_radius = sphere_world_radius(radius, &object.transform);
                frustum.intersects_sphere(world_center, world_radius)
            })
            .map(|object| object.transform.m.map(f32::to_bits))
            .collect();

        assert_eq!(planned_transforms(&plan), expected);
        assert_eq!(plan.stats.visible as usize, expected.len());
        assert_eq!(plan.stats.culled as usize, 9 - expected.len());
        assert!(
            plan.stats.visible > 0 && plan.stats.culled > 0,
            "the spread must straddle the frustum to prove anything"
        );
    }

    /// An untrusted bound is still visible through the engine frustum: a
    /// non-finite centre or radius keeps the object even behind the camera,
    /// where a trusted bound is culled.
    #[test]
    fn district_hostile_bounds_stay_visible_through_the_engine_frustum() {
        let mut scene = DistrictScene::new();
        let hostile = [
            (Vec3::new(f32::NAN, 0.0, 0.0), 1.0),
            (Vec3::new(f32::INFINITY, 0.0, 0.0), 1.0),
            (Vec3::ZERO, f32::NAN),
            (Vec3::ZERO, f32::NEG_INFINITY),
            (Vec3::ZERO, f32::INFINITY),
        ];
        for &(center, radius) in &hostile {
            let mut group = district_group(LodMetric::Distance, [f32::INFINITY; 3]);
            group.levels[0].mesh.bounding_sphere = (center, radius);
            let prototype = scene.register_prototype(group).expect("prototype");
            scene.add_object(DistrictObject::new(
                prototype,
                DistrictMaterial::Street,
                // Behind the camera: only an untrusted bound can keep it.
                Mat4::translation(Vec3::new(0.0, 0.0, -50.0)),
                0,
            ));
        }
        let camera = district_camera(Vec3::ZERO, Vec3::new(0.0, 0.0, 1.0), 58.0, 1280, 720);
        let plan = scene.plan(&camera);
        assert_eq!(plan.stats.objects, hostile.len() as u32);
        assert_eq!(
            plan.stats.culled, 0,
            "an untrusted bound must never be culled"
        );
        assert_eq!(plan.stats.visible, hostile.len() as u32);
    }

    /// Streaming keeps the whole district in the scene but plans and draws
    /// only resident chunks; clearing the filter restores the exact old plan.
    #[test]
    fn district_streaming_draws_only_resident_chunks() {
        let mut scene = DistrictScene::new();
        let prototype = scene
            .register_prototype(district_group(LodMetric::Distance, [f32::INFINITY; 3]))
            .expect("prototype");
        for chunk in 0..3u32 {
            for i in 0..10u32 {
                scene.add_object(DistrictObject::new(
                    prototype,
                    DistrictMaterial::Street,
                    Mat4::translation(Vec3::new(i as f32 * 0.5 - 2.0, 0.0, 20.0 + chunk as f32)),
                    chunk,
                ));
            }
        }
        let camera = district_camera(Vec3::ZERO, Vec3::new(0.0, 0.0, 1.0), 58.0, 1280, 720);
        let all = scene.plan(&camera);
        assert_eq!(all.stats.resident, 30);

        // Only chunk 1 streamed in: the other 20 objects stay in the scene
        // but are neither planned nor drawn.
        scene.set_resident_chunks([1]);
        let plan = scene.plan(&camera);
        assert_eq!(plan.stats.objects, 30);
        assert_eq!(plan.stats.resident, 10);
        assert_eq!(plan.stats.visible, 10);
        assert!(plan
            .batches
            .iter()
            .flat_map(|batch| &batch.instances)
            .all(|instance| (instance.transform.m[14] - 21.0).abs() < 1.0e-6));

        // Nothing resident: no batch at all, so the draw is skipped.
        scene.set_resident_chunks([]);
        let empty = scene.plan(&camera);
        assert_eq!(empty.stats.resident, 0);
        assert!(empty.batches.is_empty());

        // Clearing the filter is the unstreamed district again, identical to
        // the first plan.
        scene.clear_resident_filter();
        assert_eq!(scene.plan(&camera), all);
    }

    /// One documented policy for hostile district input, pinned at every
    /// boundary: poisoned transforms are dropped, unknown prototypes draw
    /// nothing, unusable LOD bounds are sanitised, and an empty district
    /// plans to nothing.
    #[test]
    fn district_hostile_input_follows_one_policy() {
        let mut scene = DistrictScene::new();
        let prototype = scene
            .register_prototype(district_group(LodMetric::Distance, [f32::INFINITY; 3]))
            .expect("prototype");
        for transform in [
            Mat4::translation(Vec3::new(f32::NAN, 0.0, 0.0)),
            Mat4::translation(Vec3::new(0.0, f32::INFINITY, 0.0)),
            Mat4 { m: [f32::NAN; 16] },
        ] {
            scene.add_object(DistrictObject::new(
                prototype,
                DistrictMaterial::Street,
                transform,
                0,
            ));
        }
        // A dangling prototype id never panics.
        scene.add_object(DistrictObject::new(
            999,
            DistrictMaterial::Street,
            Mat4::translation(Vec3::new(0.0, 0.0, 10.0)),
            0,
        ));
        scene.add_object(DistrictObject::new(
            prototype,
            DistrictMaterial::Street,
            Mat4::translation(Vec3::new(0.0, 0.0, 10.0)),
            0,
        ));
        let camera = district_camera(Vec3::ZERO, Vec3::new(0.0, 0.0, 1.0), 58.0, 1280, 720);
        let plan = scene.plan(&camera);
        assert_eq!(plan.stats.objects, 5);
        assert_eq!(plan.stats.invalid, 3);
        assert_eq!(plan.stats.unresolved, 1);
        assert_eq!(plan.stats.visible, 1);
        assert_eq!(plan.stats.culled, 0);
        for batch in &plan.batches {
            for instance in &batch.instances {
                assert!(instance.transform.m.iter().all(|value| value.is_finite()));
            }
        }

        // Registration refuses chains the counters could not index.
        assert_eq!(
            scene.register_prototype(MeshLodGroup::new(LodMetric::Distance)),
            None
        );
        let mut long = MeshLodGroup::new(LodMetric::Distance);
        for _ in 0..=DISTRICT_MAX_LODS {
            long = long.with_level(district_lod_mesh(0), 10.0);
        }
        assert_eq!(scene.register_prototype(long), None);

        // Registration sanitises bounds exactly like the engine's LOD groups.
        let mut hostile = MeshLodGroup::new(LodMetric::Distance);
        hostile = hostile.with_level(district_lod_mesh(0), f32::NAN);
        hostile = hostile.with_level(district_lod_mesh(1), -3.0);
        hostile = hostile.with_level(district_lod_mesh(2), 10.0);
        let id = scene.register_prototype(hostile).expect("sanitised chain");
        let bounds: Vec<f32> = scene.prototypes[id as usize]
            .levels
            .iter()
            .map(|level| level.max)
            .collect();
        assert_eq!(bounds, [0.0, 10.0, f32::INFINITY]);

        // An empty district is zero work and zero batches.
        assert_eq!(DistrictScene::new().plan(&camera), DistrictPlan::default());
    }

    /// Distance LOD is half-open (a metric exactly on a bound belongs to the
    /// next level); screen-radius LOD only gets cheaper with distance.
    #[test]
    fn district_lod_switches_on_half_open_bounds() {
        let mut scene = DistrictScene::new();
        let prototype = scene
            .register_prototype(district_group(
                LodMetric::Distance,
                [20.0, 60.0, f32::INFINITY],
            ))
            .expect("prototype");
        for z in [10.0f32, 19.999, 20.0, 59.999, 60.0, 200.0] {
            scene.add_object(DistrictObject::new(
                prototype,
                DistrictMaterial::Street,
                Mat4::translation(Vec3::new(0.0, 0.0, z)),
                0,
            ));
        }
        let camera = district_camera(Vec3::ZERO, Vec3::new(0.0, 0.0, 1.0), 58.0, 1280, 720);
        let plan = scene.plan(&camera);
        assert_eq!(plan.stats.visible, 6);
        assert_eq!(plan.stats.lod_instances, [2, 2, 2, 0]);

        // Screen-radius chains switch on the projected size: at 720p and a
        // 58 degree fov a 0.87 m sphere is ~56 px at 10 m and ~70 px at 8 m.
        // Level 0 is the highest detail, so a larger projected radius (a
        // nearer prop) selects a lower level.
        let mut sized = DistrictScene::new();
        let prototype = sized
            .register_prototype(district_group(
                LodMetric::ScreenRadius,
                [64.0, 256.0, f32::INFINITY],
            ))
            .expect("prototype");
        let group = sized.prototype(prototype).expect("prototype");
        let level_at = |z: f32| select_lod(group, &camera, &Mat4::translation(Vec3::new(0.0, 0.0, z)));
        assert_eq!(level_at(10.0), 2, "a small projected radius drops to the cheapest level");
        assert_eq!(level_at(8.0), 1, "a larger projected radius keeps more detail");
        assert_eq!(level_at(2.0), 0, "a near prop gets the highest detail");
        // The engine orders levels by the metric, so a receding prop can only
        // move towards the cheap end, never oscillate.
        let mut previous = 0;
        for z in [2.0f32, 6.0, 12.0, 24.0, 48.0, 96.0] {
            let level = level_at(z);
            assert!(
                level >= previous,
                "the level must not get more detailed with distance"
            );
            previous = level;
        }
        assert_eq!(previous, 2, "far props reach the cheapest level");

        // A NaN metric keeps full detail; an infinite one does too for screen
        // radius (an object at the camera fills the screen), unlike distance.
        assert_eq!(
            select_lod(group, &camera, &Mat4 { m: [f32::NAN; 16] }),
            0
        );
        assert_eq!(
            select_lod(
                group,
                &camera,
                &Mat4::translation(Vec3::splat(f32::MAX))
            ),
            0
        );
    }

    /// The plan depends on the resident set, not on the order the stream
    /// delivered it: batches are key-ordered and instances canonically
    /// ordered inside each batch.
    #[test]
    fn district_plan_is_canonical_for_any_insertion_order() {
        let camera = district_camera(Vec3::ZERO, Vec3::new(0.0, 0.0, 1.0), 58.0, 1280, 720);
        let objects: Vec<DistrictObject> = (0..120u32)
            .map(|i| {
                DistrictObject::new(
                    i % 3,
                    DistrictMaterial::ALL[(i % 4) as usize],
                    Mat4::translation(Vec3::new((i % 7) as f32 - 3.0, 0.0, 8.0 + i as f32 * 0.25)),
                    i % 2,
                )
            })
            .collect();
        let build = |objects: &mut dyn Iterator<Item = &DistrictObject>| {
            let mut scene = DistrictScene::new();
            for _ in 0..3 {
                scene
                    .register_prototype(district_group(
                        LodMetric::Distance,
                        [15.0, 40.0, f32::INFINITY],
                    ))
                    .expect("prototype");
            }
            for object in objects {
                scene.add_object(*object);
            }
            scene
        };
        let forward = build(&mut objects.iter());
        let backward = build(&mut objects.iter().rev());
        assert_eq!(forward.plan(&camera), backward.plan(&camera));
    }

    /// The instanced variant consumes exactly the attributes
    /// [`InstancedMeshBatch`] uploads, and derivation refuses when the
    /// shipped shader no longer matches its anchors.
    #[test]
    fn instanced_district_shader_consumes_the_instance_matrix() {
        let source = instanced_pbr_vertex_source(PBR_VERTEX_SHADER)
            .expect("the shipped forward vertex shader is derivable");
        for column in 0..4u32 {
            let location = INSTANCE_ATTRIBUTE_BASE + column;
            assert!(source.contains(&format!(
                "layout(location = {location}) in vec4 in_instance_col{column};"
            )));
        }
        assert!(source.contains("mat4 instance_model = mat4(in_instance_col0"));
        assert!(source.contains("u_model * instance_model * vec4(in_position, 1.0)"));
        assert!(source.contains("mat3(u_model * instance_model)"));
        // Derived, never copied back into the shipped constant.
        assert!(!PBR_VERTEX_SHADER.contains("in_instance_col"));
        // The result is still parseable GLSL for the vertex stage.
        shader::validate_glsl(&source, ow_render::ShaderStage::Vertex)
            .expect("the derived source parses");

        // Missing anchors refuse the variant: the caller then uses the
        // expanded path instead of drawing every instance at one transform.
        assert_eq!(instanced_pbr_vertex_source("void main() {}"), None);
        let no_normal =
            PBR_VERTEX_SHADER.replace("mat3 normal_matrix = mat3(u_model);", "");
        assert_eq!(instanced_pbr_vertex_source(&no_normal), None);
    }

    /// The expanded fallback carries each instance's transform and offsets the
    /// appended copy's indices, so both submission paths render the same
    /// geometry.
    #[test]
    fn expanded_district_instances_carry_their_transforms() {
        let mesh = district_lod_mesh(0);
        let model = Mat4::translation(Vec3::new(3.0, 0.0, 4.0)) * Mat4::rotation_y(0.7);
        let mut out = MeshBuf::new();
        append_transformed_mesh(&mut out, &mesh, &model);
        assert_eq!(out.verts.len(), mesh.vertex_buffer.vertices.len());
        assert_eq!(out.indices, mesh.index_buffer.indices);
        for (placed, source) in out.verts.iter().zip(&mesh.vertex_buffer.vertices) {
            let expected = model.transform_point(source.position);
            assert!((placed.position - expected).length() < 1.0e-5);
        }

        let vertex_base = out.verts.len() as u32;
        let first_copy = out.indices.len();
        append_transformed_mesh(&mut out, &mesh, &model);
        assert_eq!(out.indices.len(), first_copy * 2);
        assert!(out.indices[first_copy..]
            .iter()
            .all(|index| *index >= vertex_base));
    }

    // -- static streaming --------------------------------------------------

    /// Sector plan as a plain map, standing in for `WorldStream`.
    struct MapSectors(BTreeMap<SectorId, Vec<u32>>);

    impl MapSectors {
        fn new(entries: impl IntoIterator<Item = ((i32, i32), Vec<u32>)>) -> Self {
            Self(
                entries
                    .into_iter()
                    .map(|((x, z), batches)| (SectorId::new(x, z), batches))
                    .collect(),
            )
        }
    }

    impl SectorBatches for MapSectors {
        fn sector_batches(&self, id: SectorId) -> Vec<u32> {
            self.0.get(&id).cloned().unwrap_or_default()
        }
    }

    /// One static batch: a unit quad at `x`, in `texture`'s merged group.
    fn static_batch(name: &str, texture: TextureSlot, x: f32) -> StaticBatch {
        let mut mesh = MeshBuf::new();
        mesh.quad(
            Vec3::new(x, 0.0, 0.0),
            Vec3::new(x + 1.0, 0.0, 0.0),
            Vec3::new(x + 1.0, 0.0, 1.0),
            Vec3::new(x, 0.0, 1.0),
            Vec3::UP,
            Vec4::ONE,
        );
        StaticBatch {
            name: name.to_string(),
            texture,
            mesh,
            metallic: 0.0,
            roughness: 1.0,
            env_mode: 0,
        }
    }

    /// Level cycling all four material groups, one quad batch each.
    fn streaming_level(count: usize) -> Level {
        let mut level = bare_level();
        for i in 0..count {
            let texture = match i % 4 {
                0 => TextureSlot::Snow,
                1 => TextureSlot::Bank,
                2 => TextureSlot::RealBank,
                _ => TextureSlot::Bank,
            };
            // Every second Bank batch is named like the vault interior.
            let name = if i % 8 == 1 { "bank vault" } else { "prop" };
            level
                .batches
                .push(static_batch(name, texture, i as f32 * 2.0));
        }
        level
    }

    /// The pre-streaming upload loop, kept verbatim as the reference the
    /// merged groups must stay bit-identical to.
    fn legacy_upload(level: &Level) -> (MeshBuf, MeshBuf, MeshBuf, MeshBuf) {
        let mut bank_static = MeshBuf::new();
        let mut street_static = MeshBuf::new();
        let mut props_static = MeshBuf::new();
        let mut realbank_static = MeshBuf::new();
        for b in &level.batches {
            let dst = match b.texture {
                TextureSlot::Bank if b.name.contains("bank") => &mut bank_static,
                TextureSlot::Bank => &mut props_static,
                TextureSlot::Snow => &mut street_static,
                TextureSlot::RealBank => &mut realbank_static,
            };
            let base = dst.verts.len() as u32;
            dst.verts.extend_from_slice(&b.mesh.verts);
            dst.indices.extend(b.mesh.indices.iter().map(|i| i + base));
        }
        (bank_static, street_static, props_static, realbank_static)
    }

    /// Every float field of a vertex as bits, so equality is exact.
    fn vertex_bits(v: &Vertex) -> Vec<u32> {
        let mut bits = Vec::new();
        for value in [
            v.position.x, v.position.y, v.position.z,
            v.normal.x, v.normal.y, v.normal.z,
            v.tangent.x, v.tangent.y, v.tangent.z,
            v.bitangent.x, v.bitangent.y, v.bitangent.z,
            v.color.x, v.color.y, v.color.z, v.color.w,
            v.uv0.x, v.uv0.y,
            v.uv1.x, v.uv1.y,
            v.bone_weights.x, v.bone_weights.y, v.bone_weights.z, v.bone_weights.w,
        ] {
            bits.push(value.to_bits());
        }
        bits.extend_from_slice(&v.bone_indices);
        bits
    }

    fn assert_vertices_bit_identical(actual: &[Vertex], expected: &[Vertex]) {
        assert_eq!(actual.len(), expected.len(), "vertex count changed");
        for (index, (actual, expected)) in actual.iter().zip(expected).enumerate() {
            assert_eq!(
                vertex_bits(actual),
                vertex_bits(expected),
                "vertex {index} changed"
            );
        }
    }

    /// The streamed merge is the old upload loop, bit for bit, and its ranges
    /// tile every group exactly.
    #[test]
    fn merged_static_groups_match_the_legacy_upload_bit_for_bit() {
        let level = streaming_level(23);
        let merged = merge_static_groups(&level);
        let (bank, street, props, realbank) = legacy_upload(&level);

        assert_vertices_bit_identical(&merged.street.verts, &street.verts);
        assert_eq!(merged.street.indices, street.indices);
        assert_vertices_bit_identical(&merged.bank.verts, &bank.verts);
        assert_eq!(merged.bank.indices, bank.indices);
        assert_vertices_bit_identical(&merged.props.verts, &props.verts);
        assert_eq!(merged.props.indices, props.indices);
        assert_vertices_bit_identical(&merged.realbank.verts, &realbank.verts);
        assert_eq!(merged.realbank.indices, realbank.indices);

        // Ranges are in level order per group, contiguous from zero, and cover
        // the merged buffers exactly.
        for group in StaticGroup::ALL {
            let mut next_vertex = 0;
            let mut next_index = 0;
            for range in merged.ranges.iter().filter(|range| range.group == group) {
                assert_eq!(range.vertex_start, next_vertex);
                assert_eq!(range.index_start, next_index);
                next_vertex += range.vertex_count;
                next_index += range.index_count;
            }
            assert_eq!(next_vertex as usize, merged.of(group).verts.len());
            assert_eq!(next_index as usize, merged.of(group).indices.len());
        }
    }

    /// A Load marks exactly the referenced batches resident, a shared batch is
    /// counted once for two sectors, and a replayed Load changes nothing.
    #[test]
    fn stream_load_tracks_residency_and_repeats_are_noops() {
        let level = streaming_level(6);
        let merged = merge_static_groups(&level);
        let mut stream = StreamedLevel::new(merged.ranges.clone());
        let sectors = MapSectors::new([
            ((0, 0), vec![0, 1, 2]),
            // Shares batch 2 with sector (0, 0); hostile plan repeats batch 3.
            ((1, 0), vec![2, 3, 3]),
        ]);
        let first = SectorId::new(0, 0);
        let second = SectorId::new(1, 0);

        assert_eq!(
            stream.apply(
                &[StreamRequest::Load { id: first, lod: ChunkLod::High }],
                &sectors,
            ),
            vec![StreamApply::Loaded { batches: 3 }]
        );
        for handle in 0..3 {
            assert_eq!(stream.batch_lod(handle), Some(ChunkLod::High));
        }

        // Replayed Load: typed no-op, nothing newly resident.
        assert_eq!(
            stream.apply(
                &[StreamRequest::Load { id: first, lod: ChunkLod::High }],
                &sectors,
            ),
            vec![StreamApply::AlreadyResident]
        );
        assert_eq!(stream.sector_count(), 1);

        // A second sector: only the new batch becomes resident; the repeated
        // handle in the plan is deduplicated.
        assert_eq!(
            stream.apply(
                &[StreamRequest::Load { id: second, lod: ChunkLod::Medium }],
                &sectors,
            ),
            vec![StreamApply::Loaded { batches: 1 }]
        );
        // The shared batch keeps the most detailed tier of its sectors.
        assert_eq!(stream.batch_lod(2), Some(ChunkLod::High));
        assert_eq!(stream.batch_lod(3), Some(ChunkLod::Medium));
        assert_eq!(stream.sector_count(), 2);
    }

    /// An Unload releases each batch reference exactly once: a shared batch
    /// survives its first owner, the last owner leaves no residency behind,
    /// and a repeated Unload is a typed no-op.
    #[test]
    fn stream_unload_releases_each_batch_exactly_once() {
        let level = streaming_level(6);
        let merged = merge_static_groups(&level);
        let mut stream = StreamedLevel::new(merged.ranges.clone());
        let sectors = MapSectors::new([
            ((0, 0), vec![0, 1, 2]),
            ((1, 0), vec![2, 3]),
        ]);
        let first = SectorId::new(0, 0);
        let second = SectorId::new(1, 0);
        stream.apply(
            &[
                StreamRequest::Load { id: first, lod: ChunkLod::High },
                StreamRequest::Load { id: second, lod: ChunkLod::Medium },
            ],
            &sectors,
        );
        assert_eq!(resident_batch_count(&stream), 4);

        // The shared batch survives its first owner's unload.
        assert_eq!(
            stream.apply(&[StreamRequest::Unload { id: first }], &sectors),
            vec![StreamApply::Unloaded { batches: 2 }]
        );
        assert_eq!(stream.batch_lod(2), Some(ChunkLod::Medium));
        assert_eq!(stream.batch_lod(0), None);
        assert_eq!(resident_batch_count(&stream), 2);

        // Last reference: released now.
        assert_eq!(
            stream.apply(&[StreamRequest::Unload { id: second }], &sectors),
            vec![StreamApply::Unloaded { batches: 2 }]
        );
        assert_eq!(resident_batch_count(&stream), 0, "an unload leaves no batch behind");
        assert_eq!(stream.sector_count(), 0);

        // A second Unload of the same id touches nothing.
        assert_eq!(
            stream.apply(&[StreamRequest::Unload { id: second }], &sectors),
            vec![StreamApply::UnknownSector]
        );
        assert_eq!(resident_batch_count(&stream), 0);
    }

    /// Number of level batches currently resident.
    fn resident_batch_count(stream: &StreamedLevel) -> usize {
        (0..stream.batch_count() as u32)
            .filter(|handle| stream.batch_lod(*handle).is_some())
            .count()
    }

    /// Residency is bookkeeping only: a slot is `Copy`, which a slot owning a
    /// GPU submission (a VAO/VBO/EBO with a `Drop`) can never be.
    ///
    /// This is the structural form of the decision "drop the per-batch GPU
    /// upload": no upload factory exists, so a load creates no buffers
    /// (`created == 0`) and an unload has none to leave behind. Reintroducing
    /// per-batch buffers breaks this bound before it can leak.
    #[test]
    fn stream_residency_owns_no_gpu_submission() {
        fn assert_copy<T: Copy>() {}
        assert_copy::<StreamBatchSlot>();
    }

    /// Requests for sectors that were never loaded are typed no-ops and never
    /// take over the draw selection.
    #[test]
    fn stream_requests_for_unknown_sectors_are_typed_noops() {
        let level = streaming_level(2);
        let merged = merge_static_groups(&level);
        let mut stream = StreamedLevel::new(merged.ranges.clone());
        let sectors = MapSectors::new([]);
        let unknown = SectorId::new(9, 9);

        assert_eq!(
            stream.apply(
                &[
                    StreamRequest::Unload { id: unknown },
                    StreamRequest::SetLod { id: unknown, lod: ChunkLod::Low },
                ],
                &sectors,
            ),
            vec![StreamApply::UnknownSector, StreamApply::UnknownSector]
        );
        assert_eq!(resident_batch_count(&stream), 0);
        assert!(!stream.is_active(), "an unknown request must not take over");
    }

    /// Draw runs of one group as `(start, end)` pairs.
    fn runs_of(stream: &StreamedLevel, group: StaticGroup) -> Vec<(u32, u32)> {
        stream
            .runs(group)
            .iter()
            .map(|run| (run.start, run.end))
            .collect()
    }

    /// How many draw runs of `group` cover `handle`'s index range.
    fn draws_of(
        stream: &StreamedLevel,
        merged: &MergedStatic,
        group: StaticGroup,
        handle: u32,
    ) -> usize {
        let range = merged.ranges[handle as usize];
        if range.group != group {
            return 0;
        }
        let start = range.index_start;
        let end = start + range.index_count;
        stream
            .runs(group)
            .iter()
            .filter(|run| run.start <= start && end <= run.end)
            .count()
    }

    /// Residency, not the merged data, selects the static draw once an
    /// eviction takes over: adjacent resident batches merge into one run, an
    /// unload splits it, and a group with nothing resident draws nothing.
    #[test]
    fn stream_residency_drives_the_static_draw_runs() {
        let mut level = bare_level();
        for i in 0..3 {
            level
                .batches
                .push(static_batch("street", TextureSlot::Snow, i as f32 * 2.0));
        }
        let merged = merge_static_groups(&level);
        let mut stream = StreamedLevel::new(merged.ranges.clone());
        let sectors = MapSectors::new([((0, 0), vec![0, 1]), ((1, 0), vec![2])]);
        let first = SectorId::new(0, 0);
        let second = SectorId::new(1, 0);
        let full = merged.street.indices.len() as u32;

        // Nothing streamed yet: the full upload draws the whole group.
        assert_eq!(runs_of(&stream, StaticGroup::Street), [(0, full)]);

        // A Load alone never hides the rest of the street: after a level reset
        // the first frames must keep drawing everything.
        stream.apply(
            &[StreamRequest::Load { id: first, lod: ChunkLod::High }],
            &sectors,
        );
        assert_eq!(runs_of(&stream, StaticGroup::Street), [(0, full)]);
        assert!(!stream.is_active());

        stream.apply(
            &[StreamRequest::Load { id: second, lod: ChunkLod::High }],
            &sectors,
        );
        assert_eq!(runs_of(&stream, StaticGroup::Street), [(0, full)]);

        // First real eviction: the resident set takes over. The hole left by
        // the first two batches splits the run at batch 2's start instead of
        // shifting geometry.
        stream.apply(&[StreamRequest::Unload { id: first }], &sectors);
        assert!(stream.is_active());
        let start_of_two = merged.ranges[2].index_start;
        assert_eq!(
            runs_of(&stream, StaticGroup::Street),
            [(start_of_two, full)]
        );
        assert!(
            stream.runs(StaticGroup::Bank).is_empty(),
            "a group with nothing resident draws nothing"
        );

        // Loading the evicted sector back merges the adjacent batches again.
        stream.apply(
            &[StreamRequest::Load { id: first, lod: ChunkLod::High }],
            &sectors,
        );
        assert_eq!(
            runs_of(&stream, StaticGroup::Street),
            [(0, full)],
            "adjacent resident batches merge into one run"
        );
    }

    /// Every resident batch is drawn exactly once and every other batch not at
    /// all: the per-group runs partition the resident ranges.
    #[test]
    fn stream_runs_draw_each_resident_batch_exactly_once() {
        let mut level = bare_level();
        for i in 0..6 {
            level
                .batches
                .push(static_batch("street", TextureSlot::Snow, i as f32 * 2.0));
        }
        let merged = merge_static_groups(&level);
        let mut stream = StreamedLevel::new(merged.ranges.clone());
        let sectors = MapSectors::new([
            ((0, 0), vec![0, 1]),
            ((1, 0), vec![2, 3]),
            ((2, 0), vec![4, 5]),
        ]);
        let (first, second, third) = (
            SectorId::new(0, 0),
            SectorId::new(1, 0),
            SectorId::new(2, 0),
        );
        stream.apply(
            &[
                StreamRequest::Load { id: first, lod: ChunkLod::High },
                StreamRequest::Load { id: second, lod: ChunkLod::High },
                StreamRequest::Load { id: third, lod: ChunkLod::High },
            ],
            &sectors,
        );
        // Evict the middle sector: one run per surviving side of the hole.
        stream.apply(&[StreamRequest::Unload { id: second }], &sectors);
        let end_of_one = merged.ranges[1].index_start + merged.ranges[1].index_count;
        let start_of_four = merged.ranges[4].index_start;
        let end_of_five = merged.ranges[5].index_start + merged.ranges[5].index_count;
        assert_eq!(
            runs_of(&stream, StaticGroup::Street),
            [(0, end_of_one), (start_of_four, end_of_five)]
        );
        for handle in 0..6 {
            let expected = if (2..4).contains(&handle) { 0 } else { 1 };
            assert_eq!(
                draws_of(&stream, &merged, StaticGroup::Street, handle),
                expected,
                "batch {handle} must be drawn exactly {expected} time(s)"
            );
        }
    }

    /// A level reset returns to the full draw. The first frames of the new
    /// level deliver only a few sectors (the loading budget), so they must draw
    /// the full street exactly as before; only when a far sector is evicted
    /// does the resident-only selection take over.
    #[test]
    fn level_reset_draws_the_full_street_until_a_sector_unloads() {
        let mut level = bare_level();
        for i in 0..4 {
            level
                .batches
                .push(static_batch("street", TextureSlot::Snow, i as f32 * 2.0));
        }
        let merged = merge_static_groups(&level);
        let mut stream = StreamedLevel::new(merged.ranges.clone());
        let sectors = MapSectors::new([((0, 0), vec![0, 1]), ((1, 0), vec![2, 3])]);
        let near = SectorId::new(0, 0);
        let far = SectorId::new(1, 0);
        let full = merged.street.indices.len() as u32;

        // The previous epoch had evicted a sector, so the resident set owned
        // the draw selection.
        stream.apply(
            &[StreamRequest::Load { id: near, lod: ChunkLod::High }],
            &sectors,
        );
        stream.apply(&[StreamRequest::Unload { id: near }], &sectors);
        assert!(stream.is_active());

        // LevelDirty: the renderer installs the new level's full upload.
        stream.release();
        assert!(!stream.is_active());
        assert_eq!(runs_of(&stream, StaticGroup::Street), [(0, full)]);

        // Tiny budget: the first frames only load the near sector...
        stream.apply(
            &[StreamRequest::Load { id: near, lod: ChunkLod::High }],
            &sectors,
        );
        assert!(!stream.is_active(), "a load alone must not take over");
        assert_eq!(
            runs_of(&stream, StaticGroup::Street),
            [(0, full)],
            "the first frames after a level reset draw the full street"
        );

        // ...the far sector arrives later and is evicted again.
        stream.apply(
            &[StreamRequest::Load { id: far, lod: ChunkLod::High }],
            &sectors,
        );
        assert_eq!(runs_of(&stream, StaticGroup::Street), [(0, full)]);
        stream.apply(&[StreamRequest::Unload { id: far }], &sectors);

        // Only now does the resident-only selection take over: the far half
        // is gone from the draw.
        assert!(stream.is_active());
        assert_eq!(
            runs_of(&stream, StaticGroup::Street),
            [(0, merged.ranges[1].index_start + merged.ranges[1].index_count)]
        );
    }

    /// The initial full upload and loading every sector draw the same runs.
    #[test]
    fn full_upload_equals_loading_every_sector() {
        let level = streaming_level(7);
        let merged = merge_static_groups(&level);
        let sectors =
            MapSectors::new((0..7).map(|i| ((i, 0), vec![i as u32])));

        let mut stream = StreamedLevel::new(merged.ranges.clone());
        let full: Vec<Vec<std::ops::Range<u32>>> = StaticGroup::ALL
            .iter()
            .map(|group| stream.runs(*group).to_vec())
            .collect();
        assert!(!stream.is_active(), "the full upload draws everything");

        let requests: Vec<StreamRequest> = (0..7)
            .map(|i| StreamRequest::Load {
                id: SectorId::new(i, 0),
                lod: ChunkLod::High,
            })
            .collect();
        let outcomes = stream.apply(&requests, &sectors);
        assert!(
            outcomes
                .iter()
                .all(|outcome| matches!(outcome, StreamApply::Loaded { .. })),
            "{outcomes:?}"
        );
        // Nothing was evicted, so the resident set covers the whole upload and
        // the full draw is still exact; the selection stays on it.
        assert!(!stream.is_active());
        for group in StaticGroup::ALL {
            assert_eq!(
                stream.runs(group), full[group.index()],
                "{group:?}: loading every sector must reproduce the full draw"
            );
        }
        for handle in 0..7 {
            assert_eq!(stream.batch_lod(handle), Some(ChunkLod::High));
        }
    }

    /// A SetLod re-tiers the sector and the district draws the new mesh: the
    /// stream LOD is the authority over the district's distance selection.
    #[test]
    fn stream_set_lod_switches_the_district_mesh() {
        let mut district = DistrictScene::new();
        let prototype = district
            .register_prototype(district_group(LodMetric::Distance, [f32::INFINITY; 3]))
            .expect("prototype");
        // Chunk 0 is the level batch handle the stream LOD is keyed by.
        district.add_object(DistrictObject::new(
            prototype,
            DistrictMaterial::Street,
            Mat4::translation(Vec3::new(0.0, 0.0, 10.0)),
            0,
        ));
        let camera = district_camera(Vec3::ZERO, Vec3::new(0.0, 0.0, 1.0), 58.0, 1280, 720);

        let level = streaming_level(1);
        let merged = merge_static_groups(&level);
        let mut stream = StreamedLevel::new(merged.ranges.clone());
        let sectors = MapSectors::new([((0, 0), vec![0])]);
        let id = SectorId::new(0, 0);

        stream.apply(
            &[StreamRequest::Load { id, lod: ChunkLod::High }],
            &sectors,
        );
        sync_district_lods(&mut district, &stream);
        assert_eq!(district.chunk_lod(0), Some(ChunkLod::High));
        let high = district.plan(&camera);
        assert_eq!(high.stats.lod_instances, [1, 0, 0, 0]);

        assert_eq!(
            stream.apply(
                &[StreamRequest::SetLod { id, lod: ChunkLod::Impostor }],
                &sectors,
            ),
            vec![StreamApply::LodChanged {
                from: ChunkLod::High,
                to: ChunkLod::Impostor,
            }]
        );
        sync_district_lods(&mut district, &stream);
        assert_eq!(district.chunk_lod(0), Some(ChunkLod::Impostor));
        let low = district.plan(&camera);
        // The prototype has three levels, so the Impostor tier is clamped to
        // its cheapest registered level (index 2) at draw selection.
        assert_eq!(low.stats.lod_instances, [0, 0, 1, 0]);
        assert_ne!(
            high.stats.triangles, low.stats.triangles,
            "SetLod must change the drawn mesh"
        );

        // Same tier again: typed no-op, nothing re-planned.
        assert_eq!(
            stream.apply(
                &[StreamRequest::SetLod { id, lod: ChunkLod::Impostor }],
                &sectors,
            ),
            vec![StreamApply::LodUnchanged]
        );
    }

    /// The `WorldStream` source resolves a sector's payload handles, which is
    /// what the renderer consumes on Load.
    #[test]
    fn world_stream_sectors_resolve_their_batches() {
        let level = streaming_level(4);
        let stream = WorldStream::for_level(&level);
        let mut found = BTreeSet::new();
        for x in -2..=2 {
            for z in -2..=2 {
                found.extend(stream.sector_batches(SectorId::new(x, z)));
            }
        }
        assert_eq!(
            found,
            (0..4).collect::<BTreeSet<_>>(),
            "every level batch belongs to a sector the streamer planned"
        );
        assert!(stream.sector_batches(SectorId::new(9_999, 9_999)).is_empty());
    }
}
