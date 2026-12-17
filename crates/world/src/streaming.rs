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
        if !distance.is_finite() {
            return None;
        }
        let distance = distance.max(0.0);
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
}
