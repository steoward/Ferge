//! Sector streaming for the Prologue level.
//!
//! [`WorldStream`] partitions the level's static batches and box colliders into
//! [`SectorId`] chunks, feeds them to `ow_world`'s [`StreamingManager`] and
//! answers "is this sector resident?" for the renderer and the collision world.
//! It owns the policy the streaming crate leaves to its caller: how a level is
//! cut into sectors, what a chunk costs, and which handle a payload carries.
//!
//! # Payloads
//!
//! The Prologue keeps its meshes and colliders in [`Level`], so a streamed
//! payload carries the *handle* of the level-owned object (its index in
//! `Level::batches` / `Level::colliders`) together with its world bounds, not a
//! second copy of the bytes. A chunk's `memory_size_bytes` charges its share of
//! everything it references. A payload of `cost` bytes spanning `s` sectors is
//! charged `max(ceil(cost / s), PAYLOAD_OVERHEAD_BYTES)` in each: a rounded-up
//! split, deliberately not the exact `cost / s`. Summed over the `s` sectors
//! the total lies in `[cost, cost + s * PAYLOAD_OVERHEAD_BYTES]`:
//!
//! - Lower bound: every sector pays at least `ceil(cost / s) >= cost / s`, so
//!   the total is at least `cost`.
//! - Upper bound: `ceil(cost / s) <= (cost + s - 1) / s`, so when the ceiling
//!   dominates the total is at most `cost + s - 1`, and otherwise it is
//!   `s * PAYLOAD_OVERHEAD_BYTES`. Both are at most
//!   `cost + s * PAYLOAD_OVERHEAD_BYTES`, because `cost >= 0` and
//!   `PAYLOAD_OVERHEAD_BYTES >= 1`.
//!
//! Eviction therefore sees at least the real cost, and over-charges by at most
//! one minimum charge per shared sector. Payloads are registered in every
//! sector their XZ bounds overlap, so geometry and colliders stay queryable
//! while *any* sector they touch is resident.
//!
//! # Hostile input
//!
//! Residency follows the streaming crate's documented policy; this module only
//! adds what sector bookkeeping needs:
//!
//! - A non-finite camera component keeps the last finite camera position and
//!   never unloads the world ([`StreamingManager::update`]).
//! - A zero memory budget keeps nothing resident, the camera sector included.
//! - Re-registering a sector releases its previous charge before the new
//!   definition is inserted, so duplicate registration neither leaks nor
//!   double-counts budget bytes. A level reload unregisters every owned sector
//!   first, so definitions from an older level never accumulate.
//! - A `sector_size` that is zero, negative or non-finite falls back to
//!   [`DEFAULT_SECTOR_SIZE`]; a payload whose XZ span would cover more than
//!   [`MAX_SECTORS_PER_PAYLOAD`] sectors degrades to the single sector holding
//!   its centre instead of allocating a huge grid.

use std::collections::{BTreeMap, BTreeSet};

use ow_math::Vec3;
use ow_physics::AABB;
use ow_world::streaming::{
    ChunkLod, ColliderPayload, GeometryPayload, SectorId, StreamRequest, StreamingBudget,
    StreamingConfig, StreamingManager, StreamingStats, WorldChunk,
};

use crate::camera::CameraRig;
use crate::geom::MeshBuf;
use crate::level::{BoxCollider, Level, StaticBatch};

/// Sector edge used when the configured `sector_size` is unusable, and the
/// edge [`WorldStream::for_level`] ships with.
///
/// 100 m keeps the roughly 660 m Prologue in a few dozen sectors: fine enough
/// that a sector can actually unload, coarse enough that the streaming manager
/// is not asked to track thousands of mostly-empty chunks.
pub const DEFAULT_SECTOR_SIZE: f32 = 100.0;

/// Upper bound on the number of sectors one batch or collider may register
/// into.
///
/// A payload whose XZ span exceeds this degrades to the single sector holding
/// its centre, so hostile or corrupted geometry cannot make registration
/// allocate an unbounded chunk grid. Real Prologue geometry spans at most a
/// few dozen sectors.
pub const MAX_SECTORS_PER_PAYLOAD: usize = 1024;

/// Sector coordinates saturate here, keeping the integer grid maths bounded
/// for coordinates near the `f32` limits.
const MAX_SECTOR_COORD: i32 = 1_000_000;

/// Bytes charged to a chunk for its own bookkeeping (`WorldChunk` fields and
/// the payload vectors).
const CHUNK_OVERHEAD_BYTES: usize = 64;

/// Minimum bytes charged for one referenced payload, so a chunk that
/// references many cheap objects still costs something.
///
/// It is also the most the rounded-up split in [`payload_share`] can
/// over-charge per sector; see the module docs for the bound.
const PAYLOAD_OVERHEAD_BYTES: usize = 8;

/// Camera-driven residency for one Prologue level.
///
/// The stream is a pure headless object: it never touches GL or the mission
/// state. The game drives it once per frame with the camera pose and the
/// player's velocity, drains the [`StreamRequest`] queue to mirror load/unload
/// in the renderer and the physics world, and asks the resident queries from
/// this module when it builds a frame or a collision query.
pub struct WorldStream {
    manager: StreamingManager,
    /// Sectors owned by the latest [`WorldStream::register_level`].
    ///
    /// A reload unregisters every sector in this set before the new plan is
    /// inserted, so it is exactly the set of definitions the stream owns (and
    /// the authority on which chunks belong to the current level when
    /// answering resident queries).
    registered_sectors: BTreeSet<SectorId>,
}

