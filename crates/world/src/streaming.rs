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

/// A chunk's geometry payload: the mesh handle, the bounds to cull it with,
/// and the actual geometry bytes.
///
/// The streaming manager never parses `data`; it moves the payload with its
/// chunk and reports its size, so a hand-authored level can ship geometry
/// through the load/unload queue instead of only an id that points elsewhere.
/// The renderer decides the byte format.
#[derive(Debug, Clone, PartialEq)]
pub struct GeometryPayload {
    /// Caller-defined mesh handle.
    pub mesh_id: u32,
    /// World-space bounds of the geometry.
    pub bounds: AABB,
    /// Opaque geometry bytes (vertices, indices, material keys, ...).
    pub data: Vec<u8>,
}

impl GeometryPayload {
    /// Creates a geometry payload. `data` accepts anything convertible to
    /// `Vec<u8>`, such as a `Vec<u8>` or a `&[u8]` slice.
    pub fn new(mesh_id: u32, bounds: AABB, data: impl Into<Vec<u8>>) -> Self {
        Self {
            mesh_id,
            bounds,
            data: data.into(),
        }
    }
}

/// A chunk's collider payload: the physics body handle, the bounds it covers,
/// and the shape bytes.
///
/// Like [`GeometryPayload`], `data` is opaque to the streaming manager: it is
/// owned by the chunk, queued with it and released when it unloads.
#[derive(Debug, Clone, PartialEq)]
pub struct ColliderPayload {
    /// Caller-defined collision body handle.
    pub body_id: u32,
    /// World-space bounds of the collider.
    pub bounds: AABB,
    /// Opaque collider bytes (shape, material, layer mask, ...).
    pub data: Vec<u8>,
}

impl ColliderPayload {
    /// Creates a collider payload. `data` accepts anything convertible to
    /// `Vec<u8>`.
    pub fn new(body_id: u32, bounds: AABB, data: impl Into<Vec<u8>>) -> Self {
        Self {
            body_id,
            bounds,
            data: data.into(),
        }
    }
}

/// Represents a partitioned chunk of the open world.
///
/// The `*_ids` vectors are lightweight handles; [`Self::geometry`] and
/// [`Self::colliders`] carry the full payloads. [`Self::memory_size_bytes`] is
/// the caller's resident-cost estimate that the streaming budget charges; it is
/// deliberately independent of the raw payload size because payloads can be
/// compressed or shared, while [`Self::payload_bytes`] reports what is actually
/// attached.
#[derive(Debug, Clone)]
pub struct WorldChunk {
    pub id: SectorId,
    pub bounds: AABB,
    pub current_lod: ChunkLod,
    pub target_lod: ChunkLod,
    pub state: ChunkState,
    pub memory_size_bytes: usize,
    pub last_accessed_frame: u64,
    /// Lightweight entity handles owned by this chunk.
    pub entities: Vec<u64>,
    /// Lightweight mesh handles. Full geometry travels in [`Self::geometry`].
    pub mesh_ids: Vec<u32>,
    /// Lightweight collision body handles. Full colliders travel in
    /// [`Self::colliders`].
    pub collision_body_ids: Vec<u32>,
    /// Full geometry payloads, loaded and released with the chunk.
    pub geometry: Vec<GeometryPayload>,
    /// Full collider payloads, loaded and released with the chunk.
    pub colliders: Vec<ColliderPayload>,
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
            geometry: Vec::new(),
            colliders: Vec::new(),
        }
    }

    /// Attaches a geometry payload and returns the chunk (builder style).
    pub fn with_geometry(mut self, payload: GeometryPayload) -> Self {
        self.add_geometry(payload);
        self
    }

    /// Attaches a geometry payload.
    ///
    /// This does not change [`Self::memory_size_bytes`]: the caller owns the
    /// resident-cost estimate, and [`Self::payload_bytes`] reports the raw
    /// attached size.
    pub fn add_geometry(&mut self, payload: GeometryPayload) {
        self.geometry.push(payload);
    }

    /// Attaches a collider payload and returns the chunk (builder style).
    pub fn with_collider(mut self, payload: ColliderPayload) -> Self {
        self.add_collider(payload);
        self
    }

    /// Attaches a collider payload without changing the memory estimate.
    pub fn add_collider(&mut self, payload: ColliderPayload) {
        self.colliders.push(payload);
    }

    /// Saturating sum of the bytes attached as geometry and collider payloads.
    pub fn payload_bytes(&self) -> usize {
        self.geometry
            .iter()
            .map(|payload| payload.data.len())
            .chain(self.colliders.iter().map(|payload| payload.data.len()))
            .fold(0usize, usize::saturating_add)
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

/// One load, unload or LOD transition produced by [`StreamingManager::update`].
///
/// The manager applies every transition to its own bookkeeping immediately
/// (chunk state, memory budget, counters) and enqueues the request so the
/// caller can mirror it in the renderer and the physics world. A headless
/// caller may ignore the queue; a game drains it once per frame with
/// [`StreamingManager::drain_requests`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StreamRequest {
    /// The chunk became resident: upload its payloads and activate them at `lod`.
    Load { id: SectorId, lod: ChunkLod },
    /// The chunk is no longer resident: release its payloads.
    Unload { id: SectorId },
    /// The chunk stayed resident but its LOD changed.
    SetLod { id: SectorId, lod: ChunkLod },
}

/// A snapshot of the streaming manager's residency, budget and lifetime
/// counters, suitable for a debug overlay or a test assertion.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct StreamingStats {
    /// Chunks currently resident (`Loaded` or `Active`).
    pub resident_chunks: usize,
    /// Bytes charged against the budget by resident chunks.
    pub resident_bytes: usize,
    /// Raw payload bytes attached to resident chunks.
    pub resident_payload_bytes: usize,
    /// Chunks waiting in the internal load queue.
    pub queued_chunks: usize,
    /// Cumulative successful loads since construction.
    pub loads: u64,
    /// Cumulative resident unloads (leaving radius, eviction, re-register,
    /// unregister, manual).
    pub unloads: u64,
    /// Cumulative unloads forced by the memory budget.
    pub evictions: u64,
    /// Cumulative LOD changes applied to resident chunks.
    pub lod_changes: u64,
    /// Requests waiting for the caller to drain.
    pub pending_requests: usize,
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
    /// Load/unload/LOD work produced for the caller to drain.
    requests: VecDeque<StreamRequest>,
    /// Reused scratch map for the desired set of the current update.
    desired_scratch: HashMap<SectorId, (ChunkLod, f32)>,
    /// The desired set `sorted_requests` was last sorted from. When the new
    /// scratch map equals it, the previous order is still exact and the sort
    /// is skipped.
    desired_sorted_input: HashMap<SectorId, (ChunkLod, f32)>,
    /// Desired sectors in load priority order, reused across updates.
    sorted_requests: Vec<(SectorId, ChunkLod, f32)>,
    /// Reused list of chunks that left the desired set.
    stale_scratch: Vec<SectorId>,
    /// Reused eviction ordering.
    eviction_candidates: Vec<(SectorId, u64, f32, u8)>,
    loads: u64,
    unloads: u64,
    evictions: u64,
    lod_changes: u64,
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

