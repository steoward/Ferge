use std::collections::{HashMap, HashSet, VecDeque};
use ow_math::Vec3;
use ow_physics::AABB;

/// Unique coordinate for a spatial world sector on the XZ ground plane.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct SectorId {
    pub x: i32,
    pub z: i32,
}

impl SectorId {
    pub fn new(x: i32, z: i32) -> Self {
        Self { x, z }
    }

    /// Converts world coordinates to a sector ID given the grid sector size.
    pub fn from_world_pos(pos: Vec3, sector_size: f32) -> Self {
        let x = (pos.x / sector_size).floor() as i32;
        let z = (pos.z / sector_size).floor() as i32;
        Self { x, z }
    }

    /// Computes the center position of this sector in world coordinates.
    pub fn to_world_center(&self, sector_size: f32) -> Vec3 {
        Vec3::new(
            (self.x as f32 + 0.5) * sector_size,
            0.0,
            (self.z as f32 + 0.5) * sector_size,
        )
    }

    /// Computes the bounding box of this sector.
    pub fn to_bounds(&self, sector_size: f32, min_y: f32, max_y: f32) -> AABB {
        let min_x = self.x as f32 * sector_size;
        let min_z = self.z as f32 * sector_size;
        AABB::new(
            Vec3::new(min_x, min_y, min_z),
            Vec3::new(min_x + sector_size, max_y, min_z + sector_size),
        )
    }
}

/// Level of Detail for streamed world chunks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ChunkLod {
    /// Highest geometry detail, full physics collision, dense props and entities.
    High = 0,
    /// Medium geometry detail, simplified collision, key structures only.
    Medium = 1,
    /// Low geometry detail (distant SLOD), no collision bodies.
    Low = 2,
    /// Distant horizon billboard / impostor representation.
    Impostor = 3,
}

/// Lifecycle state of a streamed world chunk.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ChunkState {
    Unloaded,
    Queued,
    Loading,
    Loaded,
    Active,
    Unloading,
}

/// Represents a partitioned chunk of the open world.
#[derive(Debug, Clone)]
pub struct WorldChunk {
    pub id: SectorId,
    pub bounds: AABB,
    pub current_lod: ChunkLod,
    pub target_lod: ChunkLod,
    pub state: ChunkState,
    pub memory_size_bytes: usize,
    pub last_accessed_frame: u64,
    pub entities: Vec<u64>,
    pub mesh_ids: Vec<u32>,
    pub collision_body_ids: Vec<u32>,
}

impl WorldChunk {
    pub fn new(id: SectorId, sector_size: f32, min_y: f32, max_y: f32, estimated_memory: usize) -> Self {
        let bounds = id.to_bounds(sector_size, min_y, max_y);
        Self {
            id,
            bounds,
            current_lod: ChunkLod::Impostor,
            target_lod: ChunkLod::Impostor,
            state: ChunkState::Unloaded,
            memory_size_bytes: estimated_memory,
            last_accessed_frame: 0,
            entities: Vec::new(),
            mesh_ids: Vec::new(),
            collision_body_ids: Vec::new(),
        }
    }

    pub fn is_resident(&self) -> bool {
        matches!(self.state, ChunkState::Loaded | ChunkState::Active)
    }
}

/// Memory and concurrency limits for the streaming subsystem.
#[derive(Debug, Clone)]
pub struct StreamingBudget {
    /// Maximum allowed memory footprint for loaded chunks in bytes.
    pub max_memory_bytes: usize,
    /// Current memory used by resident chunks in bytes.
    pub current_memory_bytes: usize,
    /// Maximum number of chunks allowed to transition into loading state per frame.
    pub max_loading_per_frame: usize,
}

impl Default for StreamingBudget {
    fn default() -> Self {
        Self {
            max_memory_bytes: 512 * 1024 * 1024, // 512 MB default budget
            current_memory_bytes: 0,
            max_loading_per_frame: 4,
        }
    }
}

/// Configuration parameters for distance tiers and predictive streaming.
#[derive(Debug, Clone)]
pub struct StreamingConfig {
    pub sector_size: f32,
    pub high_lod_radius: f32,
    pub medium_lod_radius: f32,
    pub low_lod_radius: f32,
    pub max_streaming_radius: f32,
    pub velocity_anticipation_seconds: f32,
}