impl WorldStream {
    /// Creates an empty stream.
    ///
    /// An unusable `sector_size` (zero, negative, NaN or infinite) is replaced
    /// by [`DEFAULT_SECTOR_SIZE`] before it reaches the streaming manager, so
    /// sector ids stay well defined.
    pub fn new(mut config: StreamingConfig, budget: StreamingBudget) -> Self {
        config.sector_size = sanitize_sector_size(config.sector_size);
        Self {
            manager: StreamingManager::new(config, budget),
            registered_sectors: BTreeSet::new(),
        }
    }

    /// Creates a stream for `level` with the shipped configuration
    /// ([`DEFAULT_SECTOR_SIZE`] sectors, the streaming crate's default radii)
    /// and the default 512 MB budget.
    ///
    /// At that budget the whole Prologue fits in memory, so residency never
    /// changes what is drawn: the level only starts unloading when a caller
    /// lowers the budget (or the level grows past it).
    pub fn for_level(level: &Level) -> Self {
        let config = StreamingConfig {
            sector_size: DEFAULT_SECTOR_SIZE,
            ..StreamingConfig::default()
        };
        let mut stream = Self::new(config, StreamingBudget::default());
        stream.register_level(level);
        stream
    }

    /// Sector edge in metres, always finite and positive.
    pub fn sector_size(&self) -> f32 {
        self.manager.config.sector_size
    }

    /// Sector containing `pos` on the XZ plane.
    ///
    /// Non-finite components resolve to the origin sector instead of
    /// propagating a NaN id.
    pub fn sector_of(&self, pos: Vec3) -> SectorId {
        SectorId::new(
            sector_index(pos.x, self.sector_size()),
            sector_index(pos.z, self.sector_size()),
        )
    }

    /// Replaces the registered level content.
    ///
    /// Every static batch and collider is binned into the sectors its XZ
    /// bounds overlap. The reload is a removal followed by a registration:
    /// every sector this stream owns is unregistered first, which releases a
    /// resident chunk's charge exactly once (emitting its
    /// [`StreamRequest::Unload`]) and cancels a queued load, and only then are
    /// the new definitions inserted. The manager therefore never holds a
    /// definition from an older level, no matter how many reloads a long
    /// session sees, and the resident set and budget accounting after a reload
    /// are exactly those of a freshly built stream.
    pub fn register_level(&mut self, level: &Level) {
        let planned = plan_level(level, self.sector_size());
        for id in std::mem::take(&mut self.registered_sectors) {
            let removed = self.manager.unregister_chunk(id);
            debug_assert!(removed.is_some(), "owned sector {id:?} must be registered");
        }
        let sectors: BTreeSet<SectorId> = planned.keys().copied().collect();
        for chunk in planned.into_values() {
            self.manager.register_chunk(chunk);
        }
        self.registered_sectors = sectors;
    }

    /// Advances streaming for one frame from a camera position and velocity.
    ///
    /// Delegates to [`StreamingManager::update`], which sanitises hostile
    /// poses, selects LOD per sector and enforces the memory budget.
    pub fn update(&mut self, camera_pos: Vec3, velocity: Vec3, frame: u64) {
        self.manager.update(camera_pos, velocity, frame);
    }

    /// [`Self::update`] straight from the gameplay camera.
    pub fn update_from_camera(&mut self, camera: &CameraRig, velocity: Vec3, frame: u64) {
        self.update(camera.view().pos, velocity, frame);
    }

    /// Load, unload and LOD transitions produced since the last drain.
    ///
    /// This is the queue the renderer and the physics world mirror; a headless
    /// caller may ignore it.
    pub fn drain_requests(&mut self) -> Vec<StreamRequest> {
        self.manager.drain_requests()
    }

    /// Residency, budget and lifetime counters.
    pub fn stats(&self) -> StreamingStats {
        self.manager.stats()
    }

    /// Number of chunk definitions currently registered with the streaming
    /// manager.
    ///
    /// This is the manager's own `total_chunks`; after
    /// [`Self::register_level`] it equals the number of sectors in the latest
    /// level plan, and repeated level reloads must not grow it.
    pub fn registered_chunk_count(&self) -> usize {
        self.manager.total_chunks()
    }

    /// The underlying manager, for LOD selection helpers and diagnostics.
    pub fn manager(&self) -> &StreamingManager {
        &self.manager
    }

    /// Changes the memory ceiling; the next [`Self::update`] enforces it.
    pub fn set_memory_budget(&mut self, max_memory_bytes: usize) {
        self.manager.budget.max_memory_bytes = max_memory_bytes;
    }

    /// The registered chunk for `id`, resident or not.
    pub fn chunk(&self, id: SectorId) -> Option<&WorldChunk> {
        self.manager.get_chunk(id)
    }

    /// Whether `id` is currently resident (`Loaded` or `Active`).
    pub fn is_resident(&self, id: SectorId) -> bool {
        self.manager
            .get_chunk(id)
            .is_some_and(WorldChunk::is_resident)
    }

    /// The chunk for `id` only while it is resident.
    pub fn resident_chunk(&self, id: SectorId) -> Option<&WorldChunk> {
        self.manager
            .get_chunk(id)
            .filter(|chunk| chunk.is_resident())
    }

