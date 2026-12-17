//! Chunked heightfield terrain and its integration with the streaming manager.
//!
//! Terrain lives on the same sector grid as every other streamed world chunk:
//! each [`TerrainChunk`] is registered as a [`WorldChunk`], so it obeys the
//! same distance-based LOD tiers and memory-budget eviction as the rest of the
//! open world.

use std::collections::HashMap;

use ow_math::Vec3;
use ow_physics::AABB;

use crate::streaming::{
    ChunkLod, SectorId, StreamingBudget, StreamingConfig, StreamingManager, WorldChunk,
};

/// Triangle interpolation shared by the full-resolution and LOD height paths.
///
/// Evaluated in `f64`: with extreme but finite samples the `f32` expression
/// `0 * (h10 - h00)` was `0 * inf = NaN` even though the point lay exactly on a
/// sample. The result of a convex combination is within the samples' range, so
/// casting back cannot overflow for constructor-valid heights.
fn triangle_height(h00: f32, h10: f32, h01: f32, h11: f32, fx: f32, fz: f32) -> f32 {
    let (h00, h10, h01, h11) = (
        f64::from(h00),
        f64::from(h10),
        f64::from(h01),
        f64::from(h11),
    );
    let (fx, fz) = (f64::from(fx), f64::from(fz));
    let value = if fx + fz <= 1.0 {
        h00 + fx * (h10 - h00) + fz * (h01 - h00)
    } else {
        let a = 1.0 - fx;
        let b = 1.0 - fz;
        h11 + a * (h01 - h11) + b * (h10 - h11)
    };
    value as f32
}

/// A square patch of heightfield terrain belonging to one world sector.
///
/// Heights are stored row-major on the XZ plane:
/// `heights[iz * resolution + ix]` is the world-space Y at
/// `origin + (ix, 0, iz) * cell_size`. The Y component of `origin` is ignored;
/// heights are absolute world coordinates.
#[derive(Debug, Clone)]
pub struct TerrainChunk {
    pub id: SectorId,
    /// World position of sample `(0, 0)`. Only X and Z are meaningful.
    pub origin: Vec3,
    /// Number of samples per side (at least 2).
    pub resolution: usize,
    /// Distance between neighbouring samples.
    pub cell_size: f32,
    /// `resolution * resolution` absolute heights.
    pub heights: Vec<f32>,
}

impl TerrainChunk {
    pub fn new(
        id: SectorId,
        origin: Vec3,
        resolution: usize,
        cell_size: f32,
        heights: Vec<f32>,
    ) -> Self {
        assert!(resolution >= 2, "terrain resolution must be at least 2");
        assert_eq!(
            heights.len(),
            resolution * resolution,
            "terrain heights must match resolution^2"
        );
        assert!(
            cell_size.is_finite() && cell_size > 0.0,
            "terrain cell size must be finite and positive"
        );
        assert!(
            heights.iter().all(|h| h.is_finite()),
            "terrain heights must be finite"
        );
        Self {
            id,
            origin,
            resolution,
            cell_size,
            heights,
        }
    }

    /// Builds a flat chunk covering `sector_size` at `height`.
    pub fn flat(id: SectorId, sector_size: f32, resolution: usize, height: f32) -> Self {
        assert!(resolution >= 2, "terrain resolution must be at least 2");
        let origin = Vec3::new(id.x as f32 * sector_size, 0.0, id.z as f32 * sector_size);
        let cell_size = sector_size / (resolution - 1) as f32;
        Self::new(
            id,
            origin,
            resolution,
            cell_size,
            vec![height; resolution * resolution],
        )
    }

    /// Width of the chunk on both the X and Z axes.
    pub fn extent(&self) -> f32 {
        // The fields are public, so a struct literal can bypass `new` and
        // leave `resolution` at 0 or 1; never underflow here.
        if self.resolution < 2 {
            return 0.0;
        }
        (self.resolution - 1) as f32 * self.cell_size
    }

    /// Raw sample lookup, clamped to the grid.
    pub fn sample(&self, ix: usize, iz: usize) -> f32 {
        if self.resolution == 0 {
            return 0.0;
        }
        let ix = ix.min(self.resolution - 1);
        let iz = iz.min(self.resolution - 1);
        // `resolution` is public: `iz * resolution + ix` overflows for an
        // absurd value, and the heights vector cannot cover it anyway.
        let Some(index) = iz
            .checked_mul(self.resolution)
            .and_then(|row| row.checked_add(ix))
        else {
            return 0.0;
        };
        self.heights.get(index).copied().unwrap_or(0.0)
    }

    /// Whether a world-space position falls inside the chunk's XZ footprint.
    pub fn contains_xz(&self, pos: Vec3) -> bool {
        let extent = self.extent();
        pos.x >= self.origin.x
            && pos.x <= self.origin.x + extent
            && pos.z >= self.origin.z
            && pos.z <= self.origin.z + extent
    }

    /// Triangle-surface interpolation inside one cell. The two triangles are
    /// `(p00, p01, p10)` and `(p10, p01, p11)`, matching the heightfield
    /// collision surface in `ow-physics`.
    fn interpolate(&self, ix: usize, iz: usize, fx: f32, fz: f32) -> f32 {
        triangle_height(
            self.sample(ix, iz),
            self.sample(ix + 1, iz),
            self.sample(ix, iz + 1),
            self.sample(ix + 1, iz + 1),
            fx,
            fz,
        )
    }

    /// Height at a local offset from `origin` on the triangle surface.
    pub fn height_at_local(&self, local_x: f32, local_z: f32) -> f32 {
        if self.resolution < 2 {
            // A struct literal can bypass `new`; there is no cell to index.
            return self.sample(0, 0);
        }
        let extent = self.extent();
        // `cell_size` is public: a NaN or negative value makes `extent`
        // non-finite or negative, and `f32::clamp` panics for both (NaN bound,
        // min > max).
        if !self.cell_size.is_finite() || self.cell_size <= 0.0 || !extent.is_finite() || extent <= 0.0
        {
            return self.sample(0, 0);
        }
        let x = local_x.clamp(0.0, extent);
        let z = local_z.clamp(0.0, extent);

        let last_cell = (self.resolution - 2) as f32;
        let gx = x / self.cell_size;
        let gz = z / self.cell_size;
        // The `as usize` cast saturates, so a rounding-induced index can reach
        // `resolution - 1` even though the cell index is at most
        // `resolution - 2`; `ix + 1` in `interpolate` must not overflow.
        let ix = (gx.floor().min(last_cell) as usize).min(self.resolution - 2);
        let iz = (gz.floor().min(last_cell) as usize).min(self.resolution - 2);
        self.interpolate(ix, iz, gx - ix as f32, gz - iz as f32)
    }

    /// Triangle-interpolated height at a world-space position, or `None`
    /// when the position is outside the chunk (or the result is non-finite,
    /// which only public-field mutation can produce).
    pub fn height_at(&self, world_pos: Vec3) -> Option<f32> {
        if self.resolution < 2 || !self.contains_xz(world_pos) {
            return None;
        }
        let height = self.height_at_local(
            world_pos.x - self.origin.x,
            world_pos.z - self.origin.z,
        );
        height.is_finite().then_some(height)
    }

    /// Surface normal at a world-space position from central differences
    /// (one-sided at the chunk border).
    ///
    /// This is an intra-chunk stencil: it only sees this chunk's samples, so at
    /// a border the two neighbouring chunks disagree (each computes a one-sided
    /// slope from its own side). Use [`TerrainStreamer::normal_at`] for queries
    /// at or near chunk borders.
    pub fn normal_at(&self, world_pos: Vec3) -> Option<Vec3> {
        if !self.contains_xz(world_pos) {
            return None;
        }
        let lx = world_pos.x - self.origin.x;
        let lz = world_pos.z - self.origin.z;
        let extent = self.extent();
        let e = self.cell_size;

        let x0 = (lx - e).max(0.0);
        let x1 = (lx + e).min(extent);
        let z0 = (lz - e).max(0.0);
        let z1 = (lz + e).min(extent);

        let dx = if x1 > x0 {
            (self.height_at_local(x1, lz) - self.height_at_local(x0, lz)) / (x1 - x0)
        } else {
            0.0
        };
        let dz = if z1 > z0 {
            (self.height_at_local(lx, z1) - self.height_at_local(lx, z0)) / (z1 - z0)
        } else {
            0.0
        };
        // Non-finite samples (only reachable through the public fields) must
        // not leak a NaN normal to consumers.
        let dx = if dx.is_finite() { dx } else { 0.0 };
        let dz = if dz.is_finite() { dz } else { 0.0 };

        Some(Vec3::new(-dx, 1.0, -dz).normalize())
    }

    /// World-space bounds of the chunk, including its height range.
    ///
    /// Non-finite heights (only reachable through the public fields) are
    /// ignored so the returned box stays finite and usable.
    pub fn bounds(&self) -> AABB {
        let mut min_y = f32::INFINITY;
        let mut max_y = f32::NEG_INFINITY;
        for &h in &self.heights {
            if h.is_finite() {
                min_y = min_y.min(h);
                max_y = max_y.max(h);
            }
        }
        if !min_y.is_finite() || !max_y.is_finite() {
            min_y = 0.0;
            max_y = 0.0;
        }
        let extent = self.extent();
        // `cell_size` is public: keep the returned box finite even when a
        // struct literal made the extent NaN or negative, and when the origin
        // itself was poisoned.
        let extent = if extent.is_finite() && extent >= 0.0 {
            extent
        } else {
            0.0
        };
        let origin_x = if self.origin.x.is_finite() {
            self.origin.x
        } else {
            0.0
        };
        let origin_z = if self.origin.z.is_finite() {
            self.origin.z
        } else {
            0.0
        };
        AABB::new(
            Vec3::new(origin_x, min_y, origin_z),
            Vec3::new(origin_x + extent, max_y, origin_z + extent),
        )
    }

    /// Estimated resident memory of the heightfield samples.
    pub fn memory_size_bytes(&self) -> usize {
        std::mem::size_of::<Self>() + self.heights.len() * std::mem::size_of::<f32>()
    }

    /// Sample stride used to render or collide this chunk at `lod`.
    /// Higher detail levels keep every sample; distant ones decimate.
    pub fn lod_stride(&self, lod: ChunkLod) -> usize {
        let stride = match lod {
            ChunkLod::High => 1,
            ChunkLod::Medium => 2,
            ChunkLod::Low => 4,
            ChunkLod::Impostor => 8,
        };
        // `resolution` is public: clamp against a value that cannot underflow.
        stride.clamp(1, self.resolution.saturating_sub(1).max(1))
    }