impl Default for StreamingConfig {
    fn default() -> Self {
        Self {
            sector_size: 200.0,
            high_lod_radius: 250.0,
            medium_lod_radius: 500.0,
            low_lod_radius: 1000.0,
            max_streaming_radius: 1400.0,
            velocity_anticipation_seconds: 3.0,
        }
    }
}

/// Open world streaming manager inspired by RAGE's spatial grid and predictive cache.
pub struct StreamingManager {
    pub config: StreamingConfig,
    pub budget: StreamingBudget,
    chunks: HashMap<SectorId, WorldChunk>,
    active_sectors: HashSet<SectorId>,
    load_queue: VecDeque<SectorId>,
    current_frame: u64,
    /// Sectors requested by the latest update, used to cancel stale loads.
    desired_sectors: HashSet<SectorId>,
    /// Camera position from the latest update. Eviction protects the chunk
    /// containing it and orders the rest by distance to it, so the chunk the
    /// player is actually looking from is never evicted in favour of a
    /// predicted one.
    last_camera_point: Vec3,
    /// Predicted focus from the latest update. Eviction protects its chunk
    /// too, but only after the camera chunk.
    last_focus_point: Vec3,
}

/// Clamps `value` into the range spanned by `a` and `b`, in either order.
///
/// `f32::clamp` panics when `min > max` (inverted chunk bounds, negative sector
/// size) and for NaN bounds; neither can happen here because the endpoints are
/// ordered first and a NaN range is treated as degenerate.
fn clamp_ordered(value: f32, a: f32, b: f32) -> f32 {
    let lo = a.min(b);
    let hi = a.max(b);
    if lo.is_nan() || hi.is_nan() {
        value
    } else {
        value.clamp(lo, hi)
    }
}

/// Shortest distance from `point` to an AABB (zero when inside).
fn distance_to_bounds(bounds: &AABB, point: Vec3) -> f32 {
    let closest = Vec3::new(
        clamp_ordered(point.x, bounds.min.x, bounds.max.x),
        clamp_ordered(point.y, bounds.min.y, bounds.max.y),
        clamp_ordered(point.z, bounds.min.z, bounds.max.z),
    );
    (point - closest).length()
}

/// Whether `point` lies inside the XZ footprint of `bounds`.
///
/// Sector ids are columns on the XZ plane, so vertical position must not decide
/// which chunk "contains" the camera: a flying camera still stands over its
/// sector and that chunk must stay protected from eviction.
fn bounds_contain_xz(bounds: &AABB, point: Vec3) -> bool {
    point.x >= bounds.min.x.min(bounds.max.x)
        && point.x <= bounds.min.x.max(bounds.max.x)
        && point.z >= bounds.min.z.min(bounds.max.z)
        && point.z <= bounds.min.z.max(bounds.max.z)
}

/// `value` when finite, `fallback` otherwise.
fn finite_or(value: f32, fallback: f32) -> f32 {
    if value.is_finite() {
        value
    } else {
        fallback
    }
}

impl StreamingManager {
    pub fn new(config: StreamingConfig, budget: StreamingBudget) -> Self {
        Self {
            config,
            budget,
            chunks: HashMap::new(),
            active_sectors: HashSet::new(),
            load_queue: VecDeque::new(),
            current_frame: 0,
            desired_sectors: HashSet::new(),
            last_camera_point: Vec3::ZERO,
            last_focus_point: Vec3::ZERO,
        }
    }

    /// Registers a chunk definition into the world grid.
    ///
    /// Replacing a resident chunk releases its memory accounting first, so
    /// hot-reloading cannot leak or double-count budget bytes. Residency is
    /// owned by the manager: a definition whose public fields claim it is
    /// already loaded is reset to `Unloaded`, because storing it as resident
    /// would neither charge the budget nor make it evictable (and a later
    /// unload would subtract its size from other chunks' accounting).
    pub fn register_chunk(&mut self, mut chunk: WorldChunk) {
        if self.chunks.contains_key(&chunk.id) {
            self.unload_chunk(chunk.id);
        }
        chunk.state = ChunkState::Unloaded;
        chunk.current_lod = ChunkLod::Impostor;
        self.chunks.insert(chunk.id, chunk);
    }