    /// Current LOD of a resident sector.
    pub fn lod_of(&self, id: SectorId) -> Option<ChunkLod> {
        self.resident_chunk(id).map(|chunk| chunk.current_lod)
    }

    /// Resident sectors, sorted.
    pub fn resident_sectors(&self) -> Vec<SectorId> {
        self.resident_chunks().map(|chunk| chunk.id).collect()
    }

    /// Handles of every batch referenced by a resident sector, sorted and
    /// deduplicated across sectors.
    pub fn resident_batch_ids(&self) -> Vec<u32> {
        let mut ids = BTreeSet::new();
        for chunk in self.resident_chunks() {
            ids.extend(chunk.geometry.iter().map(|payload| payload.mesh_id));
        }
        ids.into_iter().collect()
    }

    /// Handles of every collider referenced by a resident sector, sorted and
    /// deduplicated across sectors.
    pub fn resident_collider_ids(&self) -> Vec<u32> {
        let mut ids = BTreeSet::new();
        for chunk in self.resident_chunks() {
            ids.extend(chunk.colliders.iter().map(|payload| payload.body_id));
        }
        ids.into_iter().collect()
    }

    /// Whether batch `batch` is referenced by any resident sector.
    pub fn batch_resident(&self, batch: usize) -> bool {
        let Ok(handle) = u32::try_from(batch) else {
            return false;
        };
        self.resident_chunks().any(|chunk| {
            chunk
                .geometry
                .iter()
                .any(|payload| payload.mesh_id == handle)
        })
    }

    /// Whether collider `collider` is referenced by any resident sector.
    pub fn collider_resident(&self, collider: usize) -> bool {
        let Ok(handle) = u32::try_from(collider) else {
            return false;
        };
        self.resident_chunks().any(|chunk| {
            chunk
                .colliders
                .iter()
                .any(|payload| payload.body_id == handle)
        })
    }

    /// Resident batches, resolved against the level they were registered from.
    ///
    /// Out-of-range handles (querying a different level than the one that was
    /// registered) are skipped.
    pub fn resident_batches<'a>(&self, level: &'a Level) -> Vec<&'a StaticBatch> {
        self.resident_batch_ids()
            .into_iter()
            .filter_map(|id| level.batches.get(id as usize))
            .collect()
    }

    /// Resident colliders, resolved against the level they were registered
    /// from.
    pub fn resident_colliders<'a>(&self, level: &'a Level) -> Vec<&'a BoxCollider> {
        self.resident_collider_ids()
            .into_iter()
            .filter_map(|id| level.colliders.get(id as usize))
            .collect()
    }

    /// Resident batch handles paired with the best (most detailed) LOD among
    /// the resident sectors that reference them.
    ///
    /// A batch spanning several sectors can be resident at different LODs; the
    /// renderer draws it once, at the most detailed tier.
    pub fn resident_batch_lods(&self) -> Vec<(u32, ChunkLod)> {
        let mut best: BTreeMap<u32, ChunkLod> = BTreeMap::new();
        for chunk in self.resident_chunks() {
            let lod = chunk.current_lod;
            for payload in &chunk.geometry {
                best.entry(payload.mesh_id)
                    .and_modify(|current| *current = (*current).min(lod))
                    .or_insert(lod);
            }
        }
        best.into_iter().collect()
    }

    fn resident_chunks(&self) -> impl Iterator<Item = &WorldChunk> {
        self.registered_sectors
            .iter()
            .filter_map(|&id| self.resident_chunk(id))
    }
}

/// One level-owned object queued for sector registration.
struct PlannedPayload {
    /// Index of the object in its level vector.
    handle: u32,
    bounds: AABB,
    sectors: Vec<SectorId>,
    /// Resident cost of the whole object in bytes.
    cost: usize,
}

/// Bins every batch and collider of `level` into sector chunks.
fn plan_level(level: &Level, sector_size: f32) -> BTreeMap<SectorId, WorldChunk> {
    let (min_y, max_y) = chunk_vertical_bounds(level);
    let mut chunks: BTreeMap<SectorId, WorldChunk> = BTreeMap::new();

    for (index, batch) in level.batches.iter().enumerate() {
        let Some(bounds) = mesh_aabb(&batch.mesh) else {
            // An empty (or entirely non-finite) batch has nothing to draw and
            // owns no sector.
            continue;
        };
        let Some(payload) = planned_payload(
            index,
            bounds,
            mesh_bytes(&batch.mesh),
            sector_size,
            level.bounds_min,
            level.bounds_max,
        ) else {
            continue;
        };
        let share = payload_share(&payload);
        for &id in &payload.sectors {
            let chunk = chunk_entry(&mut chunks, id, sector_size, min_y, max_y);
            chunk.add_geometry(GeometryPayload::new(
                payload.handle,
                payload.bounds,
                Vec::new(),
            ));
            chunk.memory_size_bytes = chunk.memory_size_bytes.saturating_add(share);
        }
    }

    for (index, collider) in level.colliders.iter().enumerate() {
        let Some(bounds) = collider_bounds(collider) else {
            continue;
        };
        let Some(payload) = planned_payload(
            index,
            bounds,
            std::mem::size_of::<BoxCollider>(),
            sector_size,
            level.bounds_min,
            level.bounds_max,
        ) else {
            continue;
        };
        let share = payload_share(&payload);
        for &id in &payload.sectors {
            let chunk = chunk_entry(&mut chunks, id, sector_size, min_y, max_y);
            chunk.add_collider(ColliderPayload::new(
                payload.handle,
                payload.bounds,
                Vec::new(),
            ));
            chunk.memory_size_bytes = chunk.memory_size_bytes.saturating_add(share);
        }
    }

    chunks
}