/// The documented LOD ladder, evaluated from a config snapshot.
///
/// Non-finite distances select no LOD (treated as out of range) and negative
/// distances are treated as zero, so hostile input cannot select an arbitrary
/// tier through a NaN comparison. Taking the config by reference keeps the
/// update loop able to borrow its scratch storage at the same time.
fn lod_for_distance(config: &StreamingConfig, distance: f32) -> Option<ChunkLod> {
    if !distance.is_finite() {
        return None;
    }
    let distance = distance.max(0.0);
    if distance <= config.high_lod_radius {
        Some(ChunkLod::High)
    } else if distance <= config.medium_lod_radius {
        Some(ChunkLod::Medium)
    } else if distance <= config.low_lod_radius {
        Some(ChunkLod::Low)
    } else if distance <= config.max_streaming_radius {
        Some(ChunkLod::Impostor)
    } else {
        None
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
            requests: VecDeque::new(),
            desired_scratch: HashMap::new(),
            desired_sorted_input: HashMap::new(),
            sorted_requests: Vec::new(),
            stale_scratch: Vec::new(),
            eviction_candidates: Vec::new(),
            loads: 0,
            unloads: 0,
            evictions: 0,
            lod_changes: 0,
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

    /// Removes a registered chunk from the world grid.
    ///
    /// A resident chunk releases its budget charge, leaves the active set and
    /// emits exactly one [`StreamRequest::Unload`] so the caller can release
    /// the renderer and physics payloads; a queued load is cancelled instead.
    /// Returns the removed definition, or `None` when `id` was not registered:
    /// an unknown id is a no-op, so a repeated call can never release another
    /// chunk's charge or emit a second unload request.
    ///
    /// Registering the same id again afterwards is allowed and starts from
    /// `Unloaded`, exactly like a fresh registration.
    pub fn unregister_chunk(&mut self, id: SectorId) -> Option<WorldChunk> {
        if !self.chunks.contains_key(&id) {
            return None;
        }
        self.unload_chunk(id);
        self.chunks.remove(&id)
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

    /// Residency, budget and lifetime counters for this manager.
    ///
    /// Resident totals are derived from the chunks themselves rather than
    /// from the incremental budget counter, so the snapshot stays truthful
    /// even if a caller mutated a chunk through [`Self::get_chunk_mut`].
    pub fn stats(&self) -> StreamingStats {
        let mut resident_chunks = 0;
        let mut resident_bytes = 0usize;
        let mut resident_payload_bytes = 0usize;
        for chunk in self.chunks.values().filter(|chunk| chunk.is_resident()) {
            resident_chunks += 1;
            resident_bytes = resident_bytes.saturating_add(chunk.memory_size_bytes);
            resident_payload_bytes =
                resident_payload_bytes.saturating_add(chunk.payload_bytes());
        }
        StreamingStats {
            resident_chunks,
            resident_bytes,
            resident_payload_bytes,
            queued_chunks: self.load_queue.len(),
            loads: self.loads,
            unloads: self.unloads,
            evictions: self.evictions,
            lod_changes: self.lod_changes,
            pending_requests: self.requests.len(),
        }
    }

    /// Number of load/unload/LOD requests waiting to be drained.
    pub fn pending_requests(&self) -> usize {
        self.requests.len()
    }

    /// Pops the oldest load/unload/LOD request, if any.
    pub fn pop_request(&mut self) -> Option<StreamRequest> {
        self.requests.pop_front()
    }

    /// Drains every pending request in the order the manager produced them.
    pub fn drain_requests(&mut self) -> Vec<StreamRequest> {
        self.requests.drain(..).collect()
    }

    /// Keeps the last finite camera position when a component is non-finite.
    fn sanitize_camera(&self, camera_pos: Vec3) -> Vec3 {
        Vec3::new(
            finite_or(camera_pos.x, self.last_camera_point.x),
            finite_or(camera_pos.y, self.last_camera_point.y),
            finite_or(camera_pos.z, self.last_camera_point.z),
        )
    }

    /// Anticipates future player position based on current velocity (RAGE predictive streaming).
    ///
    /// Non-finite camera, velocity or anticipation components fall back to the
    /// last finite camera point (the origin before the first update), zero
    /// velocity or zero anticipation respectively, so the returned point is
    /// always finite. An infinite focus would silently disable eviction
    /// protection.
    pub fn predict_focus_point(&self, camera_pos: Vec3, velocity: Vec3) -> Vec3 {
        let camera_pos = self.sanitize_camera(camera_pos);
        let velocity = Vec3::new(
            finite_or(velocity.x, 0.0),
            finite_or(velocity.y, 0.0),
            finite_or(velocity.z, 0.0),
        );
        let anticipation = finite_or(self.config.velocity_anticipation_seconds, 0.0);
        camera_pos + velocity * anticipation
    }

    /// Determines the desired LOD tier for a given distance from the focus point.
    ///
    /// Non-finite distances select no LOD (treated as out of range) and
    /// negative distances are treated as zero, so hostile input cannot select
    /// an arbitrary tier through a NaN comparison.
    pub fn determine_lod(&self, distance: f32) -> Option<ChunkLod> {
        lod_for_distance(&self.config, distance)
    }

    /// The LOD tier the camera alone selects for a registered chunk.
    ///
    /// [`Self::update`] also folds in the predicted focus point; this helper is
    /// the camera-only view, useful for tooling and for asserting a chunk's
    /// tier. Non-finite camera components fall back to the last finite camera
    /// position, and unregistered chunks return `None`.
    pub fn select_lod(&self, id: SectorId, camera_pos: Vec3) -> Option<ChunkLod> {
        let chunk = self.chunks.get(&id)?;
        let camera_pos = self.sanitize_camera(camera_pos);
        self.determine_lod(distance_to_bounds(&chunk.bounds, camera_pos))
    }

    /// Updates the streaming state machine based on the camera position and velocity.
    pub fn update(&mut self, camera_pos: Vec3, velocity: Vec3, frame: u64) {
        self.reconcile_accounting();
        self.current_frame = frame;
        // A non-finite camera component would poison every distance, empty the
        // desired set and unload the whole world for a frame (recovery is then
        // throttled by the load budget). Keep the last finite value instead.
        let camera_pos = self.sanitize_camera(camera_pos);
        self.last_camera_point = camera_pos;
        let focus_point = self.predict_focus_point(camera_pos, velocity);
        self.last_focus_point = focus_point;

        // Evaluate all registered chunks against their actual bounds, so a
        // chunk containing the camera is desired even when its centre is far
        // outside the streaming radius. The map is rebuilt in reused scratch
        // storage: a steady-state update must not allocate.
        {
            let config = &self.config;
            let scratch = &mut self.desired_scratch;
            scratch.clear();
            for (&id, chunk) in &self.chunks {
                let dist_camera = distance_to_bounds(&chunk.bounds, camera_pos);
                let dist_focus = distance_to_bounds(&chunk.bounds, focus_point);
                let effective_dist = dist_camera.min(dist_focus);

                if let Some(target_lod) = lod_for_distance(config, effective_dist) {
                    scratch.insert(id, (target_lod, effective_dist));
                }
            }
        }

        self.desired_sectors.clear();
        self.desired_sectors
            .extend(self.desired_scratch.keys().copied());

        // Re-sort only when the sort input changed: with a static focus and an
        // unchanged world the previous order is still exact, so a steady-state
        // update skips the work entirely. `sort_unstable_by` is safe here and
        // in the eviction ordering because both comparators are total orders
        // (every tie ends on the unique sector id), and it needs no temporary
        // buffer.
        if self.desired_scratch != self.desired_sorted_input {
            std::mem::swap(&mut self.desired_scratch, &mut self.desired_sorted_input);
            let sorted = &mut self.sorted_requests;
            sorted.clear();
            sorted.extend(
                self.desired_sorted_input
                    .iter()
                    .map(|(&id, &(lod, dist))| (id, lod, dist)),
            );
            // Sort by distance ascending so closer chunks load first. Equal
            // distances break on the sector id: the requests come from a
            // `HashMap`, so without the tiebreak the load order would change
            // from one manager instance to the next.
            sorted.sort_unstable_by(|a, b| {
                a.2.partial_cmp(&b.2)
                    .unwrap_or(std::cmp::Ordering::Equal)
                    .then(a.0.cmp(&b.0))
            });
        }

        // Process newly requested or LOD-changed chunks
        for &(id, target_lod, _) in &self.sorted_requests {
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
                        if chunk.current_lod != target_lod {
                            chunk.current_lod = target_lod;
                            self.requests.push_back(StreamRequest::SetLod {
                                id,
                                lod: target_lod,
                            });
                            self.lod_changes = self.lod_changes.saturating_add(1);
                        }
                        self.active_sectors.insert(id);
                    }
                    ChunkState::Active if chunk.current_lod != target_lod => {
                        chunk.current_lod = target_lod;
                        self.requests.push_back(StreamRequest::SetLod {
                            id,
                            lod: target_lod,
                        });
                        self.lod_changes = self.lod_changes.saturating_add(1);
                    }
                    _ => {}
                }
            }
        }

        // Cancel anything that left the desired set: active chunks, but also
        // chunks still queued or loading after a teleport.
        self.stale_scratch.clear();
        for (&id, chunk) in &self.chunks {
            if chunk.state != ChunkState::Unloaded && !self.desired_sectors.contains(&id) {
                self.stale_scratch.push(id);
            }
        }
        for index in 0..self.stale_scratch.len() {
            let id = self.stale_scratch[index];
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
                        let lod = chunk.current_lod;
                        // Saturating: absurd chunk sizes must not panic in
                        // debug or wrap the budget to a tiny number in release.
                        self.budget.current_memory_bytes = self
                            .budget
                            .current_memory_bytes
                            .saturating_add(chunk.memory_size_bytes);
                        self.active_sectors.insert(id);
                        self.requests.push_back(StreamRequest::Load { id, lod });
                        self.loads = self.loads.saturating_add(1);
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
            self.requests.push_back(StreamRequest::Unload { id });
            self.unloads = self.unloads.saturating_add(1);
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
        // Reuse the set's capacity: a steady-state update must not allocate.
        self.active_sectors.clear();
        self.active_sectors.extend(
            self.chunks
                .values()
                .filter(|chunk| chunk.is_resident())
                .map(|chunk| chunk.id),
        );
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

        // Reuse the candidate buffer: over-budget frames must not allocate
        // either.
        self.eviction_candidates.clear();
        for &id in &self.active_sectors {
            if let Some(c) = self.chunks.get(&id) {
                let protection = if bounds_contain_xz(&c.bounds, self.last_camera_point) {
                    2
                } else if bounds_contain_xz(&c.bounds, self.last_focus_point) {
                    1
                } else {
                    0
                };
                self.eviction_candidates.push((
                    id,
                    c.last_accessed_frame,
                    distance_to_bounds(&c.bounds, self.last_camera_point),
                    protection,
                ));
            }
        }

        self.eviction_candidates.sort_unstable_by(|a, b| {
            a.3.cmp(&b.3)
                .then(a.1.cmp(&b.1))
                .then(b.2.partial_cmp(&a.2).unwrap_or(std::cmp::Ordering::Equal))
                .then(a.0.cmp(&b.0))
        });

        for index in 0..self.eviction_candidates.len() {
            if self.budget.current_memory_bytes <= self.budget.max_memory_bytes {
                break;
            }
            let id = self.eviction_candidates[index].0;
            self.unload_chunk(id);
            self.evictions = self.evictions.saturating_add(1);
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

    /// A 100-byte chunk: 64 bytes of geometry plus 36 bytes of collider data,
    /// charged as 100 resident bytes.
    fn payload_chunk(id: SectorId) -> WorldChunk {
        let bounds = id.to_bounds(100.0, -10.0, 10.0);
        WorldChunk::new(id, 100.0, -10.0, 10.0, 100)
            .with_geometry(GeometryPayload::new(7, bounds, vec![0xAB; 64]))
            .with_collider(ColliderPayload::new(9, bounds, vec![0xCD; 36]))
    }

    fn load_ids(requests: &[StreamRequest]) -> Vec<(i32, i32)> {
        requests
            .iter()
            .filter_map(|request| match request {
                StreamRequest::Load { id, .. } => Some((id.x, id.z)),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn streams_payload_chunks_in_order_and_unloads_far_sectors_under_budget() {
        let mut m = manager(250.0, 200);
        m.config.high_lod_radius = 50.0;
        m.config.medium_lod_radius = 150.0;
        m.config.low_lod_radius = 250.0;
        m.config.max_streaming_radius = 250.0;
        for x in 0..5 {
            m.register_chunk(payload_chunk(SectorId::new(x, 0)));
        }

        // Standing in sector 0: sectors 0..=3 are in range and sorted by
        // distance; the 200-byte budget keeps only two of them.
        m.update(Vec3::new(50.0, 0.0, 50.0), Vec3::ZERO, 1);
        assert_eq!(
            m.drain_requests(),
            vec![
                StreamRequest::Load {
                    id: SectorId::new(0, 0),
                    lod: ChunkLod::High,
                },
                StreamRequest::Load {
                    id: SectorId::new(1, 0),
                    lod: ChunkLod::High,
                },
                StreamRequest::Load {
                    id: SectorId::new(2, 0),
                    lod: ChunkLod::Medium,
                },
                StreamRequest::Load {
                    id: SectorId::new(3, 0),
                    lod: ChunkLod::Low,
                },
                StreamRequest::Unload {
                    id: SectorId::new(3, 0),
                },
                StreamRequest::Unload {
                    id: SectorId::new(2, 0),
                },
            ]
        );
        let stats = m.stats();
        assert_eq!(stats.resident_chunks, 2);
        assert_eq!(stats.resident_bytes, 200);
        assert_eq!(stats.resident_payload_bytes, 200);
        assert_eq!((stats.loads, stats.unloads, stats.evictions), (4, 2, 2));
        assert_eq!(stats.pending_requests, 0);

        // Payloads travel with the chunk, not just their ids.
        let chunk = m.get_chunk(SectorId::new(1, 0)).unwrap();
        assert_eq!(chunk.geometry.len(), 1);
        assert_eq!(chunk.geometry[0].mesh_id, 7);
        assert_eq!(chunk.geometry[0].data.len(), 64);
        assert_eq!(chunk.colliders[0].body_id, 9);
        assert_eq!(chunk.payload_bytes(), 100);

        // One sector forward: sector 4 enters, and the budget evicts the
        // furthest chunk first, then the sector left behind.
        m.update(Vec3::new(150.0, 0.0, 50.0), Vec3::ZERO, 2);
        let second = m.drain_requests();
        assert_eq!(load_ids(&second), vec![(2, 0), (3, 0), (4, 0)]);
        assert_eq!(
            second,
            vec![
                StreamRequest::Load {
                    id: SectorId::new(2, 0),
                    lod: ChunkLod::High,
                },
                StreamRequest::Load {
                    id: SectorId::new(3, 0),
                    lod: ChunkLod::Medium,
                },
                StreamRequest::Load {
                    id: SectorId::new(4, 0),
                    lod: ChunkLod::Low,
                },
                StreamRequest::Unload {
                    id: SectorId::new(4, 0),
                },
                StreamRequest::Unload {
                    id: SectorId::new(3, 0),
                },
                StreamRequest::Unload {
                    id: SectorId::new(0, 0),
                },
            ]
        );
        assert_eq!(
            m.get_chunk(SectorId::new(0, 0)).unwrap().state,
            ChunkState::Unloaded
        );
        assert_eq!(
            m.get_chunk(SectorId::new(4, 0)).unwrap().state,
            ChunkState::Unloaded
        );
        let ahead = m.get_chunk(SectorId::new(2, 0)).unwrap();
        assert!(ahead.is_resident());
        assert_eq!(ahead.current_lod, ChunkLod::High);
        let stats = m.stats();
        assert_eq!(stats.resident_chunks, 2);
        assert_eq!(stats.resident_bytes, 200);
        assert_eq!((stats.loads, stats.unloads, stats.evictions), (7, 5, 5));
    }

    #[test]
    fn request_queue_is_fifo_and_drainable() {
        let mut m = manager(10_000.0, usize::MAX);
        m.budget.max_loading_per_frame = 2;
        for x in 0..2 {
            m.register_chunk(WorldChunk::new(SectorId::new(x, 0), 100.0, -10.0, 10.0, 100));
        }
        m.update(Vec3::new(50.0, 0.0, 50.0), Vec3::ZERO, 1);
        assert_eq!(m.pending_requests(), 2);
        assert_eq!(
            m.pop_request(),
            Some(StreamRequest::Load {
                id: SectorId::new(0, 0),
                lod: ChunkLod::High,
            })
        );
        assert_eq!(
            m.drain_requests(),
            vec![StreamRequest::Load {
                id: SectorId::new(1, 0),
                lod: ChunkLod::High,
            }]
        );
        assert_eq!(m.pop_request(), None);
    }

    #[test]
    fn per_chunk_lod_follows_the_camera_and_reports_changes() {
        let mut m = manager(250.0, usize::MAX);
        m.config.high_lod_radius = 50.0;
        m.config.medium_lod_radius = 150.0;
        m.config.low_lod_radius = 250.0;
        m.config.max_streaming_radius = 250.0;
        let id = SectorId::new(0, 0);
        m.register_chunk(WorldChunk::new(id, 100.0, -10.0, 10.0, 100));
        assert_eq!(
            m.select_lod(id, Vec3::new(50.0, 0.0, 50.0)),
            Some(ChunkLod::High)
        );
        assert_eq!(
            m.select_lod(id, Vec3::new(250.0, 0.0, 50.0)),
            Some(ChunkLod::Medium)
        );
        assert_eq!(m.select_lod(id, Vec3::new(500.0, 0.0, 50.0)), None);
        assert_eq!(m.select_lod(SectorId::new(9, 9), Vec3::ZERO), None);

        m.update(Vec3::new(50.0, 0.0, 50.0), Vec3::ZERO, 1);
        m.drain_requests();
        m.update(Vec3::new(250.0, 0.0, 50.0), Vec3::ZERO, 2);
        assert_eq!(
            m.drain_requests(),
            vec![StreamRequest::SetLod {
                id,
                lod: ChunkLod::Medium,
            }]
        );
        assert_eq!(m.stats().lod_changes, 1);

        // A non-finite camera keeps the last finite position instead of
        // unloading the chunk.
        let before = m.select_lod(id, Vec3::new(250.0, 0.0, 50.0));
        let hostile = m.select_lod(id, Vec3::new(f32::NAN, f32::INFINITY, f32::NEG_INFINITY));
        assert_eq!(hostile, before);
    }

    #[test]
    fn duplicate_registration_replaces_payloads_and_releases_charge() {
        let mut m = manager(10_000.0, usize::MAX);
        let id = SectorId::new(0, 0);
        m.register_chunk(payload_chunk(id));
        m.update(Vec3::new(50.0, 0.0, 50.0), Vec3::ZERO, 1);
        assert_eq!(m.budget.current_memory_bytes, 100);

        let bounds = id.to_bounds(100.0, -10.0, 10.0);
        m.register_chunk(
            WorldChunk::new(id, 100.0, -10.0, 10.0, 60)
                .with_geometry(GeometryPayload::new(8, bounds, vec![1u8; 7])),
        );
        assert_eq!(m.budget.current_memory_bytes, 0, "old residency released");
        let chunk = m.get_chunk(id).unwrap();
        assert_eq!(chunk.geometry.len(), 1);
        assert_eq!(chunk.geometry[0].mesh_id, 8);
        assert!(chunk.colliders.is_empty(), "old collider payload replaced");
        assert_eq!(chunk.payload_bytes(), 7);

        m.update(Vec3::new(50.0, 0.0, 50.0), Vec3::ZERO, 2);
        assert_eq!(m.budget.current_memory_bytes, 60);
        let stats = m.stats();
        assert_eq!((stats.loads, stats.unloads), (2, 1));
    }

    #[test]
    fn zero_budget_keeps_nothing_resident() {
        let mut m = manager(10_000.0, 0);
        for x in 0..3 {
            m.register_chunk(WorldChunk::new(SectorId::new(x, 0), 100.0, -10.0, 10.0, 100));
        }
        m.update(Vec3::new(50.0, 0.0, 50.0), Vec3::ZERO, 1);
        assert_eq!(m.active_chunk_count(), 0);
        assert_eq!(m.budget.current_memory_bytes, 0);
        let stats = m.stats();
        assert_eq!(stats.resident_chunks, 0);
        assert_eq!(stats.resident_bytes, 0);
        assert_eq!(stats.loads, 3);
        assert_eq!(stats.unloads, 3);
        assert_eq!(stats.evictions, 3);
        assert!(m
            .chunks
            .values()
            .all(|chunk| chunk.state == ChunkState::Unloaded));
    }

    #[test]
    fn huge_payload_keeps_accounting_saturating() {
        let mut m = manager(10_000.0, usize::MAX);
        let id = SectorId::new(0, 0);
        let bounds = id.to_bounds(100.0, -10.0, 10.0);
        let mut chunk = WorldChunk::new(id, 100.0, -10.0, 10.0, usize::MAX);
        chunk.add_geometry(GeometryPayload::new(1, bounds, vec![0u8; 4096]));
        m.register_chunk(chunk);
        m.update(Vec3::new(50.0, 0.0, 50.0), Vec3::ZERO, 1);
        assert_eq!(m.budget.current_memory_bytes, usize::MAX);
        let stats = m.stats();
        assert_eq!(stats.resident_bytes, usize::MAX);
        assert_eq!(stats.resident_payload_bytes, 4096);
    }

    #[test]
    fn non_finite_focus_inputs_stay_finite() {
        let m = manager(10_000.0, usize::MAX);
        let focus = m.predict_focus_point(
            Vec3::new(f32::NAN, f32::INFINITY, f32::NEG_INFINITY),
            Vec3::new(f32::INFINITY, f32::NAN, f32::NEG_INFINITY),
        );
        assert_eq!(focus, Vec3::ZERO);
    }

    #[test]
    fn unregister_releases_a_resident_chunk_exactly_once() {
        let mut m = manager(10_000.0, usize::MAX);
        let id = SectorId::new(0, 0);
        m.register_chunk(WorldChunk::new(id, 100.0, -10.0, 10.0, 100));
        m.update(Vec3::new(50.0, 0.0, 50.0), Vec3::ZERO, 1);
        assert_eq!(m.budget.current_memory_bytes, 100);
        assert_eq!(m.active_chunk_count(), 1);
        m.drain_requests();

        let removed = m.unregister_chunk(id).expect("registered chunk is removed");
        assert_eq!(removed.id, id);
        assert_eq!(m.total_chunks(), 0);
        assert_eq!(m.active_chunk_count(), 0);
        assert_eq!(m.budget.current_memory_bytes, 0);
        assert_eq!(m.drain_requests(), vec![StreamRequest::Unload { id }]);
        let stats = m.stats();
        assert_eq!(stats.resident_chunks, 0);
        assert_eq!(stats.resident_bytes, 0);
        assert_eq!(stats.unloads, 1);

        // Double unregister: typed no-op, no second release or request.
        assert!(m.unregister_chunk(id).is_none());
        assert_eq!(m.budget.current_memory_bytes, 0);
        assert!(m.drain_requests().is_empty());
        assert_eq!(m.stats().unloads, 1);

        // The same id can be registered again and streams normally.
        m.register_chunk(WorldChunk::new(id, 100.0, -10.0, 10.0, 100));
        m.update(Vec3::new(50.0, 0.0, 50.0), Vec3::ZERO, 2);
        assert_eq!(m.budget.current_memory_bytes, 100);
        assert!(m.get_chunk(id).unwrap().is_resident());
    }

    #[test]
    fn unregister_cancels_a_queued_load_without_a_spurious_unload() {
        let mut m = manager(10_000.0, usize::MAX);
        m.budget.max_loading_per_frame = 1;
        let near = SectorId::new(0, 0);
        let far = SectorId::new(1, 0);
        m.register_chunk(WorldChunk::new(near, 100.0, -10.0, 10.0, 100));
        m.register_chunk(WorldChunk::new(far, 100.0, -10.0, 10.0, 100));
        m.update(Vec3::new(50.0, 0.0, 50.0), Vec3::ZERO, 1);
        assert!(m.get_chunk(near).unwrap().is_resident());
        assert_eq!(m.get_chunk(far).unwrap().state, ChunkState::Queued);
        m.drain_requests();

        assert!(m.unregister_chunk(far).is_some());
        assert_eq!(m.total_chunks(), 1);
        assert_eq!(m.budget.current_memory_bytes, 100);
        assert!(
            m.drain_requests().is_empty(),
            "a chunk that never became resident has nothing to unload"
        );

        // The cancelled queue entry must not resurrect it.
        m.update(Vec3::new(50.0, 0.0, 50.0), Vec3::ZERO, 2);
        assert!(m.get_chunk(far).is_none());
        assert_eq!(m.budget.current_memory_bytes, 100);
    }

    #[test]
    fn unregister_unknown_chunk_is_a_no_op() {
        let mut m = manager(10_000.0, usize::MAX);
        assert!(m.unregister_chunk(SectorId::new(3, 3)).is_none());
        assert_eq!(m.total_chunks(), 0);
        assert_eq!(m.budget.current_memory_bytes, 0);
        assert!(m.drain_requests().is_empty());
    }

    #[test]
    fn unregister_after_saturated_accounting_recomputes_the_charge() {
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

        m.unregister_chunk(SectorId::new(0, 0));
        assert_eq!(
            m.budget.current_memory_bytes,
            usize::MAX,
            "the surviving resident chunk is still charged"
        );
        m.unregister_chunk(SectorId::new(1, 0));
        assert_eq!(m.budget.current_memory_bytes, 0);
    }

    // ------------------------------------------------------------------
    // streaming-perf: steady-state updates must not allocate.
    // ------------------------------------------------------------------

    use std::alloc::{GlobalAlloc, Layout, System};
    use std::cell::Cell;

    /// Allocator that counts allocations per thread. Counting is off until a
    /// test enables it, so the other tests running in parallel in the same
    /// process are unaffected.
    struct CountingAllocator;

    thread_local! {
        static ALLOCATION_COUNT: Cell<usize> = const { Cell::new(0) };
        static COUNT_ALLOCATIONS: Cell<bool> = const { Cell::new(false) };
    }

    fn note_allocation() {
        let _ = COUNT_ALLOCATIONS.try_with(|counting| {
            if counting.get() {
                let _ = ALLOCATION_COUNT.try_with(|count| count.set(count.get() + 1));
            }
        });
    }

    unsafe impl GlobalAlloc for CountingAllocator {
        unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
            note_allocation();
            System.alloc(layout)
        }

        unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
            note_allocation();
            System.alloc_zeroed(layout)
        }

        unsafe fn realloc(&self, pointer: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
            note_allocation();
            System.realloc(pointer, layout, new_size)
        }

        unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
            System.dealloc(pointer, layout);
        }
    }

    #[global_allocator]
    static COUNTING_ALLOCATOR: CountingAllocator = CountingAllocator;

    /// Runs `work` and returns its value with the number of heap allocations
    /// it made on this thread.
    fn measure_allocations<T>(work: impl FnOnce() -> T) -> (T, usize) {
        ALLOCATION_COUNT.with(|count| count.set(0));
        COUNT_ALLOCATIONS.with(|counting| counting.set(true));
        let value = work();
        COUNT_ALLOCATIONS.with(|counting| counting.set(false));
        let count = ALLOCATION_COUNT.with(Cell::get);
        (value, count)
    }

    /// Residency snapshot without the frame stamp, which legitimately moves
    /// on every update.
    fn residency(m: &StreamingManager) -> Vec<(SectorId, ChunkState, ChunkLod, ChunkLod)> {
        let mut rows: Vec<_> = m
            .chunks
            .values()
            .map(|chunk| (chunk.id, chunk.state, chunk.current_lod, chunk.target_lod))
            .collect();
        rows.sort_unstable_by_key(|row| row.0);
        rows
    }

    /// Once the world is loaded and nothing moves, repeated `update` calls must
    /// not touch the heap: the desired set, its ordering, the stale list and
    /// the eviction ordering are all rebuilt in reused scratch storage.
    #[test]
    fn steady_state_updates_do_not_allocate() {
        let mut m = manager(10_000.0, usize::MAX);
        m.budget.max_loading_per_frame = 128;
        for x in -3..=3 {
            for z in -3..=3 {
                m.register_chunk(WorldChunk::new(SectorId::new(x, z), 100.0, -10.0, 10.0, 100));
            }
        }
        let camera = Vec3::new(35.0, 5.0, -20.0);

        // Warm up: these updates grow every scratch structure, load the
        // chunks and fill then drain the request queue.
        m.update(camera, Vec3::ZERO, 0);
        m.drain_requests();
        m.update(camera, Vec3::ZERO, 1);
        m.drain_requests();
        assert_eq!(m.active_chunk_count(), 49);
        assert_eq!(m.pending_requests(), 0);
        let before = residency(&m);

        let ((), allocations) = measure_allocations(|| {
            for frame in 2..6 {
                m.update(camera, Vec3::ZERO, frame);
            }
        });

        assert_eq!(
            allocations, 0,
            "steady-state updates must not allocate, counted {allocations}"
        );
        assert_eq!(residency(&m), before, "steady-state updates change nothing");
        assert!(m.drain_requests().is_empty());
    }

    // ------------------------------------------------------------------
    // streaming-fuzz: deterministic model check of the streaming manager.
    //
    // A fixed-seed LCG drives a bounded operation sequence (register,
    // unregister, manual unload, camera move, budget change, hostile config
    // write, LOD query) against an independent reference model: a `HashMap`
    // of registered chunks with their payload sizes, plus the load queue,
    // camera and lifetime counters the manager must agree with. After every
    // step the resident set, the charged bytes, the emitted requests and the
    // counters are cross-checked against the model. The corpus is a pure
    // function of the seed, so a failure reproduces exactly.
    //
    // Chunk bounds are hostile (NaN, inverted, infinite, huge, tiny). The
    // camera itself is always finite (non-finite components keep the last
    // finite value), and `f32::min` discards a NaN focus distance, so the
    // effective distance the priority comparator sees is never NaN: the
    // order is total and `HashMap` iteration order cannot leak into it.
    // ------------------------------------------------------------------

    /// LOD tiers of the model check. Distinct radii make camera moves
    /// actually change a chunk's tier.
    const MODEL_HIGH_RADIUS: f32 = 80.0;
    const MODEL_MEDIUM_RADIUS: f32 = 140.0;
    const MODEL_LOW_RADIUS: f32 = 200.0;
    const MODEL_MAX_RADIUS: f32 = 260.0;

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

    /// A float from the hostile end of what public fields can hold.
    fn hostile_float(rng: &mut ModelRng) -> f32 {
        match rng.below(10) {
            0 => f32::NAN,
            1 => f32::INFINITY,
            2 => f32::NEG_INFINITY,
            3 => 3.0e38,
            4 => -3.0e38,
            5 => f32::MIN_POSITIVE,
            6 => -f32::MIN_POSITIVE,
            7 => -1.0,
            8 => 0.0,
            _ => rng.range(-500.0, 500.0),
        }
    }

    /// `clamp` that tolerates inverted or non-finite ranges, written out
    /// independently of the manager helper.
    fn model_clamp(value: f32, a: f32, b: f32) -> f32 {
        let lo = a.min(b);
        let hi = a.max(b);
        if lo.is_nan() || hi.is_nan() {
            value
        } else {
            value.clamp(lo, hi)
        }
    }

    /// Shortest distance from `point` to an AABB (zero when inside).
    fn model_distance(bounds: &AABB, point: Vec3) -> f32 {
        let closest = Vec3::new(
            model_clamp(point.x, bounds.min.x, bounds.max.x),
            model_clamp(point.y, bounds.min.y, bounds.max.y),
            model_clamp(point.z, bounds.min.z, bounds.max.z),
        );
        (point - closest).length()
    }

    /// Whether `point` lies inside the XZ footprint of `bounds`.
    fn model_contains_xz(bounds: &AABB, point: Vec3) -> bool {
        point.x >= bounds.min.x.min(bounds.max.x)
            && point.x <= bounds.min.x.max(bounds.max.x)
            && point.z >= bounds.min.z.min(bounds.max.z)
            && point.z <= bounds.min.z.max(bounds.max.z)
    }

    /// The documented distance ladder, evaluated from a config snapshot.
    fn model_lod(config: &StreamingConfig, distance: f32) -> Option<ChunkLod> {
        if !distance.is_finite() {
            return None;
        }
        let distance = distance.max(0.0);
        if distance <= config.high_lod_radius {
            Some(ChunkLod::High)
        } else if distance <= config.medium_lod_radius {
            Some(ChunkLod::Medium)
        } else if distance <= config.low_lod_radius {
            Some(ChunkLod::Low)
        } else if distance <= config.max_streaming_radius {
            Some(ChunkLod::Impostor)
        } else {
            None
        }
    }

    /// `value` when finite, `fallback` otherwise.
    fn finite_component(value: f32, fallback: f32) -> f32 {
        if value.is_finite() {
            value
        } else {
            fallback
        }
    }

    /// Bitwise bounds equality: `NaN != NaN` under `PartialEq`, but a stored
    /// bound must come back exactly as it went in.
    fn same_bounds(a: &AABB, b: &AABB) -> bool {
        a.min.x.to_bits() == b.min.x.to_bits()
            && a.min.y.to_bits() == b.min.y.to_bits()
            && a.min.z.to_bits() == b.min.z.to_bits()
            && a.max.x.to_bits() == b.max.x.to_bits()
            && a.max.y.to_bits() == b.max.y.to_bits()
            && a.max.z.to_bits() == b.max.z.to_bits()
    }

    /// One registered chunk in the reference model.
    #[derive(Clone)]
    struct ModelChunk {
        memory: usize,
        payload: usize,
        bounds: AABB,
        state: ChunkState,
        current_lod: ChunkLod,
        target_lod: ChunkLod,
        last_accessed: u64,
    }

    impl ModelChunk {
        fn is_resident(&self) -> bool {
            matches!(self.state, ChunkState::Loaded | ChunkState::Active)
        }
    }

    /// Definition fields the manager keeps verbatim when registering.
    struct ModelChunkInit {
        memory: usize,
        payload: usize,
        bounds: AABB,
        target_lod: ChunkLod,
        last_accessed: u64,
    }

    /// The reference model: registered chunks, load queue, camera and the
    /// counters the manager must reproduce. It is written independently of
    /// `StreamingManager`: it knows the documented policy (distance ladder,
    /// FIFO queue, per-frame load limit, eviction priority) but shares no
    /// state machine code with it.
    struct StreamModel {
        config: StreamingConfig,
        max_memory: usize,
        max_loading: usize,
        chunks: HashMap<SectorId, ModelChunk>,
        queue: VecDeque<SectorId>,
        camera: Vec3,
        focus: Vec3,
        desired: HashSet<SectorId>,
        requests: Vec<StreamRequest>,
        loads: u64,
        unloads: u64,
        evictions: u64,
        lod_changes: u64,
    }

    impl StreamModel {
        fn new(config: StreamingConfig, budget: &StreamingBudget) -> Self {
            Self {
                config,
                max_memory: budget.max_memory_bytes,
                max_loading: budget.max_loading_per_frame,
                chunks: HashMap::new(),
                queue: VecDeque::new(),
                camera: Vec3::ZERO,
                focus: Vec3::ZERO,
                desired: HashSet::new(),
                requests: Vec::new(),
                loads: 0,
                unloads: 0,
                evictions: 0,
                lod_changes: 0,
            }
        }

        fn resident(&self) -> HashSet<SectorId> {
            self.chunks
                .iter()
                .filter(|(_, chunk)| chunk.is_resident())
                .map(|(&id, _)| id)
                .collect()
        }

        fn resident_bytes(&self) -> usize {
            self.chunks
                .values()
                .filter(|chunk| chunk.is_resident())
                .fold(0usize, |total, chunk| total.saturating_add(chunk.memory))
        }

        fn resident_payload_bytes(&self) -> usize {
            self.chunks
                .values()
                .filter(|chunk| chunk.is_resident())
                .fold(0usize, |total, chunk| {
                    total.saturating_add(chunk.payload)
                })
        }

        /// Registered ids in a stable order: `HashMap` iteration is
        /// randomized per process, so the corpus must never index it.
        fn sorted_ids(&self) -> Vec<SectorId> {
            let mut ids: Vec<SectorId> = self.chunks.keys().copied().collect();
            ids.sort_unstable();
            ids
        }

        /// Mirrors `unload_chunk`: cancel queued loads, release residency and
        /// emit exactly one `Unload` for a chunk that was resident.
        fn unload(&mut self, id: SectorId) {
            self.queue.retain(|queued| *queued != id);
            if let Some(chunk) = self.chunks.get_mut(&id) {
                let was_resident = chunk.is_resident();
                chunk.state = ChunkState::Unloaded;
                chunk.current_lod = ChunkLod::Impostor;
                if was_resident {
                    self.requests.push(StreamRequest::Unload { id });
                    self.unloads = self.unloads.saturating_add(1);
                }
            }
        }

        /// Mirrors `register_chunk`: a duplicate releases the old residency
        /// first, and the manager owns residency (the definition is reset).
        fn register(&mut self, id: SectorId, init: ModelChunkInit) {
            if self.chunks.contains_key(&id) {
                self.unload(id);
            }
            self.chunks.insert(
                id,
                ModelChunk {
                    memory: init.memory,
                    payload: init.payload,
                    bounds: init.bounds,
                    state: ChunkState::Unloaded,
                    current_lod: ChunkLod::Impostor,
                    target_lod: init.target_lod,
                    last_accessed: init.last_accessed,
                },
            );
        }

        /// Mirrors `unregister_chunk`: typed no-op for an unknown id.
        fn unregister(&mut self, id: SectorId) -> bool {
            if !self.chunks.contains_key(&id) {
                return false;
            }
            self.unload(id);
            self.chunks.remove(&id);
            true
        }

        /// The manager keeps the last finite camera component.
        fn sanitize(&self, camera: Vec3) -> Vec3 {
            Vec3::new(
                finite_component(camera.x, self.camera.x),
                finite_component(camera.y, self.camera.y),
                finite_component(camera.z, self.camera.z),
            )
        }

        fn select_lod(&self, id: SectorId, camera: Vec3) -> Option<ChunkLod> {
            let chunk = self.chunks.get(&id)?;
            let camera = self.sanitize(camera);
            model_lod(&self.config, model_distance(&chunk.bounds, camera))
        }

        /// Mirrors `update`: LOD selection, transitions, stale cancellation,
        /// FIFO loading under the per-frame limit, then eviction.
        fn update(&mut self, camera: Vec3, velocity: Vec3, frame: u64) {
            let camera = self.sanitize(camera);
            self.camera = camera;
            let velocity = Vec3::new(
                finite_component(velocity.x, 0.0),
                finite_component(velocity.y, 0.0),
                finite_component(velocity.z, 0.0),
            );
            let anticipation =
                finite_component(self.config.velocity_anticipation_seconds, 0.0);
            let focus = camera + velocity * anticipation;
            self.focus = focus;

            let mut desired: HashMap<SectorId, (ChunkLod, f32)> = HashMap::new();
            for (&id, chunk) in &self.chunks {
                let dist_camera = model_distance(&chunk.bounds, camera);
                let dist_focus = model_distance(&chunk.bounds, focus);
                let effective = dist_camera.min(dist_focus);
                if let Some(lod) = model_lod(&self.config, effective) {
                    desired.insert(id, (lod, effective));
                }
            }
            self.desired = desired.keys().copied().collect();

            let mut sorted: Vec<(SectorId, ChunkLod, f32)> = desired
                .iter()
                .map(|(&id, &(lod, dist))| (id, lod, dist))
                .collect();
            sorted.sort_by(|a, b| {
                a.2.partial_cmp(&b.2)
                    .unwrap_or(std::cmp::Ordering::Equal)
                    .then(a.0.cmp(&b.0))
            });

            for (id, lod, _) in sorted {
                let chunk = self.chunks.get_mut(&id).expect("desired is registered");
                chunk.target_lod = lod;
                chunk.last_accessed = frame;
                match chunk.state {
                    ChunkState::Unloaded => {
                        chunk.state = ChunkState::Queued;
                        self.queue.push_back(id);
                    }
                    ChunkState::Loaded => {
                        chunk.state = ChunkState::Active;
                        if chunk.current_lod != lod {
                            chunk.current_lod = lod;
                            self.requests.push(StreamRequest::SetLod { id, lod });
                            self.lod_changes = self.lod_changes.saturating_add(1);
                        }
                    }
                    ChunkState::Active if chunk.current_lod != lod => {
                        chunk.current_lod = lod;
                        self.requests.push(StreamRequest::SetLod { id, lod });
                        self.lod_changes = self.lod_changes.saturating_add(1);
                    }
                    _ => {}
                }
            }

            let mut stale: Vec<SectorId> = self
                .chunks
                .iter()
                .filter(|(&id, chunk)| {
                    chunk.state != ChunkState::Unloaded && !desired.contains_key(&id)
                })
                .map(|(&id, _)| id)
                .collect();
            stale.sort_unstable();
            for id in stale {
                self.unload(id);
            }

            let mut loaded = 0usize;
            while loaded < self.max_loading {
                let Some(id) = self.queue.pop_front() else {
                    break;
                };
                if !desired.contains_key(&id) {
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
                        let lod = chunk.current_lod;
                        self.requests.push(StreamRequest::Load { id, lod });
                        self.loads = self.loads.saturating_add(1);
                        loaded += 1;
                    }
                }
            }

            while self.resident_bytes() > self.max_memory {
                let resident = self.resident();
                let mut candidates: Vec<(SectorId, u64, f32, u8)> = resident
                    .iter()
                    .map(|&id| {
                        let chunk = &self.chunks[&id];
                        let protection = if model_contains_xz(&chunk.bounds, self.camera) {
                            2
                        } else if model_contains_xz(&chunk.bounds, self.focus) {
                            1
                        } else {
                            0
                        };
                        (
                            id,
                            chunk.last_accessed,
                            model_distance(&chunk.bounds, self.camera),
                            protection,
                        )
                    })
                    .collect();
                candidates.sort_by(|a, b| {
                    a.3.cmp(&b.3)
                        .then(a.1.cmp(&b.1))
                        .then(b.2.partial_cmp(&a.2).unwrap_or(std::cmp::Ordering::Equal))
                        .then(a.0.cmp(&b.0))
                });
                let Some(&(id, _, _, _)) = candidates.first() else {
                    break;
                };
                self.unload(id);
                self.evictions = self.evictions.saturating_add(1);
            }
        }
    }

    /// Canonical request identity for order-insensitive comparison: the
    /// manager may emit several categories per update, and unload order
    /// within one category is not part of the contract.
    fn request_key(request: &StreamRequest) -> (u8, i32, i32, u8) {
        match *request {
            StreamRequest::Load { id, lod } => (0, id.x, id.z, lod as u8),
            StreamRequest::Unload { id } => (1, id.x, id.z, 0),
            StreamRequest::SetLod { id, lod } => (2, id.x, id.z, lod as u8),
        }
    }

    fn sorted_request_keys(requests: &mut [StreamRequest]) -> Vec<(u8, i32, i32, u8)> {
        requests.sort_by_key(request_key);
        requests.iter().map(request_key).collect()
    }

    /// Everything the manager must agree with after one operation.
    fn check_stream_model(m: &StreamingManager, model: &StreamModel, step: usize) {
        let registered: HashSet<SectorId> = m.chunks.keys().copied().collect();
        let model_registered: HashSet<SectorId> = model.chunks.keys().copied().collect();
        assert_eq!(registered, model_registered, "step {step}: registered set");

        for (&id, expected) in &model.chunks {
            let chunk = m
                .get_chunk(id)
                .unwrap_or_else(|| panic!("step {step}: {id:?} is not registered"));
            assert_eq!(chunk.state, expected.state, "step {step}: state of {id:?}");
            assert_eq!(
                chunk.current_lod, expected.current_lod,
                "step {step}: current lod of {id:?}"
            );
            assert_eq!(
                chunk.target_lod, expected.target_lod,
                "step {step}: target lod of {id:?}"
            );
            assert_eq!(
                chunk.memory_size_bytes, expected.memory,
                "step {step}: memory of {id:?}"
            );
            assert_eq!(
                chunk.last_accessed_frame, expected.last_accessed,
                "step {step}: last access of {id:?}"
            );
            assert_eq!(
                chunk.payload_bytes(),
                expected.payload,
                "step {step}: payload of {id:?}"
            );
            assert!(
                same_bounds(&chunk.bounds, &expected.bounds),
                "step {step}: bounds of {id:?}: {:?} != {:?}",
                chunk.bounds,
                expected.bounds
            );
        }

        let resident: HashSet<SectorId> = m
            .chunks
            .values()
            .filter(|chunk| chunk.is_resident())
            .map(|chunk| chunk.id)
            .collect();
        let model_resident = model.resident();
        assert_eq!(resident, model_resident, "step {step}: resident set");
        assert_eq!(
            m.active_sectors, model_resident,
            "step {step}: active set"
        );
        assert_eq!(
            m.active_chunk_count(),
            model_resident.len(),
            "step {step}: active count"
        );

        let queued: Vec<SectorId> = m.load_queue.iter().copied().collect();
        let model_queued: Vec<SectorId> = model.queue.iter().copied().collect();
        assert_eq!(queued, model_queued, "step {step}: load queue");

        let charged = model.resident_bytes();
        assert_eq!(
            m.budget.current_memory_bytes, charged,
            "step {step}: charged bytes"
        );
        assert_eq!(
            m.budget.max_memory_bytes, model.max_memory,
            "step {step}: budget limit"
        );
        assert_eq!(
            m.budget.max_loading_per_frame, model.max_loading,
            "step {step}: load limit"
        );

        let stats = m.stats();
        assert_eq!(
            stats.resident_chunks,
            model_resident.len(),
            "step {step}: stats resident chunks"
        );
        assert_eq!(
            stats.resident_bytes, charged,
            "step {step}: stats resident bytes"
        );
        assert_eq!(
            stats.resident_payload_bytes,
            model.resident_payload_bytes(),
            "step {step}: stats payload bytes"
        );
        assert_eq!(
            stats.queued_chunks,
            model_queued.len(),
            "step {step}: stats queued"
        );
        assert_eq!(stats.loads, model.loads, "step {step}: loads");
        assert_eq!(stats.unloads, model.unloads, "step {step}: unloads");
        assert_eq!(stats.evictions, model.evictions, "step {step}: evictions");
        assert_eq!(
            stats.lod_changes, model.lod_changes,
            "step {step}: lod changes"
        );
        assert_eq!(
            stats.pending_requests,
            m.pending_requests(),
            "step {step}: pending requests"
        );
    }

    /// Cross-check, then drain and compare the requests the operation emitted.
    fn check_and_drain(m: &mut StreamingManager, model: &mut StreamModel, step: usize) {
        check_stream_model(m, model, step);
        let mut actual = m.drain_requests();
        let mut expected = std::mem::take(&mut model.requests);
        assert_eq!(
            sorted_request_keys(&mut actual),
            sorted_request_keys(&mut expected),
            "step {step}: emitted requests"
        );
        assert!(
            m.drain_requests().is_empty(),
            "step {step}: a second drain must be empty"
        );
    }

    /// A random chunk definition plus the payload bytes it carries.
    fn random_world_chunk(rng: &mut ModelRng, id: SectorId) -> (WorldChunk, usize) {
        // Finite bounds only (see the section comment): NaN, inverted,
        // negative and huge are fair game.
        let sector_size = [
            100.0f32,
            100.0,
            100.0,
            50.0,
            250.0,
            0.0,
            -100.0,
            1.0e37,
            -1.0e37,
            f32::INFINITY,
            f32::NEG_INFINITY,
            f32::NAN,
        ][rng.below(12)];
        let min_y = [
            -10.0f32,
            0.0,
            -1.0e37,
            f32::NEG_INFINITY,
            f32::NAN,
        ][rng.below(5)];
        let max_y = [10.0f32, 0.0, 1.0e37, f32::INFINITY, f32::NAN][rng.below(5)];
        let memory = [
            0usize,
            1,
            7,
            50,
            100,
            100,
            150,
            1_000,
            100_000,
            usize::MAX / 3,
            usize::MAX,
        ][rng.below(11)];
        let mut chunk = WorldChunk::new(id, sector_size, min_y, max_y, memory);
        let bounds = chunk.bounds;
        let mut payload = 0usize;
        if rng.chance(70) {
            let len = rng.below(40);
            chunk.add_geometry(GeometryPayload::new(rng.next_u32(), bounds, vec![0xAB; len]));
            payload = payload.saturating_add(len);
        }
        if rng.chance(50) {
            let len = rng.below(30);
            chunk.add_collider(ColliderPayload::new(rng.next_u32(), bounds, vec![0xCD; len]));
            payload = payload.saturating_add(len);
        }
        // Residency is owned by the manager: a definition may claim any
        // state, and the register pin must reset it.
        if rng.chance(25) {
            chunk.state = [
                ChunkState::Loaded,
                ChunkState::Active,
                ChunkState::Queued,
                ChunkState::Loading,
                ChunkState::Unloading,
            ][rng.below(5)];
            chunk.current_lod =
                [ChunkLod::High, ChunkLod::Medium, ChunkLod::Low, ChunkLod::Impostor]
                    [rng.below(4)];
            chunk.target_lod = [ChunkLod::High, ChunkLod::Impostor][rng.below(2)];
            chunk.last_accessed_frame = rng.next_u32() as u64;
        }
        (chunk, payload)
    }

    fn random_stream_camera(rng: &mut ModelRng) -> Vec3 {
        match rng.below(10) {
            0 => Vec3::new(f32::NAN, rng.range(-10.0, 10.0), rng.range(-40.0, 200.0)),
            1 => Vec3::new(f32::INFINITY, 0.0, f32::NEG_INFINITY),
            2 => Vec3::new(1.0e38, -1.0e38, 1.0e38),
            3 => Vec3::new(-1.0e38, 0.0, -1.0e38),
            _ => Vec3::new(
                rng.range(-100.0, 400.0),
                rng.range(-50.0, 50.0),
                rng.range(-100.0, 400.0),
            ),
        }
    }

    fn random_stream_velocity(rng: &mut ModelRng) -> Vec3 {
        match rng.below(10) {
            0 => Vec3::new(f32::NAN, f32::INFINITY, f32::NEG_INFINITY),
            1 => Vec3::new(3.0e38, -3.0e38, 3.0e38),
            2 => Vec3::new(-1.0e38, 1.0e38, -1.0e38),
            _ => Vec3::new(
                rng.range(-50.0, 50.0),
                rng.range(-10.0, 10.0),
                rng.range(-50.0, 50.0),
            ),
        }
    }

    fn random_budget(rng: &mut ModelRng) -> usize {
        match rng.below(10) {
            0 => 0,
            1 => 1,
            2 => 50,
            3 => 100,
            4 => 150,
            5 => 250,
            6 => 1_000,
            7 => usize::MAX / 2,
            8 => usize::MAX,
            _ => rng.below(500),
        }
    }

    fn random_loading_limit(rng: &mut ModelRng) -> usize {
        [0usize, 1, 2, 3, 8, 64, usize::MAX][rng.below(7)]
    }

    #[derive(Default)]
    struct StreamCounts {
        registers: usize,
        replacements: usize,
        resident_unregisters: usize,
        queued_unregisters: usize,
        unknown_unregisters: usize,
        updates: usize,
        hostile_cameras: usize,
        budget_changes: usize,
        zero_budget: usize,
        tiny_budget: usize,
        huge_budget: usize,
        config_writes: usize,
        lod_queries: usize,
        manual_unloads: usize,
        empty_drains: usize,
    }

    #[test]
    fn streaming_manager_matches_reference_model() {
        const STEPS: usize = 600;

        let mut rng = ModelRng::new(0x5EED_5EED_1234_ABCD);
        let sectors = [
            SectorId::new(0, 0),
            SectorId::new(0, 1),
            SectorId::new(1, 0),
            SectorId::new(1, 2),
            SectorId::new(2, 1),
            SectorId::new(3, 0),
        ];
        let config = StreamingConfig {
            sector_size: 100.0,
            high_lod_radius: MODEL_HIGH_RADIUS,
            medium_lod_radius: MODEL_MEDIUM_RADIUS,
            low_lod_radius: MODEL_LOW_RADIUS,
            max_streaming_radius: MODEL_MAX_RADIUS,
            velocity_anticipation_seconds: 0.0,
        };
        let budget = StreamingBudget {
            max_memory_bytes: 1_000,
            current_memory_bytes: 0,
            max_loading_per_frame: 8,
        };
        let mut m = StreamingManager::new(config.clone(), budget.clone());
        let mut model = StreamModel::new(config, &budget);
        let mut counts = StreamCounts::default();
        let mut frame = 0u64;

        for step in 0..STEPS {
            let mut updated = false;
            match rng.below(100) {
                0..=17 => {
                    // Bias towards an existing id so replacement (with a
                    // different payload and memory size) is common.
                    let id = if !model.chunks.is_empty() && rng.chance(35) {
                        let ids = model.sorted_ids();
                        ids[rng.below(ids.len())]
                    } else {
                        sectors[rng.below(sectors.len())]
                    };
                    let (chunk, payload) = random_world_chunk(&mut rng, id);
                    let init = ModelChunkInit {
                        memory: chunk.memory_size_bytes,
                        payload,
                        bounds: chunk.bounds,
                        target_lod: chunk.target_lod,
                        last_accessed: chunk.last_accessed_frame,
                    };
                    let replaced = model.chunks.contains_key(&id);
                    m.register_chunk(chunk);
                    model.register(id, init);
                    counts.registers += 1;
                    if replaced {
                        counts.replacements += 1;
                    }
                }
                18..=26 => {
                    if model.chunks.is_empty() || rng.chance(20) {
                        let unknown = SectorId::new(9, 9);
                        assert!(m.unregister_chunk(unknown).is_none());
                        assert!(!model.unregister(unknown));
                        counts.unknown_unregisters += 1;
                    } else {
                        let ids = model.sorted_ids();
                        let id = ids[rng.below(ids.len())];
                        let was_resident = model.resident().contains(&id);
                        let was_queued = model.queue.contains(&id);
                        assert!(m.unregister_chunk(id).is_some(), "registered {id:?}");
                        assert!(model.unregister(id), "model knew {id:?}");
                        assert!(m.get_chunk(id).is_none());
                        if was_resident {
                            counts.resident_unregisters += 1;
                        }
                        if was_queued {
                            counts.queued_unregisters += 1;
                        }
                        // Releases exactly once: a second unregister is a
                        // typed no-op that neither requests nor charges.
                        let requests = m.pending_requests();
                        let bytes = m.budget.current_memory_bytes;
                        assert!(m.unregister_chunk(id).is_none());
                        assert_eq!(m.pending_requests(), requests);
                        assert_eq!(m.budget.current_memory_bytes, bytes);
                    }
                }
                27..=49 => {
                    // Half the moves aim at a registered chunk at a tier
                    // boundary, so resident chunks actually change LOD; the
                    // rest are hostile or far teleports.
                    let camera = if rng.chance(45) && !model.chunks.is_empty() {
                        let ids = model.sorted_ids();
                        let chunk = &model.chunks[&ids[rng.below(ids.len())]];
                        let center = (chunk.bounds.min + chunk.bounds.max) * 0.5;
                        let offset = [
                            0.0f32,
                            MODEL_HIGH_RADIUS + 10.0,
                            MODEL_MEDIUM_RADIUS + 10.0,
                            MODEL_LOW_RADIUS + 10.0,
                            MODEL_MAX_RADIUS + 10.0,
                        ][rng.below(5)];
                        Vec3::new(center.x + offset, rng.range(-10.0, 10.0), center.z)
                    } else {
                        random_stream_camera(&mut rng)
                    };
                    let velocity = random_stream_velocity(&mut rng);
                    if !camera.x.is_finite()
                        || !camera.y.is_finite()
                        || !camera.z.is_finite()
                    {
                        counts.hostile_cameras += 1;
                    }
                    m.update(camera, velocity, frame);
                    model.update(camera, velocity, frame);
                    frame += 1;
                    counts.updates += 1;
                    updated = true;
                }
                50..=59 => {
                    // Budget change, then an update so the new limit is
                    // enforced (a caller lowering it must update).
                    let limit = random_budget(&mut rng);
                    let loading = random_loading_limit(&mut rng);
                    m.budget.max_memory_bytes = limit;
                    m.budget.max_loading_per_frame = loading;
                    model.max_memory = limit;
                    model.max_loading = loading;
                    if limit == 0 {
                        counts.zero_budget += 1;
                    } else if limit < 100 {
                        counts.tiny_budget += 1;
                    } else if limit == usize::MAX {
                        counts.huge_budget += 1;
                    }
                    let camera = model.camera;
                    m.update(camera, Vec3::ZERO, frame);
                    model.update(camera, Vec3::ZERO, frame);
                    frame += 1;
                    counts.budget_changes += 1;
                    updated = true;
                }
                60..=69 => {
                    // Hostile public-field config writes, with occasional
                    // restores to the sane ladder so LOD selection keeps
                    // producing tiers.
                    let value = if rng.chance(40) {
                        [
                            MODEL_HIGH_RADIUS,
                            MODEL_MEDIUM_RADIUS,
                            MODEL_LOW_RADIUS,
                            MODEL_MAX_RADIUS,
                        ][rng.below(4)]
                    } else {
                        hostile_float(&mut rng)
                    };
                    match rng.below(6) {
                        0 => {
                            m.config.high_lod_radius = value;
                            model.config.high_lod_radius = value;
                        }
                        1 => {
                            m.config.medium_lod_radius = value;
                            model.config.medium_lod_radius = value;
                        }
                        2 => {
                            m.config.low_lod_radius = value;
                            model.config.low_lod_radius = value;
                        }
                        3 => {
                            m.config.max_streaming_radius = value;
                            model.config.max_streaming_radius = value;
                        }
                        4 => {
                            m.config.sector_size = value;
                            model.config.sector_size = value;
                        }
                        _ => {
                            m.config.velocity_anticipation_seconds = value;
                            model.config.velocity_anticipation_seconds = value;
                        }
                    }
                    counts.config_writes += 1;
                }
                70..=79 => {
                    // LOD queries: camera-only selection and the bare ladder.
                    let id = if model.chunks.is_empty() {
                        SectorId::new(0, 0)
                    } else {
                        let ids = model.sorted_ids();
                        ids[rng.below(ids.len())]
                    };
                    let camera = random_stream_camera(&mut rng);
                    assert_eq!(
                        m.select_lod(id, camera),
                        model.select_lod(id, camera),
                        "step {step}: select_lod"
                    );
                    let distance = hostile_float(&mut rng);
                    assert_eq!(
                        m.determine_lod(distance),
                        model_lod(&model.config, distance),
                        "step {step}: determine_lod({distance})"
                    );
                    counts.lod_queries += 1;
                }
                80..=88 => {
                    if !model.chunks.is_empty() {
                        let ids = model.sorted_ids();
                        let id = ids[rng.below(ids.len())];
                        m.unload_chunk(id);
                        model.unload(id);
                        counts.manual_unloads += 1;
                    }
                }
                _ => {
                    // The request queue was drained after the last step.
                    assert!(m.drain_requests().is_empty());
                    counts.empty_drains += 1;
                }
            }

            if updated {
                assert!(
                    m.budget.current_memory_bytes <= m.budget.max_memory_bytes,
                    "step {step}: the budget is exceeded after update"
                );
                let resident = model.resident();
                assert!(
                    resident.is_subset(&model.desired),
                    "step {step}: resident chunk outside the desired set"
                );
                let desired_bytes = model.desired.iter().fold(0usize, |total, id| {
                    total.saturating_add(model.chunks[id].memory)
                });
                if desired_bytes <= model.max_memory && model.max_loading >= model.chunks.len()
                {
                    assert_eq!(
                        resident, model.desired,
                        "step {step}: the budget fits every desired chunk"
                    );
                }
            }

            check_and_drain(&mut m, &mut model, step);
        }

        assert!(counts.registers > 0);
        assert!(
            counts.replacements > 0,
            "the corpus must re-register an existing id"
        );
        assert!(counts.resident_unregisters > 0);
        assert!(counts.queued_unregisters > 0);
        assert!(counts.unknown_unregisters > 0);
        assert!(counts.updates > 0);
        assert!(counts.hostile_cameras > 0);
        assert!(counts.budget_changes > 0);
        assert!(counts.zero_budget > 0);
        assert!(counts.tiny_budget > 0);
        assert!(counts.huge_budget > 0);
        assert!(counts.config_writes > 0);
        assert!(counts.lod_queries > 0);
        assert!(counts.manual_unloads > 0);
        assert!(counts.empty_drains > 0);
        assert!(model.loads > 0, "the corpus must load chunks");
        assert!(model.unloads > 0, "the corpus must unload chunks");
        assert!(model.evictions > 0, "the corpus must force evictions");
        assert!(model.lod_changes > 0, "the corpus must change LODs");

        println!(
            "streaming model check: {STEPS} steps, {} registers ({} replacements), \
             {} unregisters ({} resident / {} queued / {} unknown), {} updates \
             ({} hostile cameras), {} budget changes ({} zero / {} tiny / {} huge), \
             {} config writes, {} LOD queries, {} manual unloads, {} empty drains; \
             loads={} unloads={} evictions={} lod_changes={}",
            counts.registers,
            counts.replacements,
            counts.resident_unregisters
                + counts.queued_unregisters
                + counts.unknown_unregisters,
            counts.resident_unregisters,
            counts.queued_unregisters,
            counts.unknown_unregisters,
            counts.updates,
            counts.hostile_cameras,
            counts.budget_changes,
            counts.zero_budget,
            counts.tiny_budget,
            counts.huge_budget,
            counts.config_writes,
            counts.lod_queries,
            counts.manual_unloads,
            counts.empty_drains,
            model.loads,
            model.unloads,
            model.evictions,
            model.lod_changes,
        );
    }
}