    pub fn get_chunk(&self, id: SectorId) -> Option<&WorldChunk> {
        self.chunks.get(&id)
    }

    pub fn get_chunk_mut(&mut self, id: SectorId) -> Option<&mut WorldChunk> {
        self.chunks.get_mut(&id)
    }

    pub fn total_chunks(&self) -> usize {
        self.chunks.len()
    }

    pub fn active_chunk_count(&self) -> usize {
        self.active_sectors.len()
    }

    /// Anticipates future player position based on current velocity (RAGE predictive streaming).
    pub fn predict_focus_point(&self, camera_pos: Vec3, velocity: Vec3) -> Vec3 {
        // Non-finite velocity or anticipation must not poison the focus point:
        // an infinite focus would silently disable eviction protection.
        let velocity = Vec3::new(
            finite_or(velocity.x, 0.0),
            finite_or(velocity.y, 0.0),
            finite_or(velocity.z, 0.0),
        );
        let anticipation = finite_or(self.config.velocity_anticipation_seconds, 0.0);
        camera_pos + velocity * anticipation
    }

    /// Determines the desired LOD tier for a given distance from the focus point.
    pub fn determine_lod(&self, distance: f32) -> Option<ChunkLod> {
        if distance <= self.config.high_lod_radius {
            Some(ChunkLod::High)
        } else if distance <= self.config.medium_lod_radius {
            Some(ChunkLod::Medium)
        } else if distance <= self.config.low_lod_radius {
            Some(ChunkLod::Low)
        } else if distance <= self.config.max_streaming_radius {
            Some(ChunkLod::Impostor)
        } else {
            None
        }
    }

    /// Updates the streaming state machine based on the camera position and velocity.
    pub fn update(&mut self, camera_pos: Vec3, velocity: Vec3, frame: u64) {
        self.reconcile_accounting();
        self.current_frame = frame;
        // A non-finite camera component would poison every distance, empty the
        // desired set and unload the whole world for a frame (recovery is then
        // throttled by the load budget). Keep the last finite value instead.
        let camera_pos = Vec3::new(
            finite_or(camera_pos.x, self.last_camera_point.x),
            finite_or(camera_pos.y, self.last_camera_point.y),
            finite_or(camera_pos.z, self.last_camera_point.z),
        );
        self.last_camera_point = camera_pos;
        let focus_point = self.predict_focus_point(camera_pos, velocity);
        self.last_focus_point = focus_point;

        let mut desired_sectors: HashMap<SectorId, (ChunkLod, f32)> = HashMap::new();

        // Evaluate all registered chunks against their actual bounds, so a
        // chunk containing the camera is desired even when its centre is far
        // outside the streaming radius.
        for (&id, chunk) in &self.chunks {
            let dist_camera = distance_to_bounds(&chunk.bounds, camera_pos);
            let dist_focus = distance_to_bounds(&chunk.bounds, focus_point);
            let effective_dist = dist_camera.min(dist_focus);

            if let Some(target_lod) = self.determine_lod(effective_dist) {
                desired_sectors.insert(id, (target_lod, effective_dist));
            }
        }

        self.desired_sectors = desired_sectors.keys().copied().collect();

        // Process newly requested or LOD-changed chunks
        let mut sorted_requests: Vec<(SectorId, ChunkLod, f32)> = desired_sectors
            .iter()
            .map(|(&id, &(lod, dist))| (id, lod, dist))
            .collect();

        // Sort by distance ascending so closer chunks load first. Equal
        // distances break on the sector id: the requests come from a
        // `HashMap`, so without the tiebreak the load order would change from
        // one manager instance to the next.
        sorted_requests.sort_by(|a, b| {
            a.2.partial_cmp(&b.2)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then(a.0.cmp(&b.0))
        });

        for (id, target_lod, _) in sorted_requests {
            if let Some(chunk) = self.chunks.get_mut(&id) {
                chunk.target_lod = target_lod;
                chunk.last_accessed_frame = frame;

                match chunk.state {
                    ChunkState::Unloaded => {
                        chunk.state = ChunkState::Queued;
                        self.load_queue.push_back(id);
                    }
                    ChunkState::Loaded => {
                        chunk.state = ChunkState::Active;
                        chunk.current_lod = target_lod;
                        self.active_sectors.insert(id);
                    }
                    ChunkState::Active => {
                        chunk.current_lod = target_lod;
                    }
                    _ => {}
                }
            }
        }

        // Cancel anything that left the desired set: active chunks, but also
        // chunks still queued or loading after a teleport.
        let mut stale = Vec::new();
        for (&id, chunk) in &self.chunks {
            if chunk.state != ChunkState::Unloaded && !desired_sectors.contains_key(&id) {
                stale.push(id);
            }
        }
        for id in stale {
            self.unload_chunk(id);
        }

        // Process a bounded batch of queued loads
        self.process_load_queue();

        // Evict if memory budget is exceeded
        self.enforce_memory_budget();
    }