/// Builds one payload description, or `None` when its handle does not fit the
/// payload id type.
fn planned_payload(
    index: usize,
    bounds: AABB,
    cost: usize,
    sector_size: f32,
    level_min: Vec3,
    level_max: Vec3,
) -> Option<PlannedPayload> {
    let handle = u32::try_from(index).ok()?;
    let sectors = sectors_covering(&bounds, sector_size, level_min, level_max);
    Some(PlannedPayload {
        handle,
        bounds,
        sectors,
        cost,
    })
}

/// The bytes one sector is charged for a payload it shares with others.
///
/// The split rounds up and keeps a minimum,
/// `max(ceil(cost / sectors), PAYLOAD_OVERHEAD_BYTES)`, so the sectors' total
/// never under-charges the payload: it lies in
/// `[cost, cost + sectors * PAYLOAD_OVERHEAD_BYTES]` (see the module docs).
fn payload_share(payload: &PlannedPayload) -> usize {
    let sectors = payload.sectors.len().max(1);
    payload
        .cost
        .div_ceil(sectors)
        .max(PAYLOAD_OVERHEAD_BYTES)
}

/// The chunk for `id`, created on first use with the level's vertical extent.
fn chunk_entry(
    chunks: &mut BTreeMap<SectorId, WorldChunk>,
    id: SectorId,
    sector_size: f32,
    min_y: f32,
    max_y: f32,
) -> &mut WorldChunk {
    chunks
        .entry(id)
        .or_insert_with(|| WorldChunk::new(id, sector_size, min_y, max_y, CHUNK_OVERHEAD_BYTES))
}

/// Sector edge, falling back to [`DEFAULT_SECTOR_SIZE`] for unusable values.
fn sanitize_sector_size(sector_size: f32) -> f32 {
    if sector_size.is_finite() && sector_size > 0.0 {
        sector_size
    } else {
        DEFAULT_SECTOR_SIZE
    }
}

/// Vertical extent of every sector chunk, taken from the level envelope.
fn chunk_vertical_bounds(level: &Level) -> (f32, f32) {
    let mut min = level.bounds_min.y;
    let mut max = level.bounds_max.y;
    if !min.is_finite() {
        min = -100.0;
    }
    if !max.is_finite() {
        max = 100.0;
    }
    if min > max {
        std::mem::swap(&mut min, &mut max);
    }
    (min, max)
}

/// World-space AABB of a mesh's finite vertex positions.
fn mesh_aabb(mesh: &MeshBuf) -> Option<AABB> {
    let mut min = Vec3::splat(f32::INFINITY);
    let mut max = Vec3::splat(f32::NEG_INFINITY);
    for vertex in &mesh.verts {
        let p = vertex.position;
        if !finite(p) {
            continue;
        }
        min = Vec3::new(min.x.min(p.x), min.y.min(p.y), min.z.min(p.z));
        max = Vec3::new(max.x.max(p.x), max.y.max(p.y), max.z.max(p.z));
    }
    (min.x <= max.x && min.y <= max.y && min.z <= max.z).then_some(AABB::new(min, max))
}

/// Bytes of the mesh's vertex and index buffers.
fn mesh_bytes(mesh: &MeshBuf) -> usize {
    std::mem::size_of_val(mesh.verts.as_slice())
        .saturating_add(std::mem::size_of_val(mesh.indices.as_slice()))
}

/// Ordered world-space AABB of a box collider, or `None` when it is poisoned.
fn collider_bounds(collider: &BoxCollider) -> Option<AABB> {
    let lo = collider.min();
    let hi = collider.max();
    if !finite(lo) || !finite(hi) {
        return None;
    }
    Some(AABB::new(
        Vec3::new(lo.x.min(hi.x), lo.y.min(hi.y), lo.z.min(hi.z)),
        Vec3::new(lo.x.max(hi.x), lo.y.max(hi.y), lo.z.max(hi.z)),
    ))
}

fn finite(v: Vec3) -> bool {
    v.x.is_finite() && v.y.is_finite() && v.z.is_finite()
}

/// Sectors whose XZ footprint the payload bounds overlap.
fn sectors_covering(
    bounds: &AABB,
    sector_size: f32,
    level_min: Vec3,
    level_max: Vec3,
) -> Vec<SectorId> {
    let (min, max) = clamp_to_level(bounds, level_min, level_max);
    let (x0, x1) = sector_span(min.x, max.x, sector_size);
    let (z0, z1) = sector_span(min.z, max.z, sector_size);
    let count =
        (i64::from(x1) - i64::from(x0) + 1).saturating_mul(i64::from(z1) - i64::from(z0) + 1);
    if count > MAX_SECTORS_PER_PAYLOAD as i64 {
        let center = midpoint(bounds.min, bounds.max);
        return vec![SectorId::new(
            sector_index(center.x, sector_size),
            sector_index(center.z, sector_size),
        )];
    }
    let mut out = Vec::with_capacity(count.max(0) as usize);
    for x in x0..=x1 {
        for z in z0..=z1 {
            out.push(SectorId::new(x, z));
        }
    }
    out
}