    /// Maps a local coordinate onto the decimated sample grid. Returns the two
    /// bracketing sample indices and the interpolation factor, interpolating
    /// over the *actual* width of the last partial interval when
    /// `(resolution - 1) % stride != 0`.
    fn lod_axis(&self, local: f32, stride: usize) -> (usize, usize, f32) {
        let last = self.resolution - 1;
        let max_index = last / stride;

        if max_index == 0 {
            let t = (local / self.extent()).clamp(0.0, 1.0);
            return (0, last, t);
        }

        let step = stride as f32 * self.cell_size;
        let g = (local / step).max(0.0);
        if g >= max_index as f32 {
            let i0 = max_index * stride;
            if i0 >= last {
                return (last, last, 0.0);
            }
            let t = ((local - i0 as f32 * self.cell_size)
                / ((last - i0) as f32 * self.cell_size))
                .clamp(0.0, 1.0);
            (i0, last, t)
        } else {
            let i = g.floor() as usize;
            (i * stride, (i + 1) * stride, g - i as f32)
        }
    }

    /// Height query evaluated on the decimated triangle surface for `lod`.
    ///
    /// Returns `None` outside the chunk or when the decimated interpolation is
    /// non-finite, which only public-field mutation of `heights` can produce:
    /// the same guarantee [`Self::height_at`] gives, so a poisoned sample never
    /// reaches placement through the LOD path. This is a rendering/streaming
    /// helper: collision should use [`Self::height_at`] (full resolution). LOD
    /// transitions are not morph-blended, so adjacent tiers can differ by
    /// metres at a spike.
    pub fn height_at_lod(&self, world_pos: Vec3, lod: ChunkLod) -> Option<f32> {
        if !self.contains_xz(world_pos) {
            return None;
        }
        let stride = self.lod_stride(lod);
        if stride == 1 {
            return self.height_at(world_pos);
        }

        let (ix0, ix1, fx) = self.lod_axis(world_pos.x - self.origin.x, stride);
        let (iz0, iz1, fz) = self.lod_axis(world_pos.z - self.origin.z, stride);
        let height = triangle_height(
            self.sample(ix0, iz0),
            self.sample(ix1, iz0),
            self.sample(ix0, iz1),
            self.sample(ix1, iz1),
            fx,
            fz,
        );
        height.is_finite().then_some(height)
    }
}

/// Streams terrain chunks through the engine's [`StreamingManager`].
///
/// Each registered terrain chunk gets a matching [`WorldChunk`] carrying the
/// heightfield's bounds and memory footprint, so distance LOD selection,
/// per-frame load budgets and memory-budget eviction all apply unchanged.
///
/// `register_chunk` does not require non-overlapping footprints, so two chunks
/// can cover the same XZ position (a hand-placed chunk, two sectors whose
/// bounds disagree, or a shared edge where both footprints are closed). Every
/// height and normal query therefore resolves an overlap by the **lowest
/// [`SectorId`]**, which keeps the answer independent of `HashMap` iteration
/// order; with non-overlapping chunks the rule never applies.
pub struct TerrainStreamer {
    pub manager: StreamingManager,
    chunks: HashMap<SectorId, TerrainChunk>,
}

impl TerrainStreamer {
    pub fn new(config: StreamingConfig, budget: StreamingBudget) -> Self {
        Self {
            manager: StreamingManager::new(config, budget),
            chunks: HashMap::new(),
        }
    }

    /// Registers a terrain chunk and its streaming metadata.
    pub fn register_chunk(&mut self, chunk: TerrainChunk) {
        let bounds = chunk.bounds();
        let sector_size = self.manager.config.sector_size;
        let mut world_chunk = WorldChunk::new(
            chunk.id,
            sector_size,
            bounds.min.y,
            bounds.max.y,
            chunk.memory_size_bytes(),
        );
        world_chunk.bounds = bounds;
        self.manager.register_chunk(world_chunk);
        self.chunks.insert(chunk.id, chunk);
    }

    /// Unregisters a terrain chunk from the streaming manager and drops its
    /// source data.
    ///
    /// A resident chunk releases its budget charge exactly once and emits one
    /// unload request through the manager; a queued load is cancelled.
    /// Returns the removed terrain data, or `None` when `id` was not
    /// registered, so a repeated unregister is a typed no-op. The same id can
    /// be registered again afterwards.
    pub fn unregister_chunk(&mut self, id: SectorId) -> Option<TerrainChunk> {
        self.manager.unregister_chunk(id);
        self.chunks.remove(&id)
    }

    /// Advances streaming (LOD targets, load queue, eviction) for one frame.
    pub fn update(&mut self, camera_pos: Vec3, velocity: Vec3, frame: u64) {
        self.manager.update(camera_pos, velocity, frame);
    }

    /// The source terrain data for a sector, resident or not.
    pub fn terrain_chunk(&self, id: SectorId) -> Option<&TerrainChunk> {
        self.chunks.get(&id)
    }

    pub fn is_resident(&self, id: SectorId) -> bool {
        self.manager
            .get_chunk(id)
            .map(|c| c.is_resident())
            .unwrap_or(false)
    }

    /// Terrain data for a sector, only while the streaming manager has it
    /// resident.
    pub fn resident_chunk(&self, id: SectorId) -> Option<&TerrainChunk> {
        if self.is_resident(id) {
            self.chunks.get(&id)
        } else {
            None
        }
    }

    /// Current LOD of a resident terrain chunk.
    pub fn lod_of(&self, id: SectorId) -> Option<ChunkLod> {
        self.manager
            .get_chunk(id)
            .filter(|c| c.is_resident())
            .map(|c| c.current_lod)
    }

    /// Height query across resident terrain chunks.
    ///
    /// When registered chunks overlap, the chunk stored under the **lowest
    /// [`SectorId`]** answers. `chunks` is a `HashMap`, so picking the first
    /// match would make the height depend on that map's randomized iteration
    /// order — two `TerrainStreamer`s holding identical data could then report
    /// different ground heights, and a replay would diverge.
    pub fn height_at(&self, world_pos: Vec3) -> Option<f32> {
        self.chunks
            .iter()
            .filter(|(id, _)| self.is_resident(**id))
            .filter_map(|(id, chunk)| chunk.height_at(world_pos).map(|height| (*id, height)))
            .min_by_key(|(id, _)| *id)
            .map(|(_, height)| height)
    }

    /// Height query across *all registered* terrain chunks, ignoring streaming
    /// residency.
    ///
    /// Only the normal stencil uses this: a normal is pure geometry, and
    /// gating the stencil on residency made a border normal change value when a
    /// neighbour chunk loaded or evicted. Overlaps resolve by lowest
    /// [`SectorId`], like [`Self::height_at`].
    fn height_at_registered(&self, world_pos: Vec3) -> Option<f32> {
        self.chunks
            .iter()
            .filter_map(|(id, chunk)| chunk.height_at(world_pos).map(|height| (*id, height)))
            .min_by_key(|(id, _)| *id)
            .map(|(_, height)| height)
    }

    /// Surface normal query across resident terrain chunks.
    ///
    /// Uses a central-difference stencil that reaches into neighbouring chunks,
    /// so chunk borders produce the same normal on both sides instead of two
    /// one-sided values. The stencil reads registered chunk data regardless of
    /// residency, so the result does not change as neighbours stream in or
    /// out; only the queried centre must be resident.
    pub fn normal_at(&self, world_pos: Vec3) -> Option<Vec3> {
        // Overlaps resolve by lowest `SectorId`, matching the stencil;
        // taking the stencil centre from a different chunk than the centre
        // height would mix two surfaces into one normal. The authoritative
        // surface must be resident for the centre to exist.
        let (id, chunk) = self
            .chunks
            .iter()
            .filter(|(_, chunk)| chunk.contains_xz(world_pos))
            .min_by_key(|(id, _)| **id)?;
        if !self.is_resident(*id) {
            return None;
        }
        let e = chunk.cell_size;
        let h_center = chunk.height_at(world_pos)?;

        let x0 = world_pos.x - e;
        let x1 = world_pos.x + e;
        let z0 = world_pos.z - e;
        let z1 = world_pos.z + e;
        let dx = match (
            self.height_at_registered(Vec3::new(x0, 0.0, world_pos.z)),
            self.height_at_registered(Vec3::new(x1, 0.0, world_pos.z)),
        ) {
            (Some(l), Some(r)) => (r - l) / (x1 - x0),
            (Some(l), None) => (h_center - l) / e,
            (None, Some(r)) => (r - h_center) / e,
            (None, None) => 0.0,
        };
        let dz = match (
            self.height_at_registered(Vec3::new(world_pos.x, 0.0, z0)),
            self.height_at_registered(Vec3::new(world_pos.x, 0.0, z1)),
        ) {
            (Some(l), Some(r)) => (r - l) / (z1 - z0),
            (Some(l), None) => (h_center - l) / e,
            (None, Some(r)) => (r - h_center) / e,
            (None, None) => 0.0,
        };
        // The samples are finite but their difference can overflow: a
        // non-finite slope must not leak into the returned normal.
        let dx = if dx.is_finite() { dx } else { 0.0 };
        let dz = if dz.is_finite() { dz } else { 0.0 };

        Some(Vec3::new(-dx, 1.0, -dz).normalize())
    }

    /// Height at the chunk's *current* streamed LOD, rather than a
    /// caller-supplied one. Gameplay queries near LOD boundaries should prefer
    /// this over [`Self::height_at_lod`].
    pub fn height_at_current_lod(&self, world_pos: Vec3) -> Option<f32> {
        self.chunks
            .iter()
            .filter_map(|(id, chunk)| {
                let lod = self.lod_of(*id)?;
                chunk
                    .height_at_lod(world_pos, lod)
                    .map(|height| (*id, height))
            })
            .min_by_key(|(id, _)| *id)
            .map(|(_, height)| height)
    }

    /// LOD-aware height query across resident terrain chunks.
    pub fn height_at_lod(&self, world_pos: Vec3, lod: ChunkLod) -> Option<f32> {
        self.chunks
            .iter()
            .filter(|(id, _)| self.is_resident(**id))
            .filter_map(|(id, chunk)| {
                chunk
                    .height_at_lod(world_pos, lod)
                    .map(|height| (*id, height))
            })
            .min_by_key(|(id, _)| *id)
            .map(|(_, height)| height)
    }

