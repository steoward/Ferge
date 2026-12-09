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
        assert!(cell_size > 0.0, "terrain cell size must be positive");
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
        (self.resolution - 1) as f32 * self.cell_size
    }

    /// Raw sample lookup, clamped to the grid.
    pub fn sample(&self, ix: usize, iz: usize) -> f32 {
        let ix = ix.min(self.resolution - 1);
        let iz = iz.min(self.resolution - 1);
        self.heights[iz * self.resolution + ix]
    }

    /// Whether a world-space position falls inside the chunk's XZ footprint.
    pub fn contains_xz(&self, pos: Vec3) -> bool {
        let extent = self.extent();
        pos.x >= self.origin.x
            && pos.x <= self.origin.x + extent
            && pos.z >= self.origin.z
            && pos.z <= self.origin.z + extent
    }

    /// Bilinearly interpolated height at a local offset from `origin`.
    pub fn height_at_local(&self, local_x: f32, local_z: f32) -> f32 {
        let extent = self.extent();
        let x = local_x.clamp(0.0, extent);
        let z = local_z.clamp(0.0, extent);

        let last_cell = (self.resolution - 2) as f32;
        let gx = (x / self.cell_size).min(last_cell);
        let gz = (z / self.cell_size).min(last_cell);
        let ix = gx.floor() as usize;
        let iz = gz.floor() as usize;
        let fx = x / self.cell_size - ix as f32;
        let fz = z / self.cell_size - iz as f32;

        let h00 = self.sample(ix, iz);
        let h10 = self.sample(ix + 1, iz);
        let h01 = self.sample(ix, iz + 1);
        let h11 = self.sample(ix + 1, iz + 1);

        let near = h00 + (h10 - h00) * fx;
        let far = h01 + (h11 - h01) * fx;
        near + (far - near) * fz
    }

    /// Bilinearly interpolated height at a world-space position, or `None`
    /// when the position is outside the chunk.
    pub fn height_at(&self, world_pos: Vec3) -> Option<f32> {
        if !self.contains_xz(world_pos) {
            return None;
        }
        Some(self.height_at_local(
            world_pos.x - self.origin.x,
            world_pos.z - self.origin.z,
        ))
    }

    /// Surface normal at a world-space position from central differences
    /// (one-sided at the chunk border).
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

        Some(Vec3::new(-dx, 1.0, -dz).normalize())
    }

    /// World-space bounds of the chunk, including its height range.
    pub fn bounds(&self) -> AABB {
        let mut min_y = f32::INFINITY;
        let mut max_y = f32::NEG_INFINITY;
        for &h in &self.heights {
            min_y = min_y.min(h);
            max_y = max_y.max(h);
        }
        let extent = self.extent();
        AABB::new(
            Vec3::new(self.origin.x, min_y, self.origin.z),
            Vec3::new(self.origin.x + extent, max_y, self.origin.z + extent),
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
        stride.clamp(1, self.resolution - 1)
    }

    /// Height query evaluated on the decimated grid for `lod`.
    pub fn height_at_lod(&self, world_pos: Vec3, lod: ChunkLod) -> Option<f32> {
        if !self.contains_xz(world_pos) {
            return None;
        }
        let stride = self.lod_stride(lod);
        if stride == 1 {
            return self.height_at(world_pos);
        }

        let step = self.cell_size * stride as f32;
        let max_sample = (self.resolution - 1) / stride;
        let extent = self.extent();
        let x = (world_pos.x - self.origin.x).clamp(0.0, extent);
        let z = (world_pos.z - self.origin.z).clamp(0.0, extent);
        let gx = (x / step).min(max_sample as f32);
        let gz = (z / step).min(max_sample as f32);
        let ix = gx.floor() as usize;
        let iz = gz.floor() as usize;
        let fx = gx - ix as f32;
        let fz = gz - iz as f32;

        let ix0 = ix * stride;
        let iz0 = iz * stride;
        let ix1 = ((ix + 1) * stride).min(self.resolution - 1);
        let iz1 = ((iz + 1) * stride).min(self.resolution - 1);

        let h00 = self.sample(ix0, iz0);
        let h10 = self.sample(ix1, iz0);
        let h01 = self.sample(ix0, iz1);
        let h11 = self.sample(ix1, iz1);

        let near = h00 + (h10 - h00) * fx;
        let far = h01 + (h11 - h01) * fx;
        Some(near + (far - near) * fz)
    }
}

/// Streams terrain chunks through the engine's [`StreamingManager`].
///
/// Each registered terrain chunk gets a matching [`WorldChunk`] carrying the
/// heightfield's bounds and memory footprint, so distance LOD selection,
/// per-frame load budgets and memory-budget eviction all apply unchanged.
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
    pub fn height_at(&self, world_pos: Vec3) -> Option<f32> {
        self.chunks.values().find_map(|chunk| {
            let height = chunk.height_at(world_pos)?;
            self.is_resident(chunk.id).then_some(height)
        })
    }

    /// Surface normal query across resident terrain chunks.
    pub fn normal_at(&self, world_pos: Vec3) -> Option<Vec3> {
        self.chunks.values().find_map(|chunk| {
            let normal = chunk.normal_at(world_pos)?;
            self.is_resident(chunk.id).then_some(normal)
        })
    }

    /// LOD-aware height query across resident terrain chunks.
    pub fn height_at_lod(&self, world_pos: Vec3, lod: ChunkLod) -> Option<f32> {
        self.chunks.values().find_map(|chunk| {
            let height = chunk.height_at_lod(world_pos, lod)?;
            self.is_resident(chunk.id).then_some(height)
        })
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

    fn approx(a: f32, b: f32) {
        assert!((a - b).abs() < 1.0e-4, "{a} != {b}");
    }

    fn streamer() -> TerrainStreamer {
        let config = StreamingConfig {
            sector_size: 200.0,
            high_lod_radius: 150.0,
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
}