/// Clips a payload AABB to the level envelope on each axis it can trust.
///
/// The envelope is the documented authority on where the level ends, so
/// geometry outside it is registered at the nearest edge sector.
fn clamp_to_level(bounds: &AABB, level_min: Vec3, level_max: Vec3) -> (Vec3, Vec3) {
    let axis = |lo: f32, hi: f32, level_lo: f32, level_hi: f32| {
        if !level_lo.is_finite() || !level_hi.is_finite() || level_lo > level_hi {
            return (lo, hi);
        }
        (lo.clamp(level_lo, level_hi), hi.clamp(level_lo, level_hi))
    };
    let (min_x, max_x) = axis(bounds.min.x, bounds.max.x, level_min.x, level_max.x);
    let (min_z, max_z) = axis(bounds.min.z, bounds.max.z, level_min.z, level_max.z);
    (
        Vec3::new(min_x, bounds.min.y, min_z),
        Vec3::new(max_x, bounds.max.y, max_z),
    )
}

/// Inclusive sector index range covered by a coordinate span.
fn sector_span(lo: f32, hi: f32, sector_size: f32) -> (i32, i32) {
    let a = sector_index(lo, sector_size);
    let b = sector_index(hi, sector_size);
    (a.min(b), a.max(b))
}

/// Sector index of one coordinate.
///
/// Non-finite values resolve to the origin sector; finite values saturate at
/// [`MAX_SECTOR_COORD`] so the integer grid stays bounded.
fn sector_index(value: f32, sector_size: f32) -> i32 {
    if !value.is_finite() {
        return 0;
    }
    (value / sector_size)
        .floor()
        .clamp(-(MAX_SECTOR_COORD as f32), MAX_SECTOR_COORD as f32) as i32
}