    /// Dispatches chunks from the queue into loading state up to the per-frame limit.
    fn process_load_queue(&mut self) {
        let mut loaded_this_frame = 0;

        while loaded_this_frame < self.budget.max_loading_per_frame {
            if let Some(id) = self.load_queue.pop_front() {
                if !self.desired_sectors.contains(&id) {
                    // The camera moved away after this load was queued.
                    if let Some(chunk) = self.chunks.get_mut(&id) {
                        if chunk.state == ChunkState::Queued {
                            chunk.state = ChunkState::Unloaded;
                        }
                    }
                    continue;
                }
                if let Some(chunk) = self.chunks.get_mut(&id) {
                    if chunk.state == ChunkState::Queued {
                        chunk.state = ChunkState::Loaded;
                        chunk.current_lod = chunk.target_lod;
                        // Saturating: absurd chunk sizes must not panic in
                        // debug or wrap the budget to a tiny number in release.
                        self.budget.current_memory_bytes = self
                            .budget
                            .current_memory_bytes
                            .saturating_add(chunk.memory_size_bytes);
                        self.active_sectors.insert(id);
                        loaded_this_frame += 1;
                    }
                }
            } else {
                break;
            }
        }
    }

    /// Unloads an individual chunk, releasing its resident memory and
    /// cancelling any queued load.
    pub fn unload_chunk(&mut self, id: SectorId) {
        self.load_queue.retain(|queued| *queued != id);
        let Some(chunk) = self.chunks.get_mut(&id) else {
            return;
        };
        let was_resident = chunk.is_resident();
        let size = chunk.memory_size_bytes;
        chunk.state = ChunkState::Unloaded;
        chunk.current_lod = ChunkLod::Impostor;
        self.active_sectors.remove(&id);
        if was_resident {
            if self.budget.current_memory_bytes == usize::MAX {
                // The running total saturated on load, so subtracting here
                // would silently under-count the other resident chunks (and
                // stop future eviction). Recompute it instead.
                self.budget.current_memory_bytes = self.resident_memory_bytes();
            } else {
                self.budget.current_memory_bytes = self
                    .budget
                    .current_memory_bytes
                    .saturating_sub(size);
            }
        }
    }

    /// Saturating sum of the memory claimed by the chunks still resident.
    fn resident_memory_bytes(&self) -> usize {
        self.chunks
            .values()
            .filter(|chunk| chunk.is_resident())
            .fold(0usize, |total, chunk| {
                total.saturating_add(chunk.memory_size_bytes)
            })
    }

    /// Re-derives the accounting from the chunks themselves.
    ///
    /// `WorldChunk`'s fields are public and [`Self::get_chunk_mut`] hands out a
    /// mutable reference, so a caller can change `state` or
    /// `memory_size_bytes` behind the incremental counters' back. Recomputing
    /// at the top of each update keeps the budget equal to the resident sum
    /// and makes every resident chunk evictable.
    fn reconcile_accounting(&mut self) {
        self.active_sectors = self
            .chunks
            .values()
            .filter(|chunk| chunk.is_resident())
            .map(|chunk| chunk.id)
            .collect();
        self.budget.current_memory_bytes = self.resident_memory_bytes();
    }