    /// Ids of terrain chunks currently resident in the streaming manager.
    pub fn resident_chunk_ids(&self) -> Vec<SectorId> {
        self.chunks
            .keys()
            .copied()
            .filter(|id| self.is_resident(*id))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ow_physics::{Heightfield, Ray};

    fn approx(a: f32, b: f32) {
        assert!((a - b).abs() < 1.0e-4, "{a} != {b}");
    }

    fn streamer() -> TerrainStreamer {
        let config = StreamingConfig {
            sector_size: 200.0,
            high_lod_radius: 50.0,
            medium_lod_radius: 400.0,
            low_lod_radius: 800.0,
            max_streaming_radius: 2000.0,
            velocity_anticipation_seconds: 0.0,
        };
        let budget = StreamingBudget {
            max_memory_bytes: 512 * 1024 * 1024,
            current_memory_bytes: 0,
            max_loading_per_frame: 8,
        };
        TerrainStreamer::new(config, budget)
    }

    #[test]
    fn bilinear_height_query() {
        let chunk = TerrainChunk::new(
            SectorId::new(0, 0),
            Vec3::ZERO,
            2,
            1.0,
            vec![0.0, 10.0, 20.0, 30.0],
        );
        approx(chunk.height_at(Vec3::ZERO).unwrap(), 0.0);
        approx(chunk.height_at(Vec3::new(1.0, 0.0, 1.0)).unwrap(), 30.0);
        approx(chunk.height_at(Vec3::new(0.5, 0.0, 0.5)).unwrap(), 15.0);
        approx(chunk.height_at(Vec3::new(0.25, 0.0, 0.75)).unwrap(), 17.5);
        assert_eq!(chunk.height_at(Vec3::new(2.0, 0.0, 0.0)), None);
    }

    #[test]
    fn normal_is_up_on_flat_ground() {
        let chunk = TerrainChunk::flat(SectorId::new(0, 0), 100.0, 4, 5.0);
        let n = chunk.normal_at(Vec3::new(30.0, 0.0, 70.0)).unwrap();
        approx(n.x, 0.0);
        approx(n.y, 1.0);
        approx(n.z, 0.0);
    }

    #[test]
    fn normal_follows_uphill_slope() {
        // h(x, z) = x: a plane rising towards +X.
        let chunk = TerrainChunk::new(
            SectorId::new(0, 0),
            Vec3::ZERO,
            2,
            1.0,
            vec![0.0, 1.0, 0.0, 1.0],
        );
        let n = chunk.normal_at(Vec3::new(0.5, 0.0, 0.5)).unwrap();
        approx(n.x, -std::f32::consts::FRAC_1_SQRT_2);
        approx(n.y, std::f32::consts::FRAC_1_SQRT_2);
        approx(n.z, 0.0);
    }

    #[test]
    fn bounds_cover_height_range() {
        let chunk = TerrainChunk::new(
            SectorId::new(0, 0),
            Vec3::ZERO,
            2,
            10.0,
            vec![-2.0, 3.0, 5.0, 9.0],
        );
        let b = chunk.bounds();
        approx(b.min.x, 0.0);
        approx(b.min.y, -2.0);
        approx(b.min.z, 0.0);
        approx(b.max.x, 10.0);
        approx(b.max.y, 9.0);
        approx(b.max.z, 10.0);
    }

    #[test]
    fn lod_strides_decimate_with_distance() {
        let chunk = TerrainChunk::flat(SectorId::new(0, 0), 100.0, 9, 1.0);
        assert_eq!(chunk.lod_stride(ChunkLod::High), 1);
        assert_eq!(chunk.lod_stride(ChunkLod::Medium), 2);
        assert_eq!(chunk.lod_stride(ChunkLod::Low), 4);
        assert_eq!(chunk.lod_stride(ChunkLod::Impostor), 8);
        // Grid corners are exact at every LOD.
        let corner = Vec3::new(100.0, 0.0, 100.0);
        for lod in [ChunkLod::High, ChunkLod::Medium, ChunkLod::Low, ChunkLod::Impostor] {
            approx(chunk.height_at_lod(corner, lod).unwrap(), 1.0);
        }
    }

    #[test]
    fn streaming_selects_lod_by_distance() {
        let mut s = streamer();
        s.register_chunk(TerrainChunk::flat(SectorId::new(0, 0), 200.0, 3, 5.0));
        s.register_chunk(TerrainChunk::flat(SectorId::new(1, 0), 200.0, 3, 5.0));

        // Camera sits over the first chunk: near chunk is High, the neighbour
        // 200 m away is Medium.
        s.update(Vec3::new(100.0, 5.0, 100.0), Vec3::ZERO, 1);
        assert_eq!(s.lod_of(SectorId::new(0, 0)), Some(ChunkLod::High));
        assert_eq!(s.lod_of(SectorId::new(1, 0)), Some(ChunkLod::Medium));
    }

    #[test]
    fn height_queries_only_see_resident_chunks() {
        let mut s = streamer();
        s.register_chunk(TerrainChunk::flat(SectorId::new(0, 0), 200.0, 3, 5.0));
        let pos = Vec3::new(100.0, 0.0, 100.0);
        assert_eq!(s.height_at(pos), None, "not streamed in yet");

        s.update(Vec3::new(100.0, 5.0, 100.0), Vec3::ZERO, 1);
        approx(s.height_at(pos).unwrap(), 5.0);
        approx(s.normal_at(pos).unwrap().y, 1.0);
    }

    #[test]
    fn unregistering_a_terrain_chunk_removes_it_and_allows_reregistration() {
        let mut s = streamer();
        let id = SectorId::new(0, 0);
        let pos = Vec3::new(100.0, 0.0, 100.0);
        s.register_chunk(TerrainChunk::flat(id, 200.0, 3, 5.0));
        s.update(Vec3::new(100.0, 5.0, 100.0), Vec3::ZERO, 1);
        assert!(s.is_resident(id));
        approx(s.height_at(pos).unwrap(), 5.0);
        let charged = s.manager.get_chunk(id).unwrap().memory_size_bytes;
        assert_eq!(s.manager.budget.current_memory_bytes, charged);

        let removed = s
            .unregister_chunk(id)
            .expect("registered terrain chunk is removed");
        assert_eq!(removed.id, id);
        assert!(s.terrain_chunk(id).is_none());
        assert!(!s.is_resident(id));
        assert_eq!(s.lod_of(id), None);
        assert_eq!(s.height_at(pos), None, "removed chunk must not answer");
        assert_eq!(s.normal_at(pos), None);
        assert_eq!(s.height_at_current_lod(pos), None);
        assert_eq!(s.manager.total_chunks(), 0);
        assert_eq!(s.manager.budget.current_memory_bytes, 0);

        // Double unregister is a typed no-op.
        assert!(s.unregister_chunk(id).is_none());
        assert_eq!(s.manager.total_chunks(), 0);
        assert_eq!(s.manager.budget.current_memory_bytes, 0);

        // The same sector registers again and streams normally.
        s.register_chunk(TerrainChunk::flat(id, 200.0, 3, 7.0));
        s.update(Vec3::new(100.0, 5.0, 100.0), Vec3::ZERO, 2);
        approx(s.height_at(pos).unwrap(), 7.0);
    }

    /// Overlapping registrations must resolve the same way in every manager.
    ///
    /// The chunks live in a `HashMap`, so "first match wins" made the answer
    /// depend on that map's randomized iteration order: two managers holding
    /// identical data could report different ground heights at the same point
    /// (and a seeded replay could diverge). The rule is now lowest `SectorId`,
    /// and the normal's centre sample comes from that same chunk instead of a
    /// second, possibly different, query.
    #[test]
    fn overlapping_chunks_resolve_by_lowest_sector_id() {
        let pos = Vec3::new(100.0, 0.0, 100.0);
        let low_id = SectorId::new(0, 0);
        let high_id = SectorId::new(1, 0);
        for trial in 0..16 {
            let mut s = streamer();
            // Two chunks claim the *same* footprint [0,200]^2 with different
            // heights, so every query inside it has two candidate answers.
            let low = TerrainChunk::flat(low_id, 200.0, 3, 1.0);
            let mut high = TerrainChunk::flat(high_id, 200.0, 3, 9.0);
            high.origin = Vec3::ZERO;
            // Insertion order must not matter either.
            if trial % 2 == 0 {
                s.register_chunk(low);
                s.register_chunk(high);
            } else {
                s.register_chunk(high);
                s.register_chunk(low);
            }
            s.update(pos, Vec3::ZERO, 1);
            assert!(s.is_resident(low_id) && s.is_resident(high_id));

            approx(s.height_at(pos).unwrap(), 1.0);
            approx(s.height_at_lod(pos, ChunkLod::High).unwrap(), 1.0);
            approx(s.height_at_current_lod(pos).unwrap(), 1.0);
            // Centre and stencil all come from the low-id surface, so the
            // overlap cannot tilt the normal: mixing surfaces here produced a
            // slope of (9 - 1) / 200 between two flat fields.
            let normal = s.normal_at(pos).unwrap();
            approx(normal.y, 1.0);
            approx(normal.x, 0.0);
            approx(normal.z, 0.0);
        }
    }

    #[test]
    fn memory_budget_evicts_terrain_chunks() {
        let probe = TerrainChunk::flat(SectorId::new(0, 0), 200.0, 3, 5.0);
        let chunk_bytes = probe.memory_size_bytes();

        let config = StreamingConfig {
            sector_size: 200.0,
            high_lod_radius: 10_000.0,
            medium_lod_radius: 10_000.0,
            low_lod_radius: 10_000.0,
            max_streaming_radius: 10_000.0,
            velocity_anticipation_seconds: 0.0,
        };
        let budget = StreamingBudget {
            max_memory_bytes: chunk_bytes + chunk_bytes / 2,
            current_memory_bytes: 0,
            max_loading_per_frame: 8,
        };
        let mut s = TerrainStreamer::new(config, budget);
        s.register_chunk(probe);
        s.register_chunk(TerrainChunk::flat(SectorId::new(1, 0), 200.0, 3, 5.0));

        s.update(Vec3::new(200.0, 5.0, 100.0), Vec3::ZERO, 1);
        assert_eq!(s.resident_chunk_ids().len(), 1, "budget fits one chunk");
        assert!(s.manager.budget.current_memory_bytes <= s.manager.budget.max_memory_bytes);

        // Moving far outside the streaming radius unloads the survivor.
        s.update(Vec3::new(100_000.0, 5.0, 100_000.0), Vec3::ZERO, 2);
        assert!(s.resident_chunk_ids().is_empty());
        assert_eq!(s.manager.budget.current_memory_bytes, 0);
    }

    #[test]
    fn lod_reproduces_linear_slope_for_every_resolution() {
        for resolution in 2..=17 {
            let mut heights = Vec::new();
            for _z in 0..resolution {
                for x in 0..resolution {
                    heights.push(x as f32);
                }
            }
            let chunk =
                TerrainChunk::new(SectorId::new(0, 0), Vec3::ZERO, resolution, 1.0, heights);
            for lod in [
                ChunkLod::High,
                ChunkLod::Medium,
                ChunkLod::Low,
                ChunkLod::Impostor,
            ] {
                for k in 0..resolution {
                    let x = k as f32;
                    let edge_z = (resolution - 1) as f32;
                    approx(
                        chunk.height_at_lod(Vec3::new(x, 0.0, 0.0), lod).unwrap(),
                        x,
                    );
                    approx(
                        chunk
                            .height_at_lod(Vec3::new(x, 0.0, edge_z), lod)
                            .unwrap(),
                        x,
                    );
                }
            }
        }
    }

    #[test]
    fn terrain_and_heightfield_share_a_surface() {
        let mut lcg = 4242u32;
        let mut rand = |min: f32, max: f32| {
            lcg = lcg.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            min + (lcg as f32 / u32::MAX as f32) * (max - min)
        };
        let mut heights = Vec::new();
        for _ in 0..36 {
            heights.push(rand(0.0, 8.0));
        }
        let chunk = TerrainChunk::new(
            SectorId::new(0, 0),
            Vec3::ZERO,
            6,
            1.0,
            heights.clone(),
        );
        let field = Heightfield::new(Vec3::ZERO, 6, 1.0, heights);

        for _ in 0..100 {
            let x = rand(0.0, 5.0);
            let z = rand(0.0, 5.0);
            let expected = chunk.height_at(Vec3::new(x, 0.0, z)).unwrap();
            let hit = field
                .raycast(&Ray::new(Vec3::new(x, 50.0, z), Vec3::DOWN))
                .unwrap();
            approx(hit.point.y, expected);
        }
    }

    #[test]
    fn border_normals_agree_across_chunks() {
        let mut s = streamer();
        let heights_a: Vec<f32> = (0..5)
            .flat_map(|_z| (0..5).map(|x| (x * x) as f32))
            .collect();
        let heights_b: Vec<f32> = (0..5)
            .flat_map(|_z| (0..5).map(|x| ((4 + x) * (4 + x)) as f32))
            .collect();
        s.register_chunk(TerrainChunk::new(
            SectorId::new(0, 0),
            Vec3::ZERO,
            5,
            1.0,
            heights_a,
        ));
        s.register_chunk(TerrainChunk::new(
            SectorId::new(1, 0),
            Vec3::new(4.0, 0.0, 0.0),
            5,
            1.0,
            heights_b,
        ));
        s.update(Vec3::new(4.0, 1.0, 2.0), Vec3::ZERO, 1);

        let n = s.normal_at(Vec3::new(4.0, 0.0, 2.0)).unwrap();
        // h = x^2 has slope 8 at x = 4.
        let expected = Vec3::new(-8.0, 1.0, 0.0).normalize();
        approx(n.x, expected.x);
        approx(n.y, expected.y);
        approx(n.z, expected.z);
    }

    /// V2-24, pinned as measured bias rather than changed: a chunk-local stencil
    /// is one-sided at a border, and that answer is *documented* on
    /// [`TerrainChunk::normal_at`], not accidental.
    ///
    /// The two chunks below sample the same surface `h = x^2` across the seam at
    /// world `x = 4`. Chunk-local, the left chunk reports slope **7** (it can only
    /// difference `h(4) - h(3)`) and the right chunk reports **9**
    /// (`h(5) - h(4)`), so the surfaces meet at an angle that is not there. The
    /// streamer's central difference reaches into the registered neighbour and
    /// reports the true slope **8** — the value the review recorded as missing.
    ///
    /// The chunk-local half is not fixed by giving a chunk neighbour links: the
    /// cross-seam answer already exists as [`TerrainStreamer::normal_at`], which
    /// is the documented API for border queries, so this test pins both answers
    /// (7 / 9 one-sided, 8 across the seam) instead of letting either drift.
    #[test]
    fn chunk_local_border_normals_are_one_sided_by_design() {
        let heights_a: Vec<f32> = (0..5)
            .flat_map(|_z| (0..5).map(|x| (x * x) as f32))
            .collect();
        let heights_b: Vec<f32> = (0..5)
            .flat_map(|_z| (0..5).map(|x| ((4 + x) * (4 + x)) as f32))
            .collect();
        let chunk_a = TerrainChunk::new(SectorId::new(0, 0), Vec3::ZERO, 5, 1.0, heights_a);
        let chunk_b = TerrainChunk::new(
            SectorId::new(1, 0),
            Vec3::new(4.0, 0.0, 0.0),
            5,
            1.0,
            heights_b,
        );

        // Both chunks own world x = 4; each answers with its own one-sided slope.
        // The slope is recovered from the normal as `-n.x / n.y` and compared
        // as a slope, not as a component: the normals are within 0.4% of each
        // other while the slopes differ by 29%, which is exactly why this bias is
        // easy to miss in a normal-space test.
        let at = Vec3::new(4.0, 0.0, 2.0);
        let slope_of = |n: Vec3| -n.x / n.y;
        let left = chunk_a.normal_at(at).unwrap();
        approx(slope_of(left), 7.0);
        let right = chunk_b.normal_at(at).unwrap();
        approx(slope_of(right), 9.0);
        assert!(
            (slope_of(left) - slope_of(right)).abs() > 1.0,
            "the one-sided seam bias is what this pins: slope {} vs {}",
            slope_of(left),
            slope_of(right)
        );

        // The cross-seam API answers with the central difference, and its answer
        // is neither of the two one-sided ones.
        let mut s = streamer();
        s.register_chunk(chunk_a);
        s.register_chunk(chunk_b);
        s.update(at, Vec3::ZERO, 1);
        let n = s.normal_at(at).unwrap();
        let expected = Vec3::new(-8.0, 1.0, 0.0).normalize();
        approx(n.x, expected.x);
        approx(n.y, expected.y);
        approx(n.z, expected.z);
    }

    #[test]
    fn border_normal_is_independent_of_neighbour_residency() {
        let heights_a: Vec<f32> = (0..5)
            .flat_map(|_z| (0..5).map(|x| (x * x) as f32))
            .collect();
        let heights_b: Vec<f32> = (0..5)
            .flat_map(|_z| (0..5).map(|x| ((4 + x) * (4 + x)) as f32))
            .collect();
        let chunk_a = TerrainChunk::new(SectorId::new(0, 0), Vec3::ZERO, 5, 1.0, heights_a);
        let chunk_b = TerrainChunk::new(SectorId::new(1, 0), Vec3::new(4.0, 0.0, 0.0), 5, 1.0, heights_b);
        let chunk_bytes = chunk_a.memory_size_bytes();

        let config = StreamingConfig {
            sector_size: 200.0,
            high_lod_radius: 10_000.0,
            medium_lod_radius: 10_000.0,
            low_lod_radius: 10_000.0,
            max_streaming_radius: 10_000.0,
            velocity_anticipation_seconds: 0.0,
        };
        let budget = StreamingBudget {
            max_memory_bytes: chunk_bytes + chunk_bytes / 2,
            current_memory_bytes: 0,
            max_loading_per_frame: 8,
        };
        let mut s = TerrainStreamer::new(config, budget);
        s.register_chunk(chunk_a);
        s.register_chunk(chunk_b);
        s.update(Vec3::new(4.0, 1.0, 2.0), Vec3::ZERO, 1);

        // The budget fits one chunk; the left chunk wins the tie.
        assert!(s.is_resident(SectorId::new(0, 0)));
        assert!(
            !s.is_resident(SectorId::new(1, 0)),
            "the neighbour must be non-resident for this regression"
        );

        // h = x^2 still has slope 8 at x = 4: the stencil must read the
        // registered neighbour even though it is not streamed in.
        let n = s.normal_at(Vec3::new(4.0, 0.0, 2.0)).unwrap();
        let expected = Vec3::new(-8.0, 1.0, 0.0).normalize();
        approx(n.x, expected.x);
        approx(n.y, expected.y);
        approx(n.z, expected.z);
    }

    #[test]
    fn height_at_current_lod_uses_streamed_lod() {
        let mut s = streamer();
        let mut heights = vec![0.0; 81];
        heights[2 * 9 + 2] = 10.0; // spike missed by stride 4
        s.register_chunk(TerrainChunk::new(
            SectorId::new(0, 0),
            Vec3::ZERO,
            9,
            1.0,
            heights,
        ));
        // ~492 m from the chunk: the Low tier (400..800).
        s.update(Vec3::new(500.0, 0.0, 4.0), Vec3::ZERO, 1);
        assert_eq!(s.lod_of(SectorId::new(0, 0)), Some(ChunkLod::Low));

        let spike = Vec3::new(2.0, 0.0, 2.0);
        approx(s.height_at_current_lod(spike).unwrap(), 0.0);
        approx(s.height_at_lod(spike, ChunkLod::High).unwrap(), 10.0);
    }

    /// F14 (qa-terrain-integration, `crates/world` half): a stored non-finite
    /// sample must not leak through the LOD query path either.
    /// `TerrainChunk::height_at` filters it, but `height_at_lod` used to return
    /// `Some(NaN)` whenever a decimated tier sampled the poisoned corner, and
    /// the gameplay-facing `TerrainStreamer::height_at_current_lod` handed that
    /// straight on to placement.
    #[test]
    fn lod_height_query_does_not_leak_non_finite_samples() {
        let mut chunk = TerrainChunk::flat(SectorId::new(0, 0), 8.0, 9, 5.0);
        chunk.heights[0] = f32::NAN;

        let poisoned = Vec3::new(0.5, 0.0, 0.5);
        assert_eq!(chunk.height_at(poisoned), None);
        // Full resolution delegates to `height_at`, which already filters.
        assert_eq!(chunk.height_at_lod(poisoned, ChunkLod::High), None);
        // Strides 2 and 4 both bracket sample (0, 0) at this position.
        assert_eq!(chunk.height_at_lod(poisoned, ChunkLod::Medium), None);
        assert_eq!(chunk.height_at_lod(poisoned, ChunkLod::Low), None);

        // A decimated query that never reads the bad sample still answers.
        approx(
            chunk.height_at_lod(Vec3::new(6.5, 0.0, 6.5), ChunkLod::Medium)
                .expect("untouched corner stays queryable"),
            5.0,
        );

        // The streamer's gameplay-facing current-LOD query inherits it.
        let mut s = streamer();
        s.register_chunk(chunk);
        s.update(Vec3::new(500.0, 0.0, 4.0), Vec3::ZERO, 1);
        assert_eq!(s.lod_of(SectorId::new(0, 0)), Some(ChunkLod::Low));
        assert_eq!(
            s.height_at_current_lod(poisoned),
            None,
            "current-LOD gameplay query must not return NaN"
        );
    }

    #[test]
    #[should_panic(expected = "finite")]
    fn non_finite_heights_rejected() {
        TerrainChunk::new(
            SectorId::new(0, 0),
            Vec3::ZERO,
            2,
            1.0,
            vec![f32::NAN, 0.0, 0.0, 0.0],
        );
    }

    /// V2-23: struct-literal construction and post-construction mutation
    /// (public fields) must not panic or produce non-finite results.
    #[test]
    fn public_fields_cannot_panic() {
        let empty = TerrainChunk {
            id: SectorId::new(0, 0),
            origin: Vec3::ZERO,
            resolution: 0,
            cell_size: 1.0,
            heights: Vec::new(),
        };
        assert_eq!(empty.extent(), 0.0);
        assert_eq!(empty.lod_stride(ChunkLod::Impostor), 1);
        assert_eq!(empty.height_at_local(1.0, 1.0), 0.0);
        assert!(empty.height_at(Vec3::ZERO).is_none());
        let bounds = empty.bounds();
        assert!(bounds.min.y.is_finite() && bounds.max.y.is_finite());

        let mut chunk = TerrainChunk::flat(SectorId::new(0, 0), 100.0, 4, 5.0);
        chunk.heights[0] = f32::NAN;
        let bounds = chunk.bounds();
        assert!(bounds.min.y.is_finite() && bounds.max.y.is_finite());
        assert!(chunk.height_at(Vec3::ZERO).is_none());
        let normal = chunk.normal_at(Vec3::ZERO).unwrap();
        assert!(normal.x.is_finite() && normal.y.is_finite() && normal.z.is_finite());

        // `cell_size` is public too: a NaN or negative value used to make
        // `height_at_local`'s `clamp(0.0, extent)` panic (NaN bound / min > max)
        // and leaked a non-finite XZ extent into `bounds`.
        for cell_size in [f32::NAN, -1.0, 0.0] {
            let mut hostile = TerrainChunk::flat(SectorId::new(0, 0), 100.0, 4, 5.0);
            hostile.cell_size = cell_size;
            assert!(
                hostile.height_at_local(1.0, 1.0).is_finite(),
                "height_at_local must not panic or return NaN for cell_size {cell_size}"
            );
            let bounds = hostile.bounds();
            for value in [
                bounds.min.x, bounds.min.z, bounds.max.x, bounds.max.z,
            ] {
                assert!(
                    value.is_finite(),
                    "bounds must stay finite for cell_size {cell_size}: {bounds:?}"
                );
            }
        }

        // A poisoned origin must not leak NaN into the bounds either.
        let mut hostile = TerrainChunk::flat(SectorId::new(0, 0), 100.0, 4, 5.0);
        hostile.origin = Vec3::new(f32::NAN, f32::NAN, f32::INFINITY);
        let bounds = hostile.bounds();
        assert!(bounds.min.x.is_finite() && bounds.max.x.is_finite());
        assert!(bounds.min.z.is_finite() && bounds.max.z.is_finite());
    }

    #[test]
    fn extreme_finite_samples_do_not_turn_a_corner_into_nan() {
        // `0 * (h10 - h00)` was `0 * -inf = NaN` at the exact corner.
        let chunk = TerrainChunk::new(
            SectorId::new(0, 0),
            Vec3::ZERO,
            2,
            1.0,
            vec![3.0e38, -3.0e38, 3.0e38, 3.0e38],
        );
        assert_eq!(chunk.height_at(Vec3::ZERO), Some(3.0e38));
    }

    #[test]
    fn hostile_resolution_cannot_overflow_sample_indices() {
        let chunk = TerrainChunk {
            id: SectorId::new(0, 0),
            origin: Vec3::ZERO,
            resolution: usize::MAX,
            cell_size: 1.0,
            heights: vec![5.0],
        };
        // `(resolution - 2) as f32` rounds to 2^64 and the saturated cast
        // reached `usize::MAX`, so `ix + 1` overflowed in the interpolation.
        assert!(chunk.height_at_local(1.0e38, 1.0e38).is_finite());
        assert!(chunk.sample(usize::MAX, usize::MAX).is_finite());
    }

    #[test]
    fn streamer_normal_sanitizes_overflowing_stencil_slopes() {
        let mut s = streamer();
        let mut heights = Vec::new();
        for _ in 0..3 {
            heights.extend([-3.0e38, 0.0, 3.0e38]);
        }
        s.register_chunk(TerrainChunk::new(
            SectorId::new(0, 0),
            Vec3::ZERO,
            3,
            1.0,
            heights,
        ));
        s.update(Vec3::new(1.0, 0.0, 0.0), Vec3::ZERO, 1);
        // (3e38 - (-3e38)) overflows f32: the slope is infinite, not the normal.
        let n = s.normal_at(Vec3::new(1.0, 0.0, 0.0)).unwrap();
        assert!(n.x.is_finite() && n.y.is_finite() && n.z.is_finite(), "{n:?}");
    }

    #[test]
    fn normal_does_not_mix_two_overlapping_surfaces_across_residency() {
        let mut s = streamer();
        // A large flat resident surface...
        s.register_chunk(TerrainChunk::new(
            SectorId::new(1, 0),
            Vec3::ZERO,
            3,
            100.0,
            vec![0.0; 9],
        ));
        // ...overlapped by a lower-id surface 100 m higher.
        s.register_chunk(TerrainChunk::new(
            SectorId::new(0, 0),
            Vec3::ZERO,
            3,
            1.0,
            vec![100.0; 9],
        ));
        s.update(Vec3::new(1.5, 0.0, 1.5), Vec3::ZERO, 1);
        s.manager.unload_chunk(SectorId::new(0, 0));
        assert!(s.is_resident(SectorId::new(1, 0)));

        // The lower-id surface owns this point but is not resident: mixing the
        // resident centre with its stencil samples tilted the normal.
        assert_eq!(s.normal_at(Vec3::new(1.5, 0.0, 1.5)), None);
    }

    // ------------------------------------------------------------------
    // terrain-fuzz: deterministic model check of the terrain/streamer
    // invariants.
    //
    // A fixed-seed LCG drives a bounded operation sequence (register,
    // unload, camera move, height write, coverage flip) against a simple
    // reference model: a `HashMap` of sector -> heightfield samples plus the
    // residency and accounting state the streaming manager must agree with.
    // After every step a query is cross-checked against the model. The
    // corpus is a pure function of the seed, so a failure reproduces exactly.
    // ------------------------------------------------------------------

    use std::collections::{HashMap, HashSet};

    /// LOD tiers of the model-check streamers. Distinct radii make camera
    /// moves actually change a chunk's tier, so the model checks the whole
    /// selection ladder rather than a single radius.
    const HIGH_LOD_RADIUS: f32 = 80.0;
    const MEDIUM_LOD_RADIUS: f32 = 140.0;
    const LOW_LOD_RADIUS: f32 = 200.0;
    const MAX_STREAMING_RADIUS: f32 = 260.0;

    /// Reference LOD selection: the documented distance ladder.
    fn model_lod(distance: f32) -> Option<ChunkLod> {
        if !distance.is_finite() {
            return None;
        }
        let distance = distance.max(0.0);
        if distance <= HIGH_LOD_RADIUS {
            Some(ChunkLod::High)
        } else if distance <= MEDIUM_LOD_RADIUS {
            Some(ChunkLod::Medium)
        } else if distance <= LOW_LOD_RADIUS {
            Some(ChunkLod::Low)
        } else if distance <= MAX_STREAMING_RADIUS {
            Some(ChunkLod::Impostor)
        } else {
            None
        }
    }

    /// Fixed-seed LCG: no dependency, identical corpus on every run.
    struct ModelRng(u64);

    impl ModelRng {
        fn new(seed: u64) -> Self {
            Self(seed)
        }

        fn next_u32(&mut self) -> u32 {
            self.0 = self
                .0
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            (self.0 >> 32) as u32
        }

        fn below(&mut self, n: usize) -> usize {
            (self.next_u32() as usize) % n
        }

        fn unit(&mut self) -> f32 {
            self.next_u32() as f32 / u32::MAX as f32
        }

        fn range(&mut self, lo: f32, hi: f32) -> f32 {
            lo + (hi - lo) * self.unit()
        }

        fn chance(&mut self, percent: u32) -> bool {
            self.next_u32() % 100 < percent
        }
    }

    /// A sample value from the hostile end of what public fields can hold.
    fn hostile_value(rng: &mut ModelRng) -> f32 {
        match rng.below(8) {
            0 => f32::NAN,
            1 => f32::INFINITY,
            2 => f32::NEG_INFINITY,
            3 => 3.0e38,
            4 => -3.0e38,
            5 => f32::MIN_POSITIVE,
            6 => -f32::MIN_POSITIVE,
            _ => rng.range(-50.0, 50.0),
        }
    }

    /// Reference heightfield for one sector, evaluated independently of
    /// `TerrainChunk`.
    #[derive(Clone)]
    struct ModelChunk {
        origin: Vec3,
        resolution: usize,
        cell_size: f32,
        heights: Vec<f32>,
    }

    impl ModelChunk {
        fn extent(&self) -> f32 {
            self.resolution.saturating_sub(1) as f32 * self.cell_size
        }

        fn contains_xz(&self, pos: Vec3) -> bool {
            let extent = self.extent();
            pos.x >= self.origin.x
                && pos.x <= self.origin.x + extent
                && pos.z >= self.origin.z
                && pos.z <= self.origin.z + extent
        }

        fn sample(&self, ix: usize, iz: usize) -> f32 {
            self.heights[iz * self.resolution + ix]
        }

        /// Triangle interpolation over the documented `(p00, p01, p10)` /
        /// `(p10, p01, p11)` split, evaluated in `f64`.
        fn height_at(&self, pos: Vec3) -> Option<f32> {
            if self.resolution < 2 || !self.contains_xz(pos) {
                return None;
            }
            let extent = self.extent();
            let lx = (pos.x - self.origin.x).clamp(0.0, extent);
            let lz = (pos.z - self.origin.z).clamp(0.0, extent);
            let gx = lx / self.cell_size;
            let gz = lz / self.cell_size;
            let ix = (gx.floor() as usize).min(self.resolution - 2);
            let iz = (gz.floor() as usize).min(self.resolution - 2);
            let fx = f64::from(gx - ix as f32);
            let fz = f64::from(gz - iz as f32);
            let h00 = f64::from(self.sample(ix, iz));
            let h10 = f64::from(self.sample(ix + 1, iz));
            let h01 = f64::from(self.sample(ix, iz + 1));
            let h11 = f64::from(self.sample(ix + 1, iz + 1));
            let value = if fx + fz <= 1.0 {
                h00 + fx * (h10 - h00) + fz * (h01 - h00)
            } else {
                let a = 1.0 - fx;
                let b = 1.0 - fz;
                h11 + a * (h01 - h11) + b * (h10 - h11)
            };
            let value = value as f32;
            value.is_finite().then_some(value)
        }
    }

    /// Bounds snapshot taken at registration time: the streaming manager
    /// keeps the bounds it was handed, so in-place height writes must not
    /// move them.
    #[derive(Clone, Copy)]
    struct StreamBounds {
        min: Vec3,
        max: Vec3,
    }

    /// The reference model: sector -> heightfield, plus the residency and
    /// accounting state the streaming manager must agree with.
    struct TerrainModel {
        chunks: HashMap<SectorId, ModelChunk>,
        stream_bounds: HashMap<SectorId, StreamBounds>,
        memory: HashMap<SectorId, usize>,
        resident: HashSet<SectorId>,
        camera: Vec3,
    }

    impl TerrainModel {
        fn new() -> Self {
            Self {
                chunks: HashMap::new(),
                stream_bounds: HashMap::new(),
                memory: HashMap::new(),
                resident: HashSet::new(),
                camera: Vec3::ZERO,
            }
        }

        /// Mirrors `TerrainStreamer::register_chunk`: snapshot the bounds,
        /// charge the sample memory, and reset residency (the manager owns it).
        fn register(&mut self, id: SectorId, chunk: ModelChunk) {
            let mut min_y = f32::INFINITY;
            let mut max_y = f32::NEG_INFINITY;
            for &height in &chunk.heights {
                if height.is_finite() {
                    min_y = min_y.min(height);
                    max_y = max_y.max(height);
                }
            }
            if !min_y.is_finite() || !max_y.is_finite() {
                min_y = 0.0;
                max_y = 0.0;
            }
            let extent = chunk.extent();
            self.stream_bounds.insert(
                id,
                StreamBounds {
                    min: Vec3::new(chunk.origin.x, min_y, chunk.origin.z),
                    max: Vec3::new(chunk.origin.x + extent, max_y, chunk.origin.z + extent),
                },
            );
            self.memory.insert(
                id,
                std::mem::size_of::<TerrainChunk>()
                    + chunk.heights.len() * std::mem::size_of::<f32>(),
            );
            self.chunks.insert(id, chunk);
            self.resident.remove(&id);
        }

        /// Mirrors `TerrainStreamer::unregister_chunk`: drop the heightfield
        /// and every bookkeeping entry derived from it. Returns whether it
        /// existed, like the streamer's typed `Option` result.
        fn unregister(&mut self, id: SectorId) -> bool {
            self.resident.remove(&id);
            self.memory.remove(&id);
            self.stream_bounds.remove(&id);
            self.chunks.remove(&id).is_some()
        }

        /// The manager replaces non-finite camera components with the last
        /// finite camera point.
        fn sanitize_camera(&mut self, camera: Vec3) -> Vec3 {
            let pick =
                |value: f32, last: f32| if value.is_finite() { value } else { last };
            let camera = Vec3::new(
                pick(camera.x, self.camera.x),
                pick(camera.y, self.camera.y),
                pick(camera.z, self.camera.z),
            );
            self.camera = camera;
            camera
        }

        /// Distance from `camera` to a chunk's registered bounds.
        fn distance_to(&self, id: SectorId, camera: Vec3) -> f32 {
            let bounds = self.stream_bounds[&id];
            let closest = Vec3::new(
                camera.x.clamp(bounds.min.x, bounds.max.x),
                camera.y.clamp(bounds.min.y, bounds.max.y),
                camera.z.clamp(bounds.min.z, bounds.max.z),
            );
            (camera - closest).length()
        }

        /// Chunks the streaming radius keeps, evaluated against the bounds
        /// snapshotted at registration.
        fn desired(&self, camera: Vec3) -> HashSet<SectorId> {
            self.chunks
                .keys()
                .copied()
                .filter(|id| model_lod(self.distance_to(*id, camera)).is_some())
                .collect()
        }

        /// Lowest-SectorId resolution over the model's heightfields.
        fn height_at(&self, pos: Vec3, resident_only: bool) -> Option<f32> {
            self.chunks
                .iter()
                .filter(|(id, _)| !resident_only || self.resident.contains(*id))
                .filter_map(|(id, chunk)| chunk.height_at(pos).map(|height| (*id, height)))
                .min_by_key(|(id, _)| *id)
                .map(|(_, height)| height)
        }

        /// Lowest-SectorId chunk whose footprint covers `pos`, whether or not
        /// it can produce a finite height.
        fn authority(&self, pos: Vec3, resident_only: bool) -> Option<SectorId> {
            self.chunks
                .iter()
                .filter(|(id, _)| !resident_only || self.resident.contains(*id))
                .filter(|(_, chunk)| chunk.contains_xz(pos))
                .map(|(id, _)| *id)
                .min()
        }

        fn covering_count(&self, pos: Vec3) -> usize {
            self.chunks
                .values()
                .filter(|chunk| chunk.contains_xz(pos))
                .count()
        }

        /// Registered ids in a stable order. `HashMap` iteration order is
        /// randomized per process, so the operation corpus must never depend
        /// on it; indexing the raw key order made the "deterministic" run
        /// differ from process to process.
        fn sorted_ids(&self) -> Vec<SectorId> {
            let mut ids: Vec<SectorId> = self.chunks.keys().copied().collect();
            ids.sort_unstable();
            ids
        }

        /// Range of the finite samples of every chunk covering `pos`; a
        /// finite interpolation cannot leave it.
        fn finite_height_range(&self, pos: Vec3) -> Option<(f32, f32)> {
            let mut lo = f32::INFINITY;
            let mut hi = f32::NEG_INFINITY;
            for chunk in self.chunks.values().filter(|chunk| chunk.contains_xz(pos)) {
                for &height in &chunk.heights {
                    if height.is_finite() {
                        lo = lo.min(height);
                        hi = hi.max(height);
                    }
                }
            }
            (lo.is_finite() && hi.is_finite()).then_some((lo, hi))
        }
    }

    fn model_chunk_of(chunk: &TerrainChunk) -> ModelChunk {
        ModelChunk {
            origin: Vec3::new(chunk.origin.x, 0.0, chunk.origin.z),
            resolution: chunk.resolution,
            cell_size: chunk.cell_size,
            heights: chunk.heights.clone(),
        }
    }

    fn write_heights(target: &mut [f32], values: &[f32]) {
        for (sample, value) in target.iter_mut().zip(values) {
            *sample = *value;
        }
    }

    /// `HashMap` key order is randomized per process; the corpus picks from
    /// this list by index, so it must be sorted to stay deterministic.
    fn sorted_registered_ids(registered: &HashMap<SectorId, usize>) -> Vec<SectorId> {
        let mut ids: Vec<SectorId> = registered.keys().copied().collect();
        ids.sort_unstable();
        ids
    }

    fn sector_ids() -> [SectorId; 6] {
        [
            SectorId::new(0, 0),
            SectorId::new(0, 1),
            SectorId::new(1, 0),
            SectorId::new(1, 2),
            SectorId::new(2, 1),
            SectorId::new(3, 0),
        ]
    }

    fn model_streamer() -> TerrainStreamer {
        let config = StreamingConfig {
            sector_size: 100.0,
            high_lod_radius: HIGH_LOD_RADIUS,
            medium_lod_radius: MEDIUM_LOD_RADIUS,
            low_lod_radius: LOW_LOD_RADIUS,
            max_streaming_radius: MAX_STREAMING_RADIUS,
            velocity_anticipation_seconds: 0.0,
        };
        let budget = StreamingBudget {
            max_memory_bytes: usize::MAX,
            current_memory_bytes: 0,
            max_loading_per_frame: 64,
        };
        TerrainStreamer::new(config, budget)
    }

    fn random_terrain_chunk(rng: &mut ModelRng, id: SectorId) -> TerrainChunk {
        let origins = [
            Vec3::ZERO,
            Vec3::new(20.0, 0.0, 0.0),
            Vec3::new(0.0, 0.0, 20.0),
            Vec3::new(35.0, 0.0, 5.0),
            Vec3::new(60.0, 0.0, 60.0),
        ];
        let origin = origins[rng.below(origins.len())];
        let resolution = [2usize, 3, 4, 5, 9][rng.below(5)];
        let cell_size = [1.0f32, 2.0, 7.5, 25.0][rng.below(4)];
        let heights: Vec<f32> = (0..resolution * resolution)
            .map(|_| rng.range(-50.0, 50.0))
            .collect();
        let mut chunk = TerrainChunk::new(id, origin, resolution, cell_size, heights);
        // Hostile samples can only exist through the public fields.
        if rng.chance(25) {
            for _ in 0..1 + rng.below(3) {
                let index = rng.below(chunk.heights.len());
                chunk.heights[index] = hostile_value(rng);
            }
        }
        chunk
    }

    fn random_camera(rng: &mut ModelRng) -> Vec3 {
        if rng.chance(15) {
            Vec3::new(
                [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, 1.0e38][rng.below(4)],
                rng.range(-20.0, 20.0),
                [f32::NAN, 0.0, -5.0][rng.below(3)],
            )
        } else {
            Vec3::new(
                rng.range(-40.0, 200.0),
                rng.range(-20.0, 20.0),
                rng.range(-40.0, 200.0),
            )
        }
    }

    fn random_finite_camera(rng: &mut ModelRng) -> Vec3 {
        if rng.chance(10) {
            // A finite teleport far outside the streaming radius.
            Vec3::new(1.0e38, 0.0, -1.0e38)
        } else {
            Vec3::new(
                rng.range(-40.0, 200.0),
                rng.range(-20.0, 20.0),
                rng.range(-40.0, 200.0),
            )
        }
    }

    fn random_query_pos(rng: &mut ModelRng, model: &TerrainModel) -> Vec3 {
        if rng.chance(10) {
            return Vec3::new(
                [f32::NAN, f32::INFINITY, f32::NEG_INFINITY][rng.below(3)],
                0.0,
                rng.range(-10.0, 100.0),
            );
        }
        if rng.chance(45) && !model.chunks.is_empty() {
            // Bias towards covered ground: a point inside a registered
            // chunk, sometimes on an exact sample row / chunk edge.
            let ids = model.sorted_ids();
            let chunk = &model.chunks[&ids[rng.below(ids.len())]];
            let extent = chunk.extent();
            let (lx, lz) = if rng.chance(30) {
                (
                    rng.below(chunk.resolution.min(4)) as f32 * chunk.cell_size,
                    extent,
                )
            } else {
                (rng.range(0.0, extent), rng.range(0.0, extent))
            };
            return Vec3::new(chunk.origin.x + lx, 0.0, chunk.origin.z + lz);
        }
        Vec3::new(
            rng.range(-40.0, 200.0),
            rng.range(-100.0, 100.0),
            rng.range(-40.0, 200.0),
        )
    }

    fn approx_relative(actual: f32, expected: f32) {
        let scale = actual.abs().max(expected.abs()).max(1.0);
        assert!(
            (actual - expected).abs() <= scale * 1.0e-5,
            "{actual} != {expected} (relative comparison)"
        );
    }

    #[derive(Default)]
    struct ModelCounts {
        queries: usize,
        height_some: usize,
        height_none: usize,
        lod_checks: usize,
        normal_some: usize,
        normal_none: usize,
        overlaps: usize,
        hostile_queries: usize,
        unregisters: usize,
        reregistrations: usize,
        removed_queries: usize,
    }

    /// Accounting invariants that hold at every step: the charged bytes are
    /// exactly the saturating sum over resident chunks (no underflow, no
    /// double count), never exceed the budget, and the resident set reported
    /// by the streamer matches both the model and the manager's own snapshot.
    fn check_accounting(s: &TerrainStreamer, model: &TerrainModel) {
        let charged = model
            .resident
            .iter()
            .fold(0usize, |total, id| total.saturating_add(model.memory[id]));
        assert_eq!(s.manager.budget.current_memory_bytes, charged);
        assert_eq!(
            s.manager.total_chunks(),
            model.chunks.len(),
            "registered chunk count"
        );
        assert!(s.manager.budget.current_memory_bytes <= s.manager.budget.max_memory_bytes);

        let stats = s.manager.stats();
        assert_eq!(stats.resident_chunks, model.resident.len());
        assert_eq!(stats.resident_bytes, charged);

        let ids = s.resident_chunk_ids();
        let unique: HashSet<SectorId> = ids.iter().copied().collect();
        assert_eq!(unique.len(), ids.len(), "resident ids must not repeat");
        assert_eq!(unique, model.resident);

        for (id, &memory) in &model.memory {
            assert_eq!(
                s.manager.get_chunk(*id).expect("registered").memory_size_bytes,
                memory
            );
        }

        // LOD selection is the model's distance ladder, not a fixed tier:
        // resident chunks carry their selected LOD, everything else none.
        for id in model.chunks.keys() {
            let expected = if model.resident.contains(id) {
                model_lod(model.distance_to(*id, model.camera))
            } else {
                None
            };
            assert_eq!(s.lod_of(*id), expected, "lod of {id:?}");
        }
    }

    fn check_query(
        s: &TerrainStreamer,
        model: &TerrainModel,
        rng: &mut ModelRng,
        counts: &mut ModelCounts,
    ) {
        let pos = random_query_pos(rng, model);
        counts.queries += 1;
        if model.covering_count(pos) >= 2 {
            counts.overlaps += 1;
        }
        if !pos.x.is_finite() || !pos.z.is_finite() {
            counts.hostile_queries += 1;
        }

        // Full-resolution height query against the reference model.
        let actual = s.height_at(pos);
        let expected = model.height_at(pos, true);
        match (actual, expected) {
            (Some(actual), Some(expected)) => {
                assert!(actual.is_finite(), "height_at leaked {actual} at {pos:?}");
                approx_relative(actual, expected);
                counts.height_some += 1;
            }
            (None, None) => counts.height_none += 1,
            (actual, expected) => {
                panic!("height_at({pos:?}) = {actual:?}, model says {expected:?}")
            }
        }

        // The lowest SectorId covering the point must answer whenever it can.
        if let Some(authority) = model.authority(pos, true) {
            if let Some(height) = model.chunks[&authority].height_at(pos) {
                assert_eq!(
                    s.height_at(pos),
                    Some(height),
                    "overlap at {pos:?} must resolve to {authority:?}"
                );
            }
        }

        // Registered-only query (the normal stencil's source) ignores
        // residency but resolves overlaps the same way.
        match (s.height_at_registered(pos), model.height_at(pos, false)) {
            (Some(actual), Some(expected)) => {
                assert!(actual.is_finite());
                approx_relative(actual, expected);
            }
            (None, None) => {}
            (actual, expected) => panic!(
                "height_at_registered({pos:?}) = {actual:?}, model says {expected:?}"
            ),
        }

        // LOD queries: never non-finite, in range, High delegates to the
        // full-resolution answer, and both compose from the lowest id that
        // can answer.
        let lod =
            [ChunkLod::High, ChunkLod::Medium, ChunkLod::Low, ChunkLod::Impostor][rng.below(4)];
        let lod_height = s.height_at_lod(pos, lod);
        if let Some(height) = lod_height {
            assert!(
                height.is_finite(),
                "height_at_lod leaked {height} at {pos:?}"
            );
            if let Some((lo, hi)) = model.finite_height_range(pos) {
                let span = hi - lo;
                let epsilon = if span.is_finite() {
                    span.abs() * 1.0e-4 + 1.0e-3
                } else {
                    f32::INFINITY
                };
                assert!(
                    height >= lo - epsilon && height <= hi + epsilon,
                    "height_at_lod {height} outside covered range [{lo}, {hi}] at {pos:?}"
                );
            }
        }
        assert_eq!(
            s.height_at_lod(pos, ChunkLod::High),
            s.height_at(pos),
            "High LOD must delegate to the full-resolution query"
        );

        let mut covering: Vec<SectorId> = model
            .chunks
            .keys()
            .copied()
            .filter(|id| model.resident.contains(id) && model.chunks[id].contains_xz(pos))
            .collect();
        covering.sort_unstable();
        let expected_lod = covering
            .iter()
            .find_map(|id| s.terrain_chunk(*id)?.height_at_lod(pos, lod));
        assert_eq!(lod_height, expected_lod, "lod {lod:?} at {pos:?}");
        let expected_current = covering.iter().find_map(|id| {
            let lod = s.lod_of(*id)?;
            s.terrain_chunk(*id)?.height_at_lod(pos, lod)
        });
        assert_eq!(
            s.height_at_current_lod(pos),
            expected_current,
            "current lod at {pos:?}"
        );
        counts.lod_checks += 1;

        // Normal: present exactly when the lowest-id covering chunk is
        // resident and can answer; always finite and normalized.
        let expected_normal = model
            .authority(pos, false)
            .filter(|id| model.resident.contains(id))
            .filter(|id| model.chunks[id].height_at(pos).is_some());
        match (s.normal_at(pos), expected_normal) {
            (Some(normal), Some(_)) => {
                assert!(
                    normal.x.is_finite() && normal.y.is_finite() && normal.z.is_finite(),
                    "normal_at leaked {normal:?} at {pos:?}"
                );
                let length =
                    (normal.x * normal.x + normal.y * normal.y + normal.z * normal.z).sqrt();
                approx_relative(length, 1.0);
                assert!(normal.y > 0.0);
                counts.normal_some += 1;
            }
            (None, None) => counts.normal_none += 1,
            (normal, expected) => panic!(
                "normal_at({pos:?}) = {normal:?}, model expects authority {expected:?}"
            ),
        }
    }

    /// terrain-fuzz: 400 deterministic steps of register / unload / camera
    /// move / height write / coverage flip against the reference model, with
    /// a query checked after every step.
    ///
    /// The budget is unlimited and the load limit is larger than the sector
    /// pool, so residency is exactly the desired set: one update must load
    /// every in-radius chunk and unload the rest. A separate test covers
    /// tight-budget eviction, where the exact resident set is an eviction
    /// policy decision but the accounting invariants still hold.
    #[test]
    fn terrain_streamer_matches_reference_model() {
        const STEPS: usize = 400;

        let mut rng = ModelRng::new(0x7E44_A1B2_C3D4_E5F6);
        let sectors = sector_ids();
        let mut s = model_streamer();
        let mut model = TerrainModel::new();
        let mut counts = ModelCounts::default();
        let mut frame = 0u64;

        for _ in 0..STEPS {
            match rng.below(100) {
                0..=17 => {
                    let id = sectors[rng.below(sectors.len())];
                    let chunk = random_terrain_chunk(&mut rng, id);
                    let reference = model_chunk_of(&chunk);
                    s.register_chunk(chunk);
                    model.register(id, reference);
                }
                18..=27 if !model.chunks.is_empty() => {
                    let ids = model.sorted_ids();
                    let id = ids[rng.below(ids.len())];
                    s.manager.unload_chunk(id);
                    model.resident.remove(&id);
                }
                18..=27 => {}
                28..=47 => {
                    let camera = random_camera(&mut rng);
                    s.update(camera, Vec3::ZERO, frame);
                    frame += 1;
                    let camera = model.sanitize_camera(camera);
                    model.resident = model.desired(camera);
                }
                48..=62 => {
                    if !model.chunks.is_empty() {
                        let ids = model.sorted_ids();
                        let id = ids[rng.below(ids.len())];
                        let len = model.chunks[&id].heights.len();
                        let index = rng.below(len);
                        let value = hostile_value(&mut rng);
                        s.chunks.get_mut(&id).expect("registered").heights[index] = value;
                        model.chunks.get_mut(&id).expect("registered").heights[index] = value;
                    }
                }
                63..=72 if !model.chunks.is_empty() => {
                    let ids = model.sorted_ids();
                    let id = ids[rng.below(ids.len())];
                    let hostile = model.chunks[&id]
                        .heights
                        .iter()
                        .any(|height| !height.is_finite());
                    let len = model.chunks[&id].heights.len();
                    let values: Vec<f32> = (0..len)
                        .map(|_| {
                            if hostile {
                                rng.range(-50.0, 50.0)
                            } else {
                                hostile_value(&mut rng)
                            }
                        })
                        .collect();
                    write_heights(
                        &mut s.chunks.get_mut(&id).expect("registered").heights,
                        &values,
                    );
                    write_heights(
                        &mut model.chunks.get_mut(&id).expect("registered").heights,
                        &values,
                    );
                }
                63..=72 => {}
                73..=82 if !model.chunks.is_empty() => {
                    let ids = model.sorted_ids();
                    let id = ids[rng.below(ids.len())];

                    // A point only this chunk covers, found before removal:
                    // afterwards no chunk can answer there, so any hit would
                    // prove the removed chunk is still live.
                    let mut probe = None;
                    {
                        let chunk = &model.chunks[&id];
                        let extent = chunk.extent();
                        for fx in [0.1f32, 0.5, 0.9] {
                            for fz in [0.1f32, 0.5, 0.9] {
                                let pos = Vec3::new(
                                    chunk.origin.x + extent * fx,
                                    0.0,
                                    chunk.origin.z + extent * fz,
                                );
                                if model.covering_count(pos) == 1 {
                                    probe = Some(pos);
                                }
                            }
                        }
                    }

                    assert!(s.unregister_chunk(id).is_some(), "registered {id:?}");
                    assert!(model.unregister(id), "model knew {id:?}");
                    counts.unregisters += 1;

                    // Double unregister is a typed no-op: nothing is released
                    // or requested a second time.
                    let requests = s.manager.pending_requests();
                    let bytes = s.manager.budget.current_memory_bytes;
                    assert!(s.unregister_chunk(id).is_none());
                    assert_eq!(s.manager.pending_requests(), requests);
                    assert_eq!(s.manager.budget.current_memory_bytes, bytes);
                    assert!(s.terrain_chunk(id).is_none());
                    assert!(!s.is_resident(id));
                    assert_eq!(s.lod_of(id), None);

                    if let Some(probe) = probe {
                        assert_eq!(s.height_at(probe), None, "removed chunk answers");
                        assert_eq!(s.normal_at(probe), None, "removed chunk answers");
                        assert_eq!(s.height_at_current_lod(probe), None);
                        counts.removed_queries += 1;
                    }

                    // Re-registering the same sector must work from scratch.
                    if rng.chance(50) {
                        let chunk = random_terrain_chunk(&mut rng, id);
                        let reference = model_chunk_of(&chunk);
                        s.register_chunk(chunk);
                        model.register(id, reference);
                        counts.reregistrations += 1;
                    }
                }
                73..=82 => {}
                _ => {}
            }

            check_accounting(&s, &model);
            check_query(&s, &model, &mut rng, &mut counts);
        }

        assert_eq!(counts.queries, STEPS);
        assert!(counts.height_some > 0, "no covered query was answered");
        assert!(counts.height_none > 0, "no uncovered query was exercised");
        assert!(counts.lod_checks > 0);
        assert!(counts.normal_some > 0, "no normal was produced");
        assert!(counts.normal_none > 0, "no normal was suppressed");
        assert!(
            counts.overlaps > 0,
            "the sequence must exercise overlapping sector registration"
        );
        assert!(
            counts.hostile_queries > 0,
            "the sequence must exercise hostile query positions"
        );
        assert!(
            counts.unregisters > 0,
            "the sequence must exercise true chunk removal"
        );
        assert!(
            counts.reregistrations > 0,
            "a removed sector must be registered again"
        );
        assert!(
            counts.removed_queries > 0,
            "a removed chunk must be queried after removal"
        );
        println!(
            "terrain model check: {} steps, {} queries ({} answered / {} none), {} LOD, {} normals ({} present / {} suppressed), {} overlapping, {} hostile, {} unregistered ({} re-registered, {} removed-only queries)",
            STEPS,
            counts.queries,
            counts.height_some,
            counts.height_none,
            counts.lod_checks,
            counts.normal_some + counts.normal_none,
            counts.normal_some,
            counts.normal_none,
            counts.overlaps,
            counts.hostile_queries,
            counts.unregisters,
            counts.reregistrations,
            counts.removed_queries,
        );
    }

    /// terrain-fuzz: under a tight memory budget the exact resident set is an
    /// eviction-policy decision, but these invariants must hold after every
    /// operation: residency is a subset of the desired set, the charged bytes
    /// equal the saturating sum over resident chunks (so the accounting can
    /// never underflow or double count), it never exceeds the budget, and when
    /// the budget fits every desired chunk none may be left out.
    #[test]
    fn terrain_streamer_eviction_keeps_accounting_truthful() {
        const STEPS: usize = 300;

        let sectors = sector_ids();
        let probe = TerrainChunk::flat(sectors[0], 100.0, 5, 1.0);
        let chunk_bytes = probe.memory_size_bytes();
        let config = StreamingConfig {
            sector_size: 100.0,
            high_lod_radius: HIGH_LOD_RADIUS,
            medium_lod_radius: MEDIUM_LOD_RADIUS,
            low_lod_radius: LOW_LOD_RADIUS,
            max_streaming_radius: MAX_STREAMING_RADIUS,
            velocity_anticipation_seconds: 0.0,
        };
        let budget = StreamingBudget {
            max_memory_bytes: chunk_bytes * 2 + chunk_bytes / 2,
            current_memory_bytes: 0,
            max_loading_per_frame: 64,
        };
        let mut s = TerrainStreamer::new(config, budget);
        let mut rng = ModelRng::new(0x0B0B_5EED_1234_5678);
        let mut registered: HashMap<SectorId, usize> = HashMap::new();
        let mut camera = Vec3::ZERO;
        let mut frame = 0u64;

        for _ in 0..STEPS {
            let mut updated = false;
            match rng.below(100) {
                0..=19 => {
                    let id = sectors[rng.below(sectors.len())];
                    let chunk = random_terrain_chunk(&mut rng, id);
                    registered.insert(id, chunk.memory_size_bytes());
                    s.register_chunk(chunk);
                }
                20..=29 => {
                    if !registered.is_empty() {
                        let ids = sorted_registered_ids(&registered);
                        let id = ids[rng.below(ids.len())];
                        s.manager.unload_chunk(id);
                    }
                }
                30..=69 => {
                    camera = random_finite_camera(&mut rng);
                    s.update(camera, Vec3::ZERO, frame);
                    frame += 1;
                    updated = true;
                }
                70..=79 if !registered.is_empty() => {
                    let ids = sorted_registered_ids(&registered);
                    let id = ids[rng.below(ids.len())];
                    let chunk = s.chunks.get_mut(&id).expect("registered");
                    let index = rng.below(chunk.heights.len());
                    chunk.heights[index] = hostile_value(&mut rng);
                }
                70..=79 => {}
                _ => {}
            }

            assert_eq!(s.manager.total_chunks(), registered.len());
            let resident: HashSet<SectorId> = s.resident_chunk_ids().into_iter().collect();
            let charged = resident
                .iter()
                .fold(0usize, |total, id| total.saturating_add(registered[id]));
            assert_eq!(
                s.manager.budget.current_memory_bytes,
                charged,
                "the budget must equal the resident charge after every operation"
            );
            assert!(s.manager.budget.current_memory_bytes <= s.manager.budget.max_memory_bytes);
            let stats = s.manager.stats();
            assert_eq!(stats.resident_chunks, resident.len());
            assert_eq!(stats.resident_bytes, charged);

            let desired: HashSet<SectorId> = registered
                .keys()
                .copied()
                .filter(|id| s.manager.select_lod(*id, camera).is_some())
                .collect();
            assert!(
                resident.is_subset(&desired),
                "resident chunk outside the desired set: {:?}",
                resident.difference(&desired).collect::<Vec<_>>()
            );
            // A resident chunk carries the tier its distance selects; an
            // unloaded one carries none, whatever the camera wants.
            for id in registered.keys() {
                let expected = if resident.contains(id) {
                    s.manager.select_lod(*id, camera)
                } else {
                    None
                };
                assert_eq!(s.lod_of(*id), expected, "lod of {id:?}");
            }
            if updated {
                let desired_bytes = desired
                    .iter()
                    .fold(0usize, |total, id| total.saturating_add(registered[id]));
                if desired_bytes <= s.manager.budget.max_memory_bytes {
                    assert_eq!(
                        resident, desired,
                        "the budget fits every desired chunk, so none may be left out"
                    );
                }
            }

            let pos = Vec3::new(
                rng.range(-40.0, 200.0),
                rng.range(-100.0, 100.0),
                rng.range(-40.0, 200.0),
            );
            if let Some(height) = s.height_at(pos) {
                assert!(height.is_finite());
            }
            if let Some(height) = s.height_at_current_lod(pos) {
                assert!(height.is_finite());
            }
            if let Some(normal) = s.normal_at(pos) {
                assert!(normal.x.is_finite() && normal.y.is_finite() && normal.z.is_finite());
            }
        }

        let stats = s.manager.stats();
        assert!(stats.loads > 0, "the sequence must load chunks");
        assert!(stats.unloads > 0, "the sequence must unload chunks");
        assert!(
            stats.evictions > 0,
            "the sequence must force budget evictions"
        );
        println!(
            "terrain eviction check: loads={} unloads={} evictions={} resident_bytes={} budget={}",
            stats.loads,
            stats.unloads,
            stats.evictions,
            stats.resident_bytes,
            s.manager.budget.max_memory_bytes,
        );
    }

    /// terrain-fuzz: random public-field mutations (resolution, cell size,
    /// origin, heights) must never panic, and must never leak a non-finite
    /// height or normal. These are the hostile-construction paths the audit
    /// fixed; this drives them randomly instead of one case at a time.
    #[test]
    fn terrain_chunk_hostile_field_mutations_never_panic() {
        let mut rng = ModelRng::new(0xDEAD_BEEF_0BAD_F00D);
        let resolutions = [0usize, 1, 2, 3, 9, 1000, usize::MAX];
        let cell_sizes = [
            f32::NAN,
            f32::INFINITY,
            f32::NEG_INFINITY,
            -5.0,
            -0.0,
            0.0,
            1.0e-30,
            7.5,
            1.0e30,
        ];
        let origins = [
            Vec3::ZERO,
            Vec3::new(f32::NAN, 0.0, 0.0),
            Vec3::new(f32::INFINITY, f32::NEG_INFINITY, 1.0e38),
            Vec3::new(-1.0e38, f32::NAN, 3.0),
        ];

        for _ in 0..300 {
            let resolution = resolutions[rng.below(resolutions.len())];
            let cell_size = cell_sizes[rng.below(cell_sizes.len())];
            let origin = origins[rng.below(origins.len())];
            let height_count = rng.below(20);
            let heights: Vec<f32> = (0..height_count).map(|_| hostile_value(&mut rng)).collect();
            let chunk = TerrainChunk {
                id: SectorId::new(rng.next_u32() as i32, rng.next_u32() as i32),
                origin,
                resolution,
                cell_size,
                heights,
            };
            let pos = Vec3::new(
                if rng.chance(15) {
                    f32::NAN
                } else {
                    rng.range(-1.0e30, 1.0e30)
                },
                if rng.chance(15) {
                    f32::INFINITY
                } else {
                    rng.range(-1.0e30, 1.0e30)
                },
                if rng.chance(15) {
                    f32::NEG_INFINITY
                } else {
                    rng.range(-1.0e30, 1.0e30)
                },
            );

            let _ = chunk.extent();
            for lod in [
                ChunkLod::High,
                ChunkLod::Medium,
                ChunkLod::Low,
                ChunkLod::Impostor,
            ] {
                assert!(chunk.lod_stride(lod) >= 1);
                if let Some(height) = chunk.height_at_lod(pos, lod) {
                    assert!(height.is_finite(), "LOD height leaked {height}");
                }
            }
            let _ = chunk.sample(usize::MAX, usize::MAX);
            let _ = chunk.height_at_local(1.0e30, -1.0e30);
            if let Some(height) = chunk.height_at(pos) {
                assert!(height.is_finite(), "height_at leaked {height}");
            }
            if let Some(normal) = chunk.normal_at(pos) {
                assert!(
                    normal.x.is_finite() && normal.y.is_finite() && normal.z.is_finite(),
                    "normal leaked {normal:?}"
                );
            }
            let bounds = chunk.bounds();
            for value in [
                bounds.min.x,
                bounds.min.y,
                bounds.min.z,
                bounds.max.x,
                bounds.max.y,
                bounds.max.z,
            ] {
                assert!(
                    value.is_finite(),
                    "bounds leaked a non-finite component: {bounds:?}"
                );
            }
        }
    }
}