/// Overflow-safe midpoint of two points.
fn midpoint(a: Vec3, b: Vec3) -> Vec3 {
    Vec3::new(
        a.x * 0.5 + b.x * 0.5,
        a.y * 0.5 + b.y * 0.5,
        a.z * 0.5 + b.z * 0.5,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::level::{LevelSource, TextureSlot};
    use ow_render::mesh::Vertex;

    /// Streaming config where every radius is `radius` metres.
    fn test_config(radius: f32) -> StreamingConfig {
        StreamingConfig {
            sector_size: DEFAULT_SECTOR_SIZE,
            high_lod_radius: radius,
            medium_lod_radius: radius,
            low_lod_radius: radius,
            max_streaming_radius: radius,
            velocity_anticipation_seconds: 0.0,
        }
    }

    fn test_budget(max_memory_bytes: usize) -> StreamingBudget {
        StreamingBudget {
            max_memory_bytes,
            current_memory_bytes: 0,
            max_loading_per_frame: 16,
        }
    }

    /// An empty level, built from the stable public fields instead of any
    /// constructor another package may be adding to `level.rs`.
    fn empty_level() -> Level {
        Level {
            source: LevelSource::Procedural,
            batches: Vec::new(),
            colliders: Vec::new(),
            markers: Vec::new(),
            camera_paths: Vec::new(),
            getaway_path: Vec::new(),
            enemy_path: Vec::new(),
            companion_route: Vec::new(),
            bounds_min: Vec3::ZERO,
            bounds_max: Vec3::ZERO,
            terrain: None,
            terrain_revision: 0,
        }
    }

    fn test_level(colliders: Vec<BoxCollider>, batches: Vec<StaticBatch>) -> Level {
        let mut level = empty_level();
        level.colliders = colliders;
        level.batches = batches;
        level.bounds_min = Vec3::new(-500.0, -50.0, -500.0);
        level.bounds_max = Vec3::new(500.0, 50.0, 500.0);
        level
    }

    fn collider_at(x: f32, z: f32) -> BoxCollider {
        BoxCollider::solid(Vec3::new(x, 1.0, z), Vec3::new(1.0, 1.0, 1.0))
    }

    fn batch_from_mesh(name: &str, mesh: MeshBuf) -> StaticBatch {
        StaticBatch {
            name: name.to_string(),
            texture: TextureSlot::Bank,
            mesh,
            metallic: 0.0,
            roughness: 1.0,
            env_mode: 0,
        }
    }

    fn batch_at(x: f32, z: f32) -> StaticBatch {
        let mut mesh = MeshBuf::new();
        mesh.verts.push(Vertex::new(Vec3::new(x, 0.0, z)));
        batch_from_mesh("test", mesh)
    }

    fn budget_for_one_sector(stream: &mut WorldStream, id: SectorId) {
        let cost = stream
            .chunk(id)
            .expect("registered sector")
            .memory_size_bytes;
        stream.set_memory_budget(cost);
    }

    #[test]
    fn tiny_budget_unloads_far_sectors_but_keeps_the_camera_sector() {
        let level = test_level(
            vec![
                collider_at(50.0, 50.0),
                collider_at(250.0, 50.0),
                collider_at(450.0, 50.0),
            ],
            Vec::new(),
        );
        let mut stream = WorldStream::new(test_config(500.0), test_budget(usize::MAX));
        stream.register_level(&level);
        let camera = SectorId::new(0, 0);
        budget_for_one_sector(&mut stream, camera);

        stream.update(Vec3::new(50.0, 1.0, 50.0), Vec3::ZERO, 1);
        assert!(stream.is_resident(camera), "camera sector must survive");
        assert!(!stream.is_resident(SectorId::new(2, 0)));
        assert!(!stream.is_resident(SectorId::new(4, 0)));
        assert_eq!(stream.stats().evictions, 2);

        // Moving to the far end flips it: the new camera sector survives and
        // the one left behind unloads.
        stream.update(Vec3::new(450.0, 1.0, 50.0), Vec3::ZERO, 2);
        assert!(stream.is_resident(SectorId::new(4, 0)));
        assert!(!stream.is_resident(camera));
    }

    #[test]
    fn colliders_in_resident_sectors_are_queryable_and_unloaded_ones_are_not() {
        let level = test_level(
            vec![collider_at(50.0, 50.0), collider_at(450.0, 50.0)],
            Vec::new(),
        );
        let mut stream = WorldStream::new(test_config(500.0), test_budget(usize::MAX));
        stream.register_level(&level);
        budget_for_one_sector(&mut stream, SectorId::new(0, 0));

        stream.update(Vec3::new(50.0, 1.0, 50.0), Vec3::ZERO, 1);
        assert_eq!(stream.resident_collider_ids(), vec![0]);
        assert!(stream.collider_resident(0));
        assert!(!stream.collider_resident(1));
        let resident = stream.resident_colliders(&level);
        assert_eq!(resident.len(), 1);
        assert_eq!(resident[0].center, Vec3::new(50.0, 1.0, 50.0));

        // With room for the whole level both colliders are queryable again.
        stream.set_memory_budget(usize::MAX);
        stream.update(Vec3::new(50.0, 1.0, 50.0), Vec3::ZERO, 2);
        assert_eq!(stream.resident_collider_ids(), vec![0, 1]);
    }

    #[test]
    fn non_finite_camera_keeps_the_last_resident_set() {
        let level = test_level(
            vec![collider_at(50.0, 50.0), collider_at(450.0, 50.0)],
            Vec::new(),
        );
        let mut stream = WorldStream::new(test_config(500.0), test_budget(usize::MAX));
        stream.register_level(&level);
        budget_for_one_sector(&mut stream, SectorId::new(0, 0));
        stream.update(Vec3::new(50.0, 1.0, 50.0), Vec3::ZERO, 1);
        let before = stream.resident_sectors();
        assert_eq!(before, vec![SectorId::new(0, 0)]);

        stream.update(
            Vec3::new(f32::NAN, f32::INFINITY, f32::NEG_INFINITY),
            Vec3::new(f32::NAN, 0.0, 0.0),
            2,
        );
        assert_eq!(stream.resident_sectors(), before);
        assert!(stream.collider_resident(0));
    }

    #[test]
    fn zero_budget_keeps_nothing_resident() {
        let level = test_level(
            vec![
                collider_at(50.0, 50.0),
                collider_at(250.0, 50.0),
                collider_at(450.0, 50.0),
            ],
            Vec::new(),
        );
        let mut stream = WorldStream::new(test_config(500.0), test_budget(0));
        stream.register_level(&level);

        stream.update(Vec3::new(50.0, 1.0, 50.0), Vec3::ZERO, 1);
        assert!(stream.resident_sectors().is_empty());
        assert!(!stream.is_resident(SectorId::new(0, 0)));
        let stats = stream.stats();
        assert_eq!(stats.resident_chunks, 0);
        assert_eq!(stats.evictions, stats.loads);
        assert_eq!(stats.unloads, stats.loads);
    }

    #[test]
    fn duplicate_registration_replaces_payloads_without_double_charging() {
        let level = test_level(vec![collider_at(50.0, 50.0)], vec![batch_at(50.0, 50.0)]);
        let mut stream = WorldStream::new(test_config(500.0), test_budget(usize::MAX));
        stream.register_level(&level);
        stream.update(Vec3::new(50.0, 1.0, 50.0), Vec3::ZERO, 1);
        let charged_once = stream.stats().resident_bytes;
        assert!(charged_once > 0);

        stream.register_level(&level);
        assert!(!stream.is_resident(SectorId::new(0, 0)));
        assert_eq!(stream.stats().resident_chunks, 0);

        stream.update(Vec3::new(50.0, 1.0, 50.0), Vec3::ZERO, 2);
        assert_eq!(stream.stats().resident_bytes, charged_once);
        assert_eq!(stream.resident_batch_ids(), vec![0]);
        assert_eq!(stream.resident_collider_ids(), vec![0]);
    }

    /// A reload must release the old level's resident sectors through the
    /// manager's request queue instead of silently dropping them: the
    /// renderer/physics mirror only frees a payload when it sees the unload.
    #[test]
    fn reloading_releases_resident_sectors_and_never_loads_removed_ones() {
        let old = test_level(vec![collider_at(50.0, 50.0)], Vec::new());
        let new = test_level(vec![collider_at(450.0, 50.0)], Vec::new());
        let mut stream = WorldStream::new(test_config(500.0), test_budget(usize::MAX));
        let removed = SectorId::new(0, 0);
        stream.register_level(&old);
        stream.update(Vec3::new(50.0, 1.0, 50.0), Vec3::ZERO, 1);
        assert!(stream.is_resident(removed));
        stream.drain_requests();

        stream.register_level(&new);
        assert_eq!(
            stream.drain_requests(),
            vec![StreamRequest::Unload { id: removed }],
            "the mirror must be told to release the old sector exactly once"
        );
        assert!(!stream.is_resident(removed));
        assert!(stream.chunk(removed).is_none(), "definition is dropped");
        assert_eq!(stream.stats().resident_chunks, 0);
        assert_eq!(stream.manager().budget.current_memory_bytes, 0);

        // A removed sector is never queued for loading again.
        stream.update(Vec3::new(50.0, 1.0, 50.0), Vec3::ZERO, 2);
        assert!(
            stream
                .drain_requests()
                .iter()
                .all(|request| !matches!(request, StreamRequest::Load { id, .. } if *id == removed)),
            "a removed sector must not be streamed back in"
        );
    }

    /// Repeated `LevelDirty` reloads leave exactly the current level's sectors
    /// registered: the manager's chunk map never accumulates old definitions.
    #[test]
    fn repeated_reloads_keep_the_chunk_map_at_the_levels_sector_count() {
        let wide = test_level(
            vec![collider_at(50.0, 50.0), collider_at(450.0, 50.0)],
            Vec::new(),
        );
        let narrow = test_level(vec![collider_at(250.0, 50.0)], Vec::new());
        let mut stream = WorldStream::new(test_config(500.0), test_budget(usize::MAX));

        for round in 0..8u64 {
            for level in [&wide, &narrow, &wide] {
                stream.register_level(level);
                stream.update(Vec3::new(50.0, 1.0, 50.0), Vec3::ZERO, round);
                assert_eq!(
                    stream.registered_chunk_count(),
                    plan_level(level, stream.sector_size()).len(),
                    "round {round}: the chunk map must match the current level"
                );
            }
        }

        // The final state is indistinguishable from a stream that only ever
        // saw the current level.
        let mut fresh = WorldStream::new(test_config(500.0), test_budget(usize::MAX));
        fresh.register_level(&wide);
        assert_eq!(
            stream.registered_chunk_count(),
            fresh.registered_chunk_count()
        );
        assert_eq!(stream.registered_sectors, fresh.registered_sectors);
    }

    /// After a reload the resident set and budget accounting are exactly those
    /// of a stream that was built fresh from the new level.
    #[test]
    fn reloaded_stream_matches_a_fresh_one() {
        let old = test_level(vec![collider_at(50.0, 50.0)], Vec::new());
        let new = test_level(
            vec![collider_at(50.0, 50.0), collider_at(450.0, 50.0)],
            vec![batch_at(50.0, 50.0)],
        );
        let mut stream = WorldStream::new(test_config(500.0), test_budget(usize::MAX));
        stream.register_level(&old);
        stream.update(Vec3::new(50.0, 1.0, 50.0), Vec3::ZERO, 1);
        assert!(stream.is_resident(SectorId::new(0, 0)));

        stream.register_level(&new);

        let mut fresh = WorldStream::new(test_config(500.0), test_budget(usize::MAX));
        fresh.register_level(&new);
        assert_eq!(stream.resident_sectors(), fresh.resident_sectors());
        assert_eq!(stream.resident_batch_ids(), fresh.resident_batch_ids());
        assert_eq!(stream.resident_collider_ids(), fresh.resident_collider_ids());
        assert_eq!(stream.stats().resident_chunks, fresh.stats().resident_chunks);
        assert_eq!(stream.stats().resident_bytes, fresh.stats().resident_bytes);
        assert_eq!(
            stream.stats().resident_payload_bytes,
            fresh.stats().resident_payload_bytes
        );
        assert_eq!(
            stream.manager().budget.current_memory_bytes,
            fresh.manager().budget.current_memory_bytes
        );
        for id in plan_level(&new, stream.sector_size()).keys().copied() {
            let reloaded = stream.chunk(id).expect("reloaded sector");
            let fresh_chunk = fresh.chunk(id).expect("fresh sector");
            assert_eq!(reloaded.bounds, fresh_chunk.bounds);
            assert_eq!(reloaded.memory_size_bytes, fresh_chunk.memory_size_bytes);
            assert_eq!(reloaded.geometry, fresh_chunk.geometry);
            assert_eq!(reloaded.colliders, fresh_chunk.colliders);
        }
    }

    #[test]
    fn hostile_sector_sizes_fall_back_to_the_default() {
        for size in [0.0, -5.0, f32::NAN, f32::INFINITY] {
            let config = StreamingConfig {
                sector_size: size,
                ..test_config(500.0)
            };
            let mut stream = WorldStream::new(config, test_budget(usize::MAX));
            assert_eq!(stream.sector_size(), DEFAULT_SECTOR_SIZE, "size {size}");

            let level = test_level(vec![collider_at(50.0, 50.0)], Vec::new());
            stream.register_level(&level);
            stream.update(Vec3::new(50.0, 1.0, 50.0), Vec3::ZERO, 1);
            assert!(stream.is_resident(SectorId::new(0, 0)), "size {size}");
            assert!(stream.collider_resident(0), "size {size}");
        }
    }

    #[test]
    fn a_batch_spanning_several_sectors_is_reported_once() {
        let mut mesh = MeshBuf::new();
        mesh.verts.push(Vertex::new(Vec3::new(50.0, 0.0, 50.0)));
        mesh.verts.push(Vertex::new(Vec3::new(150.0, 0.0, 50.0)));
        let level = test_level(Vec::new(), vec![batch_from_mesh("wide", mesh)]);
        let mut stream = WorldStream::new(test_config(10_000.0), test_budget(usize::MAX));
        stream.register_level(&level);

        stream.update(Vec3::new(50.0, 1.0, 50.0), Vec3::ZERO, 1);
        assert!(stream.is_resident(SectorId::new(0, 0)));
        assert!(stream.is_resident(SectorId::new(1, 0)));
        assert_eq!(stream.resident_batch_ids(), vec![0]);
        assert_eq!(
            stream.resident_batch_lods(),
            vec![(0, ChunkLod::High)],
            "a shared batch is drawn once at its best resident LOD"
        );
    }

    #[test]
    fn payload_charges_are_conservative_and_within_the_documented_bound() {
        // The per-sector split rounds up: for every (cost, sectors) pair the
        // sectors' total must cover the real cost and stay inside the
        // documented `[cost, cost + sectors * PAYLOAD_OVERHEAD_BYTES]` bound.
        let bounds = AABB::new(Vec3::ZERO, Vec3::ONE);
        for (cost, sector_count) in [
            (0usize, 1usize),
            (1, 1),
            (PAYLOAD_OVERHEAD_BYTES, 1),
            (100, 1),
            (10, 4),
            // Truncation charged 33 per sector here: 99 < 100.
            (100, 3),
            (9, 4),
            (1000, 7),
            (10_000, MAX_SECTORS_PER_PAYLOAD),
            // Ceiling division must not overflow at the integer limit.
            (usize::MAX, 3),
        ] {
            let payload = PlannedPayload {
                handle: 0,
                bounds,
                sectors: (0..sector_count as i32)
                    .map(|x| SectorId::new(x, 0))
                    .collect(),
                cost,
            };
            let share = payload_share(&payload);
            let total = share.saturating_mul(sector_count);
            assert!(
                share >= PAYLOAD_OVERHEAD_BYTES,
                "cost {cost} over {sector_count} sectors: share {share}"
            );
            assert!(
                total >= cost,
                "cost {cost} over {sector_count} sectors: charged only {total}"
            );
            assert!(
                total <= cost.saturating_add(sector_count * PAYLOAD_OVERHEAD_BYTES),
                "cost {cost} over {sector_count} sectors: charged {total}"
            );
        }

        // A payload living in a single sector is charged its exact cost.
        let level = test_level(vec![collider_at(50.0, 50.0)], Vec::new());
        let mut stream = WorldStream::new(test_config(500.0), test_budget(usize::MAX));
        stream.register_level(&level);
        let chunk = stream
            .chunk(SectorId::new(0, 0))
            .expect("registered sector");
        assert_eq!(
            chunk.memory_size_bytes,
            CHUNK_OVERHEAD_BYTES + std::mem::size_of::<BoxCollider>()
        );
    }

    #[test]
    fn requests_report_loads_and_budget_unloads() {
        let level = test_level(vec![collider_at(50.0, 50.0)], Vec::new());
        let mut stream = WorldStream::new(test_config(500.0), test_budget(0));
        stream.register_level(&level);
        stream.update(Vec3::new(50.0, 1.0, 50.0), Vec3::ZERO, 1);

        assert_eq!(
            stream.drain_requests(),
            vec![
                StreamRequest::Load {
                    id: SectorId::new(0, 0),
                    lod: ChunkLod::High,
                },
                StreamRequest::Unload {
                    id: SectorId::new(0, 0),
                },
            ]
        );
    }

    #[test]
    fn empty_level_registers_nothing_and_updates_cleanly() {
        let level = empty_level();
        let mut stream = WorldStream::for_level(&level);
        stream.update(Vec3::ZERO, Vec3::ZERO, 1);
        assert!(stream.resident_sectors().is_empty());
        assert_eq!(stream.stats().resident_chunks, 0);
        assert!(stream.resident_batches(&level).is_empty());
        assert!(stream.resident_colliders(&level).is_empty());
    }

    #[test]
    fn absurd_payload_span_registers_only_the_centre_sector() {
        let mut level = empty_level();
        level.bounds_min = Vec3::splat(-1.0e30);
        level.bounds_max = Vec3::splat(1.0e30);
        let mut mesh = MeshBuf::new();
        mesh.verts.push(Vertex::new(Vec3::new(-1.0e30, 0.0, 0.0)));
        mesh.verts.push(Vertex::new(Vec3::new(1.0e30, 0.0, 0.0)));
        level.batches.push(batch_from_mesh("huge", mesh));

        let mut stream = WorldStream::for_level(&level);
        assert_eq!(stream.manager().total_chunks(), 1);
        stream.update(Vec3::ZERO, Vec3::ZERO, 1);
        assert!(stream.batch_resident(0));
    }

    #[test]
    fn shipped_budget_keeps_the_procedural_level_fully_resident() {
        let level = Level::procedural();
        let mut stream = WorldStream::for_level(&level);
        let center = (level.bounds_min + level.bounds_max) * 0.5;
        for frame in 1..=64 {
            stream.update(center, Vec3::ZERO, frame);
            if stream.stats().resident_chunks == stream.manager().total_chunks() {
                break;
            }
        }

        let stats = stream.stats();
        assert!(stats.resident_chunks > 0);
        assert_eq!(stats.resident_chunks, stream.manager().total_chunks());
        assert_eq!(stats.evictions, 0, "the shipped budget must not evict");
        for (index, batch) in level.batches.iter().enumerate() {
            if !batch.mesh.is_empty() {
                assert!(
                    stream.batch_resident(index),
                    "batch {index} must be resident"
                );
            }
        }
        for index in 0..level.colliders.len() {
            assert!(
                stream.collider_resident(index),
                "collider {index} must be resident"
            );
        }
        // Every collider in the procedural level is finite, so none is skipped.
        assert_eq!(stream.resident_collider_ids().len(), level.colliders.len());
    }
}