    /// Enforces the memory budget by evicting the least valuable chunks first:
    /// chunks containing neither the camera nor the predicted focus, then
    /// oldest access, then furthest from the camera. The camera chunk is
    /// protected ahead of the predicted-focus chunk, so anticipation velocity
    /// can never evict the terrain under the player.
    fn enforce_memory_budget(&mut self) {
        if self.budget.current_memory_bytes <= self.budget.max_memory_bytes {
            return;
        }

        let mut candidates: Vec<(SectorId, u64, f32, u8)> = self
            .active_sectors
            .iter()
            .filter_map(|&id| {
                self.chunks.get(&id).map(|c| {
                    let protection = if bounds_contain_xz(&c.bounds, self.last_camera_point) {
                        2
                    } else if bounds_contain_xz(&c.bounds, self.last_focus_point) {
                        1
                    } else {
                        0
                    };
                    (
                        id,
                        c.last_accessed_frame,
                        distance_to_bounds(&c.bounds, self.last_camera_point),
                        protection,
                    )
                })
            })
            .collect();

        candidates.sort_by(|a, b| {
            a.3.cmp(&b.3)
                .then(a.1.cmp(&b.1))
                .then(b.2.partial_cmp(&a.2).unwrap_or(std::cmp::Ordering::Equal))
                .then(a.0.cmp(&b.0))
        });

        for (id, _, _, _) in candidates {
            if self.budget.current_memory_bytes <= self.budget.max_memory_bytes {
                break;
            }
            self.unload_chunk(id);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn approx(a: f32, b: f32) {
        assert!((a - b).abs() < 1.0e-4, "{a} != {b}");
    }

    fn manager(radius: f32, max_memory: usize) -> StreamingManager {
        let config = StreamingConfig {
            sector_size: 100.0,
            high_lod_radius: radius,
            medium_lod_radius: radius,
            low_lod_radius: radius,
            max_streaming_radius: radius,
            velocity_anticipation_seconds: 0.0,
        };
        let budget = StreamingBudget {
            max_memory_bytes: max_memory,
            current_memory_bytes: 0,
            max_loading_per_frame: 8,
        };
        StreamingManager::new(config, budget)
    }

    #[test]
    fn sector_world_mapping_roundtrips() {
        let id = SectorId::from_world_pos(Vec3::new(250.0, 0.0, -150.0), 100.0);
        assert_eq!(id, SectorId::new(2, -2));
        approx(id.to_world_center(100.0).x, 250.0);
        approx(id.to_world_center(100.0).z, -150.0);
        let bounds = id.to_bounds(100.0, -10.0, 10.0);
        approx(bounds.min.x, 200.0);
        approx(bounds.max.x, 300.0);
    }

    #[test]
    fn lod_tiers_follow_distance() {
        let mut m = manager(100.0, usize::MAX);
        m.config.high_lod_radius = 100.0;
        m.config.medium_lod_radius = 200.0;
        m.config.low_lod_radius = 400.0;
        m.config.max_streaming_radius = 800.0;
        approx_lod(m.determine_lod(0.0), ChunkLod::High);
        approx_lod(m.determine_lod(100.0), ChunkLod::High);
        approx_lod(m.determine_lod(150.0), ChunkLod::Medium);
        approx_lod(m.determine_lod(300.0), ChunkLod::Low);
        approx_lod(m.determine_lod(700.0), ChunkLod::Impostor);
        assert_eq!(m.determine_lod(900.0), None);
    }

    fn approx_lod(actual: Option<ChunkLod>, expected: ChunkLod) {
        assert_eq!(actual, Some(expected));
    }

    #[test]
    fn predictive_focus_point_leads_velocity() {
        let mut m = manager(10_000.0, usize::MAX);
        m.config.velocity_anticipation_seconds = 2.0;
        let focus = m.predict_focus_point(Vec3::ZERO, Vec3::new(5.0, 0.0, -3.0));
        approx(focus.x, 10.0);
        approx(focus.z, -6.0);
    }

    #[test]
    fn memory_budget_evicts_beyond_limit() {
        let mut m = manager(10_000.0, 150);
        for x in 0..3 {
            m.register_chunk(WorldChunk::new(SectorId::new(x, 0), 100.0, -10.0, 10.0, 100));
        }
        m.update(Vec3::new(150.0, 0.0, 50.0), Vec3::ZERO, 1);
        assert_eq!(m.active_chunk_count(), 1);
        assert!(m.budget.current_memory_bytes <= m.budget.max_memory_bytes);
        assert_eq!(m.budget.current_memory_bytes, 100);
    }

    #[test]
    fn leaving_streaming_radius_unloads_chunks() {
        let mut m = manager(400.0, usize::MAX);
        m.register_chunk(WorldChunk::new(SectorId::new(0, 0), 100.0, -10.0, 10.0, 100));
        m.update(Vec3::new(50.0, 0.0, 50.0), Vec3::ZERO, 1);
        assert_eq!(m.active_chunk_count(), 1);

        m.update(Vec3::new(10_000.0, 0.0, 10_000.0), Vec3::ZERO, 2);
        assert_eq!(m.active_chunk_count(), 0);
        assert_eq!(m.budget.current_memory_bytes, 0);
        assert_eq!(
            m.get_chunk(SectorId::new(0, 0)).unwrap().state,
            ChunkState::Unloaded
        );
    }

    #[test]
    fn teleport_cancels_queued_chunks() {
        let mut m = manager(10_000.0, usize::MAX);
        m.budget.max_loading_per_frame = 1;
        m.register_chunk(WorldChunk::new(SectorId::new(0, 0), 100.0, -10.0, 10.0, 100));
        m.register_chunk(WorldChunk::new(SectorId::new(1, 0), 100.0, -10.0, 10.0, 100));

        m.update(Vec3::new(50.0, 0.0, 50.0), Vec3::ZERO, 1);
        assert_eq!(m.active_chunk_count(), 1);
        assert_eq!(
            m.get_chunk(SectorId::new(1, 0)).unwrap().state,
            ChunkState::Queued
        );

        m.update(Vec3::new(100_000.0, 0.0, 0.0), Vec3::ZERO, 2);
        assert_eq!(m.active_chunk_count(), 0);
        assert_eq!(m.budget.current_memory_bytes, 0);
        assert_eq!(
            m.get_chunk(SectorId::new(1, 0)).unwrap().state,
            ChunkState::Unloaded,
            "queued chunk must not load after a teleport"
        );
    }

    #[test]
    fn re_registering_resident_chunk_does_not_leak_memory() {
        let mut m = manager(10_000.0, usize::MAX);
        let make = || WorldChunk::new(SectorId::new(0, 0), 100.0, -10.0, 10.0, 92);

        m.register_chunk(make());
        m.update(Vec3::new(50.0, 0.0, 50.0), Vec3::ZERO, 1);
        assert_eq!(m.budget.current_memory_bytes, 92);

        m.register_chunk(make());
        assert_eq!(m.budget.current_memory_bytes, 0, "old residency released");

        m.update(Vec3::new(50.0, 0.0, 50.0), Vec3::ZERO, 2);
        assert_eq!(m.budget.current_memory_bytes, 92, "exactly one chunk charged");

        m.update(Vec3::new(100_000.0, 0.0, 0.0), Vec3::ZERO, 3);
        assert_eq!(m.budget.current_memory_bytes, 0);
    }

    #[test]
    fn budget_eviction_keeps_chunk_under_camera() {
        for trial in 0..30 {
            let mut m = manager(10_000.0, 150);
            for x in 0..3 {
                m.register_chunk(WorldChunk::new(SectorId::new(x, 0), 100.0, -10.0, 10.0, 100));
            }
            m.update(Vec3::new(50.0, 0.0, 50.0), Vec3::ZERO, 1);
            assert_eq!(m.active_chunk_count(), 1);
            let survivor = (0..3)
                .find(|&x| m.get_chunk(SectorId::new(x, 0)).unwrap().is_resident())
                .unwrap();
            assert_eq!(survivor, 0, "trial {trial}: camera chunk must survive");
        }
    }

    #[test]
    fn camera_inside_large_chunk_keeps_it_resident() {
        let config = StreamingConfig {
            sector_size: 2000.0,
            high_lod_radius: 1400.0,
            medium_lod_radius: 1400.0,
            low_lod_radius: 1400.0,
            max_streaming_radius: 1400.0,
            velocity_anticipation_seconds: 0.0,
        };
        let budget = StreamingBudget {
            max_memory_bytes: usize::MAX,
            current_memory_bytes: 0,
            max_loading_per_frame: 4,
        };
        let mut m = StreamingManager::new(config, budget);
        m.register_chunk(WorldChunk::new(SectorId::new(0, 0), 2000.0, -100.0, 100.0, 100));

        // Inside the sector: the centre is 1400.1 away, but the chunk itself
        // contains the camera, so it must stream in.
        m.update(Vec3::new(10.0, 10.0, 10.0), Vec3::ZERO, 1);
        assert_eq!(m.active_chunk_count(), 1);
    }

    #[test]
    fn eviction_protects_camera_chunk_ahead_of_predicted_focus() {
        for trial in 0..30 {
            let mut m = manager(10_000.0, 150);
            m.config.velocity_anticipation_seconds = 10.0;
            for x in 0..3 {
                m.register_chunk(WorldChunk::new(SectorId::new(x, 0), 100.0, -10.0, 10.0, 100));
            }
            // Camera over chunk 0; 20 m/s for 10 s predicts a focus over
            // chunk 2. The budget fits one chunk: the camera chunk must win.
            m.update(
                Vec3::new(50.0, 0.0, 50.0),
                Vec3::new(20.0, 0.0, 0.0),
                1,
            );
            assert_eq!(m.active_chunk_count(), 1);
            assert!(
                m.get_chunk(SectorId::new(0, 0)).unwrap().is_resident(),
                "trial {trial}: camera chunk must survive eviction"
            );
        }
    }

    #[test]
    fn equidistant_load_priority_is_deterministic() {
        for trial in 0..30 {
            let mut m = manager(10_000.0, usize::MAX);
            m.budget.max_loading_per_frame = 1;
            m.register_chunk(WorldChunk::new(SectorId::new(0, 0), 100.0, -10.0, 10.0, 100));
            m.register_chunk(WorldChunk::new(SectorId::new(1, 0), 100.0, -10.0, 10.0, 100));
            // Camera on the shared border: both chunks are distance 0 away.
            m.update(Vec3::new(100.0, 0.0, 50.0), Vec3::ZERO, 1);
            assert_eq!(
                m.get_chunk(SectorId::new(0, 0)).unwrap().state,
                ChunkState::Loaded,
                "trial {trial}: ties break on the sector id"
            );
            assert_eq!(
                m.get_chunk(SectorId::new(1, 0)).unwrap().state,
                ChunkState::Queued,
                "trial {trial}"
            );
        }
    }

    #[test]
    fn memory_accounting_saturates_instead_of_overflowing() {
        let mut m = manager(10_000.0, usize::MAX);
        m.register_chunk(WorldChunk::new(
            SectorId::new(0, 0),
            100.0,
            -10.0,
            10.0,
            usize::MAX,
        ));
        m.register_chunk(WorldChunk::new(
            SectorId::new(1, 0),
            100.0,
            -10.0,
            10.0,
            usize::MAX,
        ));
        m.update(Vec3::new(50.0, 0.0, 50.0), Vec3::ZERO, 1);
        assert_eq!(
            m.budget.current_memory_bytes,
            usize::MAX,
            "accounting saturates instead of panicking or wrapping"
        );
    }

    #[test]
    fn non_finite_camera_does_not_unload_resident_chunks() {
        let mut m = manager(10_000.0, usize::MAX);
        m.register_chunk(WorldChunk::new(SectorId::new(0, 0), 100.0, -10.0, 10.0, 100));
        m.update(Vec3::new(50.0, 0.0, 50.0), Vec3::ZERO, 1);
        assert_eq!(m.active_chunk_count(), 1);

        // One bad frame used to empty the desired set and unload everything.
        m.update(
            Vec3::new(f32::NAN, f32::INFINITY, 50.0),
            Vec3::new(f32::NAN, 0.0, 0.0),
            2,
        );
        assert_eq!(
            m.active_chunk_count(),
            1,
            "a non-finite camera must not unload the world"
        );
        assert_eq!(m.budget.current_memory_bytes, 100);
        assert!(m.get_chunk(SectorId::new(0, 0)).unwrap().is_resident());
    }

    #[test]
    fn eviction_protects_camera_chunk_above_its_vertical_bounds() {
        for trial in 0..30 {
            let mut m = manager(10_000.0, 150);
            m.config.velocity_anticipation_seconds = 10.0;
            for x in 0..3 {
                m.register_chunk(WorldChunk::new(SectorId::new(x, 0), 100.0, -10.0, 10.0, 100));
            }
            // The camera floats 500 m above chunk 0 while the predicted focus
            // sits on the ground over chunk 2. Sector ids are XZ columns, so
            // the camera's chunk must still outrank the focus chunk.
            m.update(
                Vec3::new(50.0, 500.0, 50.0),
                Vec3::new(20.0, -50.0, 0.0),
                1,
            );
            assert_eq!(m.active_chunk_count(), 1);
            assert!(
                m.get_chunk(SectorId::new(0, 0)).unwrap().is_resident(),
                "trial {trial}: camera chunk must survive eviction"
            );
        }
    }

    #[test]
    fn inverted_or_non_finite_chunk_bounds_do_not_panic() {
        let cases = [
            (100.0, 10.0, -10.0),    // inverted y range
            (100.0, f32::NAN, 10.0),  // NaN y bound
            (f32::NAN, -10.0, 10.0),  // NaN sector size -> NaN x/z bounds
        ];
        for (sector_size, min_y, max_y) in cases {
            let mut m = manager(10_000.0, usize::MAX);
            m.register_chunk(WorldChunk::new(
                SectorId::new(0, 0),
                sector_size,
                min_y,
                max_y,
                100,
            ));
            m.update(Vec3::new(50.0, 0.0, 50.0), Vec3::ZERO, 1);
            assert_eq!(
                m.active_chunk_count(),
                1,
                "case ({sector_size}, {min_y}, {max_y})"
            );
        }
    }

    #[test]
    fn unloading_after_saturated_accounting_keeps_the_remaining_charge() {
        let mut m = manager(10_000.0, usize::MAX);
        for x in 0..2 {
            m.register_chunk(WorldChunk::new(
                SectorId::new(x, 0),
                100.0,
                -10.0,
                10.0,
                usize::MAX,
            ));
        }
        m.update(Vec3::new(50.0, 0.0, 50.0), Vec3::ZERO, 1);
        assert_eq!(m.budget.current_memory_bytes, usize::MAX);

        m.unload_chunk(SectorId::new(0, 0));
        assert_eq!(
            m.budget.current_memory_bytes,
            usize::MAX,
            "the surviving resident chunk is still charged"
        );
        m.unload_chunk(SectorId::new(1, 0));
        assert_eq!(m.budget.current_memory_bytes, 0);
    }

    #[test]
    fn registering_a_preloaded_chunk_does_not_corrupt_accounting() {
        let mut m = manager(10_000.0, usize::MAX);
        m.register_chunk(WorldChunk::new(SectorId::new(0, 0), 100.0, -10.0, 10.0, 100));
        m.update(Vec3::new(50.0, 0.0, 50.0), Vec3::ZERO, 1);
        assert_eq!(m.budget.current_memory_bytes, 100);

        // A definition that claims to be resident must not be trusted: it was
        // never charged nor made evictable, so a later unload would subtract
        // its size from the real chunk's accounting.
        let mut preloaded = WorldChunk::new(SectorId::new(1, 0), 100.0, -10.0, 10.0, 100);
        preloaded.state = ChunkState::Active;
        m.register_chunk(preloaded);
        assert!(
            !m.get_chunk(SectorId::new(1, 0)).unwrap().is_resident(),
            "residency is owned by the manager"
        );
        m.unload_chunk(SectorId::new(1, 0));
        assert_eq!(
            m.budget.current_memory_bytes, 100,
            "unloading a never-loaded chunk must not release another chunk's charge"
        );
    }

    #[test]
    fn update_reconciles_budget_after_public_chunk_mutation() {
        let mut m = manager(10_000.0, usize::MAX);
        m.register_chunk(WorldChunk::new(SectorId::new(0, 0), 100.0, -10.0, 10.0, 100));
        m.update(Vec3::new(50.0, 0.0, 50.0), Vec3::ZERO, 1);
        assert_eq!(m.budget.current_memory_bytes, 100);

        // `get_chunk_mut` exposes the fields the budget is derived from.
        m.get_chunk_mut(SectorId::new(0, 0))
            .unwrap()
            .memory_size_bytes = 250;
        m.update(Vec3::new(50.0, 0.0, 50.0), Vec3::ZERO, 2);
        assert_eq!(
            m.budget.current_memory_bytes, 250,
            "the budget must follow the resident chunk, not a stale counter"
        );
    }
}
