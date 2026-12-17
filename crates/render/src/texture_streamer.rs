//! Progressive Open-World Texture Streaming & VRAM Budget Management Engine.
//!
//! Implements a progressive mipmap streamer with distance-based priority queuing,
//! camera frustum directional weighting, lock-free eviction under memory pressure (LRU),
//! and direct streaming integration for RPFv7 packages and procedural textures.

use std::collections::{BinaryHeap, HashMap};
use std::cmp::Ordering;
use ow_math::Vec3;

/// Unique identifier for streamable texture assets.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct TextureId(pub u64);

/// Texture compression formats supported by the streaming pipeline.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextureFormat {
    Bc1Dxt1, // 4 bpp (Diffuse/Albedo opaque)
    Bc3Dxt5, // 8 bpp (Albedo with Alpha, Normals + Spec)
    Bc7,     // 8 bpp (High-quality HDR / PBR)
    Rgba8,   // 32 bpp uncompressed
}

impl TextureFormat {
    /// Bytes required for a mip level of width x height.
    ///
    /// Dimensions arrive from texture headers, so the arithmetic runs in `u64`
    /// and saturates instead of overflowing: a legal 64k x 64k declaration is
    /// one header field away, and `w * h * 4` (or `blocks * 16`) overflowed
    /// `u32`/`usize`-narrow math there.
    pub fn compute_mip_bytes(&self, width: u32, height: u32) -> usize {
        let w = u64::from(width.max(1));
        let h = u64::from(height.max(1));
        let blocks_x = w.div_ceil(4);
        let blocks_y = h.div_ceil(4);
        let bytes = match self {
            TextureFormat::Bc1Dxt1 => blocks_x.saturating_mul(blocks_y).saturating_mul(8),
            TextureFormat::Bc3Dxt5 | TextureFormat::Bc7 => {
                blocks_x.saturating_mul(blocks_y).saturating_mul(16)
            }
            TextureFormat::Rgba8 => w.saturating_mul(h).saturating_mul(4),
        };
        usize::try_from(bytes).unwrap_or(usize::MAX)
    }
}

/// A streamable open-world texture asset with a progressive mipmap pyramid.
#[derive(Debug, Clone)]
pub struct StreamableTexture {
    pub id: TextureId,
    pub name: String,
    pub base_width: u32,
    pub base_height: u32,
    pub format: TextureFormat,
    pub total_mips: u8,
    pub resident_mips: u8,   // Number of mips currently loaded into VRAM (from coarsest to highest)
    pub world_pos: Vec3,
    pub bounding_radius: f32,
    pub importance_bias: f32, // Bias factor (e.g. 1.0 = standard, 2.0 = player vehicle)
    pub last_access_frame: u64,
}

impl StreamableTexture {
    pub fn new(
        id: TextureId,
        name: impl Into<String>,
        width: u32,
        height: u32,
        format: TextureFormat,
        world_pos: Vec3,
    ) -> Self {
        let mut total_mips = 1u8;
        let mut dim = width.max(height);
        while dim > 1 {
            dim /= 2;
            total_mips += 1;
        }

        Self {
            id,
            name: name.into(),
            base_width: width,
            base_height: height,
            format,
            total_mips,
            resident_mips: 1, // Base coarsest mipmap is always resident (ambient baseline)
            world_pos,
            bounding_radius: 10.0,
            importance_bias: 1.0,
            last_access_frame: 0,
        }
    }

    /// Computes the VRAM footprint in bytes for the currently resident mip levels.
    pub fn resident_vram_bytes(&self) -> usize {
        self.resident_vram_bytes_at(self.resident_mips)
    }

    /// Computes the VRAM footprint in bytes if `resident_mips` levels were resident.
    ///
    /// This lets the streamer price a promotion without cloning the texture.
    pub fn resident_vram_bytes_at(&self, resident_mips: u8) -> usize {
        let resident_mips = resident_mips.clamp(1, self.total_mips);
        let mut bytes: usize = 0;
        let coarsest_level = self.total_mips.saturating_sub(1);
        let start_level = coarsest_level.saturating_sub(resident_mips.saturating_sub(1));

        for level in start_level..=coarsest_level {
            let factor = 1u32 << level;
            let w = (self.base_width / factor).max(1);
            let h = (self.base_height / factor).max(1);
            // Dimensions come from headers: a single mip can already saturate.
            bytes = bytes.saturating_add(self.format.compute_mip_bytes(w, h));
        }
        bytes
    }

    /// Total VRAM bytes if all mips up to Mip 0 (native full resolution) were loaded.
    pub fn full_vram_bytes(&self) -> usize {
        let mut bytes: usize = 0;
        for level in 0..self.total_mips {
            let factor = 1 << level;
            let w = (self.base_width / factor).max(1);
            let h = (self.base_height / factor).max(1);
            bytes = bytes.saturating_add(self.format.compute_mip_bytes(w, h));
        }
        bytes
    }

    /// Distance to the camera (floor 0.1 m) and the clamped facing term
    /// (`1.0` directly in front, `0.0` behind/lateral).
    ///
    /// LOD selection and request priority both need these; computing them once
    /// avoids a second square root and dot product per texture per frame.
    fn view_metrics(&self, cam_pos: Vec3, cam_dir: Vec3) -> (f32, f32) {
        let to_tex = self.world_pos - cam_pos;
        let length = to_tex.length();
        // `f32::max` ignores NaN, so `.max(0.1)` silently turned a NaN position
        // into the closest possible distance: a malformed record outranked real
        // nearby geometry and streamed to full resolution. An unknown distance
        // is ranked far away instead (infinity already behaves that way).
        let dist = if length.is_nan() { f32::MAX } else { length.max(0.1) };
        let dot = (to_tex / dist).dot(&cam_dir).max(0.0);
        (dist, dot)
    }

    /// LOD threshold table applied to already-computed view metrics.
    fn desired_mips_for(&self, dist: f32, dot: f32) -> u8 {
        // Effective visual distance: objects directly in camera view appear effectively closer
        let effective_dist = dist / (1.0 + dot * 1.5) / self.importance_bias.max(0.1);

        // Distance thresholds for progressive LOD mip levels:
        // Ultra Close (< 15m) -> 100% of mips (Mip 0, 4K/2K)
        // Near (15m - 40m) -> 80% of mips
        // Mid (40m - 100m) -> 60% of mips
        // Far (100m - 250m) -> 40% of mips
        // Horizon (> 250m) -> 1 mip (ambient baseline)
        if effective_dist < 15.0 {
            self.total_mips
        } else if effective_dist < 40.0 {
            (self.total_mips.saturating_sub(1)).max(1)
        } else if effective_dist < 100.0 {
            (self.total_mips.saturating_sub(2)).max(1)
        } else if effective_dist < 250.0 {
            (self.total_mips.saturating_sub(3)).max(1)
        } else {
            1
        }
    }

    /// Calculates target desired resident mips based on distance to camera and screen footprint.
    pub fn compute_desired_mips(&self, cam_pos: Vec3, cam_dir: Vec3) -> u8 {
        let (dist, dot) = self.view_metrics(cam_pos, cam_dir);
        self.desired_mips_for(dist, dot)
    }
}

/// A priority request to stream in additional mip levels for a texture.
#[derive(Debug, Clone)]
struct StreamingRequest {
    texture_id: TextureId,
    target_resident_mips: u8,
    priority: f32,
}

impl PartialEq for StreamingRequest {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other) == Ordering::Equal
    }
}

impl Eq for StreamingRequest {}

impl PartialOrd for StreamingRequest {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for StreamingRequest {
    /// Total order: priority first (NaN-safe via `total_cmp`), texture id as a
    /// deterministic tie-break so equal-priority requests never depend on heap
    /// insertion order.
    fn cmp(&self, other: &Self) -> Ordering {
        self.priority
            .total_cmp(&other.priority)
            .then_with(|| self.texture_id.cmp(&other.texture_id))
    }
}

fn is_finite(v: Vec3) -> bool {
    v.x.is_finite() && v.y.is_finite() && v.z.is_finite()
}

/// Coarse view state used to skip updates when nothing relevant moved.
///
/// The camera position is bucketed into a sector grid and the view direction
/// into a fixed number of yaw buckets, so sub-sector jitter does not rebuild
/// the request queue every frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct FocusKey {
    sector_x: i32,
    sector_y: i32,
    sector_z: i32,
    direction_bucket: u8,
}

impl FocusKey {
    const SECTOR_SIZE: f32 = 64.0;
    const YAW_BUCKETS: u32 = 16;
    const PITCH_BUCKETS: u32 = 8;

    fn new(camera_pos: Vec3, camera_dir: Vec3) -> Self {
        let sector = |v: f32| (v / Self::SECTOR_SIZE).floor() as i32;
        let length = camera_dir.length();
        let direction_bucket = if length <= f32::EPSILON {
            0
        } else {
            let dir = camera_dir / length;
            let yaw = dir.z.atan2(dir.x);
            let yaw_bucket = (((yaw + std::f32::consts::PI) / std::f32::consts::TAU)
                * Self::YAW_BUCKETS as f32) as u32
                % Self::YAW_BUCKETS;
            let pitch = dir.y.clamp(-1.0, 1.0).asin();
            let pitch_bucket = (((pitch + std::f32::consts::FRAC_PI_2)
                / std::f32::consts::PI)
                * Self::PITCH_BUCKETS as f32) as u32
                % Self::PITCH_BUCKETS;
            (pitch_bucket * Self::YAW_BUCKETS + yaw_bucket) as u8
        };
        Self {
            sector_x: sector(camera_pos.x),
            sector_y: sector(camera_pos.y),
            sector_z: sector(camera_pos.z),
            direction_bucket,
        }
    }
}

/// Real-time diagnostics for texture streaming telemetry.
#[derive(Debug, Clone, Default)]
pub struct TextureStreamingStats {
    pub total_registered_textures: usize,
    pub total_vram_budget_bytes: usize,
    pub current_vram_used_bytes: usize,
    pub pending_requests_count: usize,
    /// Requests this frame whose promotion the VRAM budget could not satisfy
    /// even after shedding other textures.
    ///
    /// A starved request is dropped from the queue and retried on the next
    /// update, so without this counter the starvation frame is indistinguishable
    /// from a frame where every texture already sits at its target LOD.
    pub starved_requests_this_frame: usize,
    pub mips_loaded_this_frame: usize,
    pub mips_evicted_this_frame: usize,
    pub bytes_streamed_this_frame: usize,
    pub cumulative_bytes_streamed: u64,
}

/// Progressive Texture Streaming Subsystem.
pub struct TextureStreamer {
    vram_budget_bytes: usize,
    vram_used_bytes: usize,
    textures: HashMap<TextureId, StreamableTexture>,
    /// Cached resident byte size per texture, kept in sync with `resident_mips`
    /// so deltas never require cloning a texture.
    resident_bytes: HashMap<TextureId, usize>,
    request_queue: BinaryHeap<StreamingRequest>,
    /// Highest mip target already queued per texture; suppresses duplicates.
    queued_targets: HashMap<TextureId, u8>,
    max_transfer_bytes_per_frame: usize,
    stats: TextureStreamingStats,
    frame_counter: u64,
    last_focus: Option<FocusKey>,
    /// Set when a request could not be satisfied within the VRAM budget, so
    /// the next update retries even if the camera did not move.
    pending_retry: bool,
    /// Reused scratch buffer for the per-update eviction ordering.
    scratch_candidates: Vec<(TextureId, f32, u64)>,
    /// Reused scratch buffer of `(distance, id, desired mips)` for the mip-
    /// shedding pass under budget pressure.
    scratch_shed: Vec<(f32, TextureId, u8)>,
    eviction_ready: bool,
    eviction_cursor: usize,
}

impl TextureStreamer {
    /// Creates a new TextureStreamer with a specified VRAM budget (in bytes).
    pub fn new(vram_budget_bytes: usize) -> Self {
        Self {
            vram_budget_bytes,
            vram_used_bytes: 0,
            textures: HashMap::new(),
            resident_bytes: HashMap::new(),
            request_queue: BinaryHeap::new(),
            queued_targets: HashMap::new(),
            max_transfer_bytes_per_frame: 64 * 1024 * 1024, // 64 MB per frame bandwidth cap
            stats: TextureStreamingStats {
                total_vram_budget_bytes: vram_budget_bytes,
                ..Default::default()
            },
            frame_counter: 0,
            last_focus: None,
            pending_retry: false,
            scratch_candidates: Vec::new(),
            scratch_shed: Vec::new(),
            eviction_ready: false,
            eviction_cursor: 0,
        }
    }

    /// Sets the maximum streaming bandwidth allowed per tick (e.g. 32 MB/frame or 128 MB/frame).
    pub fn set_bandwidth_limit(&mut self, bytes_per_frame: usize) {
        self.max_transfer_bytes_per_frame = bytes_per_frame;
    }

    /// Registers a new streamable texture with initial baseline resident mip.
    pub fn register_texture(&mut self, texture: StreamableTexture) {
        let id = texture.id;
        let initial_bytes = texture.resident_vram_bytes();
        if let Some(previous) = self.textures.insert(id, texture) {
            // Re-registering an id replaces the old footprint instead of
            // double-counting it.
            let previous_bytes = self
                .resident_bytes
                .get(&id)
                .copied()
                .unwrap_or_else(|| previous.resident_vram_bytes());
            self.vram_used_bytes = self.vram_used_bytes.saturating_sub(previous_bytes);
        }
        self.resident_bytes.insert(id, initial_bytes);
        // A header-declared texture can already saturate the footprint.
        self.vram_used_bytes = self.vram_used_bytes.saturating_add(initial_bytes);
        self.queued_targets.remove(&id);
        // New content must be evaluated even if the camera has not moved.
        self.last_focus = None;
        self.stats.total_registered_textures = self.textures.len();
        self.stats.current_vram_used_bytes = self.vram_used_bytes;
    }

    /// Retrieves an immutable reference to a registered texture.
    pub fn get_texture(&self, id: TextureId) -> Option<&StreamableTexture> {
        self.textures.get(&id)
    }

    /// Main frame update tick: evaluates camera viewpoint, prioritizes mips, streams data, and evicts LRU.
    ///
    /// A camera position with a non-finite component is rejected without
    /// touching the streamer's state, mirroring `SmartStreamer` in `ow-asset`.
    /// The `as i32` cast in `FocusKey` would fold it onto sector 0 and
    /// `f32::max` turns a NaN distance into the 0.1 m floor, so every
    /// texture would be priced as ultra-close; caching that focus key would
    /// then make the next valid update in sector 0 skip as "unchanged" and
    /// freeze the over-promoted mips. A non-finite view direction carries no
    /// orientation and is ranked as zero.
    pub fn update(&mut self, camera_pos: Vec3, camera_dir: Vec3, _dt: f32) {
        if !is_finite(camera_pos) {
            self.stats.mips_loaded_this_frame = 0;
            self.stats.mips_evicted_this_frame = 0;
            self.stats.bytes_streamed_this_frame = 0;
            self.stats.starved_requests_this_frame = 0;
            self.stats.pending_requests_count = self.queued_targets.len();
            return;
        }
        let camera_dir = if is_finite(camera_dir) {
            camera_dir
        } else {
            Vec3::ZERO
        };
        let focus = FocusKey::new(camera_pos, camera_dir);
        if self.last_focus == Some(focus) && self.request_queue.is_empty() && !self.pending_retry {
            // Nothing relevant moved and no work is queued: skip the whole
            // rebuild rather than re-evaluating and re-sorting every texture.
            self.stats.mips_loaded_this_frame = 0;
            self.stats.mips_evicted_this_frame = 0;
            self.stats.bytes_streamed_this_frame = 0;
            self.stats.pending_requests_count = 0;
            self.stats.starved_requests_this_frame = 0;
            return;
        }

        self.last_focus = Some(focus);
        self.pending_retry = false;
        self.eviction_ready = false;
        self.eviction_cursor = 0;
        self.frame_counter += 1;
        self.stats.mips_loaded_this_frame = 0;
        self.stats.mips_evicted_this_frame = 0;
        self.stats.bytes_streamed_this_frame = 0;
        self.stats.starved_requests_this_frame = 0;

        // 1. Evaluate desired mips for all textures and enqueue requests.
        //
        // Textures that want *fewer* mips than they hold are collected here and
        // shed after the pass, in a deterministic order. Shedding inside the
        // pass made the shed set depend on `HashMap` iteration order: each
        // demotion lowered the running total that the next texture's pressure
        // test compared against.
        self.scratch_shed.clear();
        for (id, tex) in self.textures.iter_mut() {
            // One distance/dot computation feeds both LOD selection and the
            // request priority instead of recomputing the square root twice.
            let (dist, dot) = tex.view_metrics(camera_pos, camera_dir);
            let desired_mips = tex.desired_mips_for(dist, dot);
            if desired_mips > tex.resident_mips {
                let priority = (1.0 / dist) * (1.0 + dot * 2.0) * tex.importance_bias;
                let target = desired_mips.min(tex.total_mips);

                // Dedup: keep only the highest target per texture.
                if target > self.queued_targets.get(id).copied().unwrap_or(0) {
                    self.queued_targets.insert(*id, target);
                    self.request_queue.push(StreamingRequest {
                        texture_id: *id,
                        target_resident_mips: target,
                        priority,
                    });
                }
            } else if desired_mips < tex.resident_mips {
                self.scratch_shed.push((dist, *id, desired_mips.max(1)));
            }
        }

        // Step down high mips while the streamer is nearing or over its budget:
        // farthest texture first, ties broken by id, stopping as soon as the
        // footprint is back under the pressure threshold.
        if !self.scratch_shed.is_empty() {
            let threshold = self.pressure_threshold();
            self.scratch_shed.sort_by(|a, b| {
                b.0.partial_cmp(&a.0)
                    .unwrap_or(Ordering::Equal)
                    .then_with(|| a.1.cmp(&b.1))
            });
            for index in 0..self.scratch_shed.len() {
                if self.vram_used_bytes <= threshold {
                    break;
                }
                let (_, id, desired_mips) = self.scratch_shed[index];
                self.shed_mips_to(id, desired_mips);
            }
        }

        self.compact_request_queue();

        // 2. Process streaming requests up to per-frame bandwidth limit.
        let mut frame_bytes_transferred = 0;
        let mut starved_requests = 0;

        while let Some(req) = self.request_queue.pop() {
            if frame_bytes_transferred >= self.max_transfer_bytes_per_frame {
                self.request_queue.push(req);
                break;
            }

            // Drop stale requests: a newer target superseded this one, or the
            // texture already reached it.
            if self.queued_targets.get(&req.texture_id) != Some(&req.target_resident_mips) {
                continue;
            }
            self.queued_targets.remove(&req.texture_id);

            let Some(tex) = self.textures.get(&req.texture_id) else {
                continue;
            };
            let target = req.target_resident_mips.min(tex.total_mips);
            if target <= tex.resident_mips {
                continue;
            }
            let old_bytes = self
                .resident_bytes
                .get(&req.texture_id)
                .copied()
                .unwrap_or_else(|| tex.resident_vram_bytes());
            let new_bytes = tex.resident_vram_bytes_at(target);
            let delta = new_bytes.saturating_sub(old_bytes);

            if self.vram_used_bytes.saturating_add(delta) > self.vram_budget_bytes {
                self.evict_lru(delta, camera_pos, req.texture_id);
                if self.vram_used_bytes.saturating_add(delta) > self.vram_budget_bytes {
                    // Retry next update; keep the desire visible even when the
                    // camera is static.
                    self.pending_retry = true;
                    // The request leaves the queue here, so count it: without
                    // this the frame reports an empty queue and no transfers,
                    // which reads exactly like a converged frame.
                    starved_requests += 1;
                    continue;
                }
            }

            if let Some(tex) = self.textures.get_mut(&req.texture_id) {
                let loaded = target.saturating_sub(tex.resident_mips) as usize;
                tex.resident_mips = target;
                tex.last_access_frame = self.frame_counter;
                self.resident_bytes.insert(req.texture_id, new_bytes);
                self.vram_used_bytes = self.vram_used_bytes.saturating_add(delta);
                frame_bytes_transferred = frame_bytes_transferred.saturating_add(delta);
                self.stats.mips_loaded_this_frame += loaded;
            }
        }

        // Live requests, not stale heap entries awaiting compaction. A request
        // the budget refused is gone from `queued_targets` but still pending, so
        // it is counted back in here.
        self.stats.pending_requests_count = self.queued_targets.len() + starved_requests;
        self.stats.starved_requests_this_frame = starved_requests;
        self.stats.bytes_streamed_this_frame = frame_bytes_transferred;
        // A header-max footprint prices one promotion at nearly `usize::MAX`,
        // so repeated re-registrations can reach the counter's ceiling.
        self.stats.cumulative_bytes_streamed = self
            .stats
            .cumulative_bytes_streamed
            .saturating_add(frame_bytes_transferred as u64);
        self.stats.current_vram_used_bytes = self.vram_used_bytes;
    }

    /// Resident bytes above which the streamer starts shedding mips.
    fn pressure_threshold(&self) -> usize {
        // `budget * 9 / 10` overflowed for a budget above `usize::MAX / 9` — a
        // "no VRAM ceiling" configuration — panicking in debug and wrapping to a
        // tiny ceiling in release, which shed every texture down to its baseline
        // mip on every frame.
        self.vram_budget_bytes - self.vram_budget_bytes / 10
    }

    /// Steps one texture down to `desired_mips`, keeping the byte accounting in
    /// step with the mip count.
    fn shed_mips_to(&mut self, id: TextureId, desired_mips: u8) {
        self.queued_targets.remove(&id);
        let Some(tex) = self.textures.get_mut(&id) else {
            return;
        };
        let before = self
            .resident_bytes
            .get(&id)
            .copied()
            .unwrap_or_else(|| tex.resident_vram_bytes());
        tex.resident_mips = desired_mips.max(1);
        let after = tex.resident_vram_bytes();
        self.resident_bytes.insert(id, after);
        if before > after {
            let freed = before - after;
            self.vram_used_bytes = self.vram_used_bytes.saturating_sub(freed);
            self.stats.mips_evicted_this_frame += 1;
        }
    }

    /// Drops stale heap entries once the heap has grown well past the live set.
    ///
    /// The heap's own allocation is reused: stale entries are filtered in place
    /// and the survivors are heapified in O(n), instead of popping and
    /// re-pushing every entry (O(n log n)).
    fn compact_request_queue(&mut self) {
        if self.request_queue.len() <= self.textures.len() * 2 + 16 {
            return;
        }
        let mut entries = std::mem::take(&mut self.request_queue).into_vec();
        entries.retain(|req| {
            self.queued_targets.get(&req.texture_id) == Some(&req.target_resident_mips)
        });
        self.request_queue = BinaryHeap::from(entries);
    }

    /// Evicts high mip levels from least recently accessed and distant textures until target bytes are freed.
    ///
    /// The farthest-first ordering is built once per update and consumed from a
    /// cursor, so repeated evictions in one frame neither re-sort every texture
    /// nor demote the same candidate twice.
    fn evict_lru(&mut self, bytes_needed: usize, camera_pos: Vec3, exclude: TextureId) {
        if !self.eviction_ready {
            self.scratch_candidates.clear();
            self.scratch_candidates.extend(
                self.textures
                    .iter()
                    .filter(|(_, t)| t.resident_mips > 1) // Only textures with more than base mip
                    .map(|(id, t)| {
                        let dist_sq = (t.world_pos - camera_pos).length_squared();
                        (*id, dist_sq, t.last_access_frame)
                    }),
            );

            // Sort descending: farthest and oldest first. Squared distance
            // preserves the ordering without a square root per texture. The id
            // breaks exact distance/age ties: `HashMap` iteration order is
            // seeded per instance, so without it the eviction victim depends on
            // the hash seed rather than on the streamer's contents.
            self.scratch_candidates.sort_by(|a, b| {
                b.1.partial_cmp(&a.1)
                    .unwrap_or(Ordering::Equal)
                    .then_with(|| a.2.cmp(&b.2))
                    .then_with(|| a.0.cmp(&b.0))
            });
            self.eviction_cursor = 0;
            self.eviction_ready = true;
        }

        let mut bytes_freed = 0;
        while bytes_freed < bytes_needed && self.eviction_cursor < self.scratch_candidates.len() {
            let id = self.scratch_candidates[self.eviction_cursor].0;
            self.eviction_cursor += 1;
            if id == exclude {
                continue;
            }
            if let Some(tex) = self.textures.get_mut(&id) {
                if tex.resident_mips <= 1 || tex.last_access_frame == self.frame_counter {
                    continue;
                }
                let before = self
                    .resident_bytes
                    .get(&id)
                    .copied()
                    .unwrap_or_else(|| tex.resident_vram_bytes());
                tex.resident_mips = 1; // Demote back to baseline ambient mip
                let after = tex.resident_vram_bytes();
                self.resident_bytes.insert(id, after);
                let freed = before.saturating_sub(after);
                self.vram_used_bytes = self.vram_used_bytes.saturating_sub(freed);
                // Several saturated footprints can free more than `usize` can
                // hold in one call; the tally only gates the loop.
                bytes_freed = bytes_freed.saturating_add(freed);
                self.stats.mips_evicted_this_frame += 1;
                self.queued_targets.remove(&id);
            }
        }
    }

    /// Returns current streaming telemetry and statistics.
    #[inline]
    pub fn stats(&self) -> &TextureStreamingStats {
        &self.stats
    }

    /// Current resident VRAM usage in bytes.
    #[inline]
    pub fn current_vram_used(&self) -> usize {
        self.vram_used_bytes
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_texture_mip_pyramid_computation() {
        let tex = StreamableTexture::new(
            TextureId(1),
            "vehicle_diffuse_4k",
            4096,
            4096,
            TextureFormat::Bc1Dxt1,
            Vec3::new(0.0, 0.0, 10.0),
        );

        // 4096 -> 2048 -> 1024 -> 512 -> 256 -> 128 -> 64 -> 32 -> 16 -> 8 -> 4 -> 2 -> 1 (13 mips)
        assert_eq!(tex.total_mips, 13);
        assert_eq!(tex.resident_mips, 1);

        // Baseline resident mip is 1x1 or 4x4 block: 8 bytes
        assert!(tex.resident_vram_bytes() > 0);
        assert!(tex.full_vram_bytes() > tex.resident_vram_bytes());
    }

    #[test]
    fn test_progressive_streaming_and_distance_lod() {
        let mut streamer = TextureStreamer::new(512 * 1024 * 1024); // 512 MB budget

        let tex1 = StreamableTexture::new(
            TextureId(1),
            "close_building",
            2048,
            2048,
            TextureFormat::Bc7,
            Vec3::new(0.0, 0.0, 10.0), // 10m away
        );
        let tex2 = StreamableTexture::new(
            TextureId(2),
            "far_mountain",
            2048,
            2048,
            TextureFormat::Bc7,
            Vec3::new(0.0, 0.0, 1000.0), // 1000m away (horizon)
        );

        streamer.register_texture(tex1);
        streamer.register_texture(tex2);

        let cam_pos = Vec3::ZERO;
        let cam_dir = Vec3::new(0.0, 0.0, 1.0);

        streamer.update(cam_pos, cam_dir, 0.016);

        let close_tex = streamer.get_texture(TextureId(1)).unwrap();
        let far_tex = streamer.get_texture(TextureId(2)).unwrap();

        // Close texture should have upgraded to high resident mips
        assert!(close_tex.resident_mips > far_tex.resident_mips);
        assert_eq!(far_tex.resident_mips, 1); // Farthest remains at base ambient level
    }

    #[test]
    fn test_vram_budget_pressure_and_lru_eviction() {
        // Strict small budget of 2 MB
        let mut streamer = TextureStreamer::new(2 * 1024 * 1024);

        for i in 0..10 {
            let tex = StreamableTexture::new(
                TextureId(i),
                format!("texture_{}", i),
                1024,
                1024,
                TextureFormat::Bc1Dxt1,
                Vec3::new(0.0, 0.0, (i as f32 + 1.0) * 5.0),
            );
            streamer.register_texture(tex);
        }

        let cam_pos = Vec3::ZERO;
        let cam_dir = Vec3::new(0.0, 0.0, 1.0);

        // Trigger updates under budget pressure
        for _ in 0..5 {
            streamer.update(cam_pos, cam_dir, 0.016);
        }

        // VRAM usage must not exceed the specified budget
        assert!(streamer.current_vram_used() <= 2 * 1024 * 1024);
        assert!(streamer.stats().mips_evicted_this_frame > 0 || streamer.current_vram_used() > 0);
    }

    fn assert_cache_consistent(streamer: &TextureStreamer) {
        let mut total = 0;
        for (id, tex) in &streamer.textures {
            let cached = streamer
                .resident_bytes
                .get(id)
                .copied()
                .expect("missing resident byte cache entry");
            assert_eq!(cached, tex.resident_vram_bytes(), "cache mismatch for {id:?}");
            total += cached;
        }
        assert_eq!(total, streamer.vram_used_bytes);
        assert_eq!(streamer.resident_bytes.len(), streamer.textures.len());
    }

    #[test]
    fn pressure_shedding_demotes_the_farthest_texture_first() {
        // Three identical textures, all resident at five mips and all far enough
        // to want the baseline mip. The budget is exactly what they occupy, so
        // the 90% pressure threshold forces demotions; the ordering decides
        // which textures pay, and it must be the farthest one first.
        let build = |budget: usize| -> TextureStreamer {
            let mut streamer = TextureStreamer::new(budget);
            for (index, id) in [TextureId(1), TextureId(2), TextureId(3)]
                .iter()
                .enumerate()
            {
                let distance = 1.0e5 * 10f32.powi(index as i32);
                streamer.register_texture(StreamableTexture::new(
                    *id,
                    "far",
                    1024,
                    1024,
                    TextureFormat::Bc1Dxt1,
                    Vec3::new(0.0, 0.0, distance),
                ));
                force_resident(&mut streamer, *id, 5);
            }
            streamer
        };
        let occupied = build(usize::MAX / 2).current_vram_used();
        let mut streamer = build(occupied);

        streamer.update(Vec3::ZERO, Vec3::new(0.0, 0.0, 1.0), 0.016);

        let farthest = streamer.get_texture(TextureId(3)).expect("texture 3");
        assert!(
            farthest.resident_mips < 5,
            "the farthest texture must be the first one demoted, got {}",
            farthest.resident_mips
        );
        let nearest = streamer.get_texture(TextureId(1)).expect("texture 1");
        assert_eq!(
            nearest.resident_mips, 5,
            "the nearest texture must keep its mips while farther ones are shed"
        );
        assert_cache_consistent(&streamer);
    }

    fn force_resident(streamer: &mut TextureStreamer, id: TextureId, mips: u8) {
        let tex = streamer.textures.get_mut(&id).expect("texture");
        let old = streamer
            .resident_bytes
            .get(&id)
            .copied()
            .unwrap_or_else(|| tex.resident_vram_bytes());
        tex.resident_mips = mips.min(tex.total_mips);
        let new = tex.resident_vram_bytes();
        streamer.resident_bytes.insert(id, new);
        streamer.vram_used_bytes = streamer
            .vram_used_bytes
            .saturating_sub(old)
            .saturating_add(new);
    }

    #[test]
    fn test_resident_vram_bytes_at_matches_clone_based_size() {
        let tex = StreamableTexture::new(
            TextureId(7),
            "atlas",
            1024,
            512,
            TextureFormat::Bc3Dxt5,
            Vec3::ZERO,
        );
        for mips in 1..=tex.total_mips {
            let mut clone = tex.clone();
            clone.resident_mips = mips;
            assert_eq!(tex.resident_vram_bytes_at(mips), clone.resident_vram_bytes());
        }
    }

    #[test]
    fn test_resident_byte_cache_tracks_mip_changes_and_evictions() {
        // Small budget so updates promote and evict repeatedly.
        let mut streamer = TextureStreamer::new(32 * 1024);
        for i in 0..6 {
            streamer.register_texture(StreamableTexture::new(
                TextureId(i),
                format!("texture_{i}"),
                256,
                256,
                TextureFormat::Bc1Dxt1,
                Vec3::new(0.0, 0.0, (i as f32 + 1.0) * 4.0),
            ));
        }
        assert_cache_consistent(&streamer);

        let cam_pos = Vec3::ZERO;
        let cam_dir = Vec3::new(0.0, 0.0, 1.0);
        for _ in 0..6 {
            streamer.update(cam_pos, cam_dir, 0.016);
            assert_cache_consistent(&streamer);
            assert!(streamer.current_vram_used() <= 32 * 1024);
        }
    }

    #[test]
    fn test_request_dedup_per_texture() {
        let mut streamer = TextureStreamer::new(64 * 1024 * 1024);
        streamer.set_bandwidth_limit(0); // Keep requests queued across frames.
        streamer.register_texture(StreamableTexture::new(
            TextureId(1),
            "close",
            2048,
            2048,
            TextureFormat::Bc7,
            Vec3::new(0.0, 0.0, 5.0),
        ));

        let cam_pos = Vec3::ZERO;
        let cam_dir = Vec3::new(0.0, 0.0, 1.0);
        for _ in 0..3 {
            streamer.update(cam_pos, cam_dir, 0.016);
        }

        let queued: Vec<_> = streamer
            .request_queue
            .iter()
            .filter(|req| req.texture_id == TextureId(1))
            .collect();
        assert_eq!(queued.len(), 1, "duplicate requests queued for one texture");
        assert_eq!(
            streamer.queued_targets.get(&TextureId(1)).copied(),
            Some(queued[0].target_resident_mips)
        );
    }

    #[test]
    fn test_unchanged_focus_skips_update() {
        let mut streamer = TextureStreamer::new(64 * 1024 * 1024);
        streamer.register_texture(StreamableTexture::new(
            TextureId(1),
            "close",
            512,
            512,
            TextureFormat::Bc1Dxt1,
            Vec3::new(0.0, 0.0, 5.0),
        ));

        let cam_dir = Vec3::new(0.0, 0.0, 1.0);
        streamer.update(Vec3::ZERO, cam_dir, 0.016);
        let frame = streamer.frame_counter;
        let used = streamer.vram_used_bytes;

        // Identical focus: nothing is rebuilt.
        streamer.update(Vec3::ZERO, cam_dir, 0.016);
        assert_eq!(streamer.frame_counter, frame);
        assert_eq!(streamer.vram_used_bytes, used);
        assert_eq!(streamer.stats().mips_loaded_this_frame, 0);

        // Moving inside the same 64 m sector and yaw bucket also skips.
        streamer.update(Vec3::new(1.0, 0.0, 0.0), cam_dir, 0.016);
        assert_eq!(streamer.frame_counter, frame);

        // Crossing a sector boundary forces a real update.
        streamer.update(Vec3::new(65.0, 0.0, 0.0), cam_dir, 0.016);
        assert_eq!(streamer.frame_counter, frame + 1);

        // Vertical movement and pitch changes are part of the focus key too.
        streamer.update(Vec3::new(65.0, 65.0, 0.0), cam_dir, 0.016);
        assert_eq!(streamer.frame_counter, frame + 2);
        streamer.update(
            Vec3::new(65.0, 65.0, 0.0),
            Vec3::new(0.0, 1.0, 0.0),
            0.016,
        );
        assert_eq!(streamer.frame_counter, frame + 3);

        // Registering content invalidates the cached focus.
        streamer.register_texture(StreamableTexture::new(
            TextureId(2),
            "new",
            512,
            512,
            TextureFormat::Bc1Dxt1,
            Vec3::new(65.0, 65.0, 10.0),
        ));
        streamer.update(
            Vec3::new(65.0, 65.0, 0.0),
            Vec3::new(0.0, 1.0, 0.0),
            0.016,
        );
        assert_eq!(streamer.frame_counter, frame + 4);
    }

    #[test]
    fn test_eviction_orders_by_squared_distance_once_per_update() {
        let mut streamer = TextureStreamer::new(1024 * 1024 * 1024);
        for (id, z) in [(TextureId(1), 10.0), (TextureId(2), 100.0), (TextureId(3), 50.0)] {
            streamer.register_texture(StreamableTexture::new(
                id,
                "texture",
                1024,
                1024,
                TextureFormat::Bc1Dxt1,
                Vec3::new(0.0, 0.0, z),
            ));
            force_resident(&mut streamer, id, 5);
        }

        // Advance the frame so baseline last-access timestamps are not treated
        // as "accessed this frame".
        streamer.frame_counter = 1;
        let cam_pos = Vec3::ZERO;
        streamer.evict_lru(1, cam_pos, TextureId(99));
        assert_eq!(
            streamer.get_texture(TextureId(2)).unwrap().resident_mips,
            1,
            "farthest texture should be evicted first"
        );
        assert!(streamer.get_texture(TextureId(1)).unwrap().resident_mips > 1);

        // Re-promote the farthest texture: the cursor cached for this update
        // must not revisit it, proving the ordering is not rebuilt per eviction.
        force_resident(&mut streamer, TextureId(2), 5);
        streamer.evict_lru(1, cam_pos, TextureId(99));
        assert_eq!(
            streamer.get_texture(TextureId(3)).unwrap().resident_mips,
            1,
            "next farthest texture should be evicted"
        );
        assert_eq!(
            streamer.get_texture(TextureId(2)).unwrap().resident_mips,
            5,
            "a candidate must not be evicted twice in one update"
        );
        assert_eq!(streamer.stats().mips_evicted_this_frame, 2);
    }

    #[test]
    fn test_view_metrics_agree_with_lod_api() {
        let mut tex = StreamableTexture::new(
            TextureId(1),
            "metrics",
            2048,
            2048,
            TextureFormat::Bc7,
            Vec3::new(4.0, -2.0, 30.0),
        );
        tex.importance_bias = 1.7;

        let positions = [
            Vec3::ZERO,
            Vec3::new(1.0, 2.0, 3.0),
            Vec3::new(-500.0, 0.0, 0.0),
            tex.world_pos,
        ];
        let directions = [
            Vec3::new(0.0, 0.0, 1.0),
            Vec3::new(1.0, 0.0, 0.0),
            Vec3::new(0.0, 1.0, 0.0),
        ];
        for cam in positions {
            for dir in directions {
                let (dist, dot) = tex.view_metrics(cam, dir);
                let to_tex = tex.world_pos - cam;
                let expected_dist = to_tex.length().max(0.1);
                let expected_dot = (to_tex / expected_dist).dot(&dir).max(0.0);
                assert_eq!(dist, expected_dist);
                assert_eq!(dot, expected_dot);
                // The public LOD entry point is exactly the cached-metric table.
                assert_eq!(
                    tex.compute_desired_mips(cam, dir),
                    tex.desired_mips_for(dist, dot)
                );
            }
        }
    }

    #[test]
    fn test_request_priority_matches_view_metrics() {
        let mut streamer = TextureStreamer::new(1 << 30);
        streamer.set_bandwidth_limit(0); // Keep the request queued.
        let mut tex = StreamableTexture::new(
            TextureId(1),
            "close",
            2048,
            2048,
            TextureFormat::Bc7,
            Vec3::new(0.0, 0.0, 5.0),
        );
        tex.importance_bias = 2.5;
        streamer.register_texture(tex);

        let cam = Vec3::new(1.0, 2.0, 0.0);
        let dir = Vec3::new(0.3, 0.0, 1.0); // Not unit length: priority preserves that.
        streamer.update(cam, dir, 0.016);

        let tex = streamer.get_texture(TextureId(1)).unwrap();
        let (dist, dot) = tex.view_metrics(cam, dir);
        let expected = (1.0 / dist) * (1.0 + dot * 2.0) * tex.importance_bias;
        let request = streamer
            .request_queue
            .iter()
            .find(|req| req.texture_id == TextureId(1))
            .expect("request must stay queued with zero bandwidth");
        assert_eq!(request.priority, expected);
    }

    #[test]
    fn test_compact_request_queue_filters_stale_and_keeps_heap_order() {
        let mut streamer = TextureStreamer::new(1 << 20);
        streamer.register_texture(StreamableTexture::new(
            TextureId(1),
            "a",
            64,
            64,
            TextureFormat::Bc1Dxt1,
            Vec3::ZERO,
        ));
        // Compaction threshold for one texture: 1 * 2 + 16 = 18.
        for priority in 0..12 {
            streamer.request_queue.push(StreamingRequest {
                texture_id: TextureId(100 + priority),
                target_resident_mips: 2,
                priority: priority as f32,
            });
        }
        for (id, target, priority) in [
            (TextureId(1), 3u8, 5.0f32),
            (TextureId(2), 2, 9.0),
            (TextureId(3), 4, 1.0),
        ] {
            streamer.queued_targets.insert(id, target);
            streamer.request_queue.push(StreamingRequest {
                texture_id: id,
                target_resident_mips: target,
                priority,
            });
        }
        // 15 entries: below the threshold, nothing is touched.
        assert_eq!(streamer.request_queue.len(), 15);
        streamer.compact_request_queue();
        assert_eq!(streamer.request_queue.len(), 15);

        for priority in 0..5 {
            streamer.request_queue.push(StreamingRequest {
                texture_id: TextureId(200 + priority),
                target_resident_mips: 1,
                priority: 100.0 + priority as f32,
            });
        }
        assert_eq!(streamer.request_queue.len(), 20);
        streamer.compact_request_queue();
        assert_eq!(streamer.request_queue.len(), 3, "stale entries dropped");

        let mut order = Vec::new();
        while let Some(req) = streamer.request_queue.pop() {
            order.push(req.texture_id);
        }
        assert_eq!(
            order,
            vec![TextureId(2), TextureId(1), TextureId(3)],
            "survivors keep priority order after in-place heapify"
        );
    }

    #[test]
    fn test_streaming_request_order_is_total_and_deterministic() {
        let a = StreamingRequest {
            texture_id: TextureId(1),
            target_resident_mips: 1,
            priority: 1.0,
        };
        let b = StreamingRequest {
            texture_id: TextureId(2),
            target_resident_mips: 1,
            priority: 1.0,
        };
        let nan = StreamingRequest {
            texture_id: TextureId(3),
            target_resident_mips: 1,
            priority: f32::NAN,
        };
        assert!(a < b, "equal priorities break ties by texture id");
        assert_eq!(a.cmp(&b), b.cmp(&a).reverse());
        assert_eq!(a.cmp(&nan), nan.cmp(&a).reverse());
        assert!(a != nan);
        assert!(nan != a);
        assert_eq!(nan.cmp(&nan), Ordering::Equal);
    }

    /// A "no VRAM ceiling" budget must behave like one.
    ///
    /// The pressure check computed `vram_budget_bytes * 9 / 10`, which overflows
    /// `usize` for any budget above `usize::MAX / 9`: debug builds panicked, and
    /// release builds wrapped to a tiny ceiling that made every texture look
    /// over budget, permanently demoting the whole streamer to baseline mips.
    #[test]
    fn test_unbounded_vram_budget_keeps_mips_under_no_pressure() {
        let mut streamer = TextureStreamer::new(usize::MAX);
        streamer.register_texture(StreamableTexture::new(
            TextureId(1),
            "near",
            1024,
            1024,
            TextureFormat::Bc1Dxt1,
            Vec3::new(0.0, 0.0, 5.0),
        ));

        streamer.update(Vec3::ZERO, Vec3::new(0.0, 0.0, 1.0), 0.016);
        let promoted = streamer.get_texture(TextureId(1)).expect("texture").resident_mips;
        assert!(
            promoted > 1,
            "a close texture promotes to more than the baseline mip"
        );

        // Now the texture is far past its desired LOD, but there is no budget
        // pressure at all, so nothing may be shed.
        streamer.update(
            Vec3::new(0.0, 0.0, 10_000.0),
            Vec3::new(0.0, 0.0, -1.0),
            0.016,
        );
        assert_eq!(
            streamer.get_texture(TextureId(1)).expect("texture").resident_mips,
            promoted,
            "an unbounded budget must not shed mips"
        );
        assert_eq!(streamer.stats().mips_evicted_this_frame, 0);
        assert_cache_consistent(&streamer);
    }

    /// `compute_mip_bytes` is public and is fed parser-declared dimensions, so
    /// its block and pixel math must not overflow: `w * h * 4` overflowed `u32`
    /// for a legal 64k x 64k RGBA8 declaration (and `blocks * 16` for BC3/BC7).
    #[test]
    fn test_mip_bytes_do_not_overflow_for_large_declared_dimensions() {
        let dimension = 65_536u32;
        let edge = dimension as usize / 4;
        assert_eq!(
            TextureFormat::Rgba8.compute_mip_bytes(dimension, dimension),
            dimension as usize * dimension as usize * 4,
            "RGBA8 full-surface byte count"
        );
        assert_eq!(
            TextureFormat::Bc3Dxt5.compute_mip_bytes(dimension, dimension),
            edge * edge * 16,
            "BC3 block byte count"
        );
        assert_eq!(
            TextureFormat::Bc7.compute_mip_bytes(dimension, dimension),
            edge * edge * 16,
            "BC7 block byte count"
        );
        assert_eq!(
            TextureFormat::Bc1Dxt1.compute_mip_bytes(dimension, dimension),
            edge * edge * 8,
            "BC1 block byte count"
        );
    }

    /// Eviction must be a function of the streamer's contents, not of the
    /// `HashMap` seed: two candidates that are equally far and equally old are
    /// ordered by texture id, so identically-built streamers evict the same one.
    #[test]
    fn test_eviction_victim_is_instance_independent() {
        let mut outcomes = Vec::new();
        for _ in 0..12 {
            let mut streamer = TextureStreamer::new(1024 * 1024);
            // Mirror-image placements: equal squared distance, equal LOD, equal
            // importance and the same baseline access frame.
            for (id, z) in [(TextureId(1), 100.0f32), (TextureId(2), -100.0f32)] {
                streamer.register_texture(StreamableTexture::new(
                    id,
                    "mirror",
                    256,
                    256,
                    TextureFormat::Bc1Dxt1,
                    Vec3::new(0.0, 0.0, z),
                ));
                force_resident(&mut streamer, id, 4);
            }
            // Advance the frame so the baseline access stamp is not "this frame".
            streamer.frame_counter = 7;
            streamer.evict_lru(1, Vec3::ZERO, TextureId(99));
            outcomes.push((
                streamer.get_texture(TextureId(1)).expect("texture").resident_mips,
                streamer.get_texture(TextureId(2)).expect("texture").resident_mips,
            ));
        }
        assert!(
            outcomes.windows(2).all(|pair| pair[0] == pair[1]),
            "the eviction victim must not depend on hash iteration order: {outcomes:?}"
        );
        assert_eq!(
            outcomes[0],
            (1, 4),
            "the lower texture id loses an exact distance/age tie"
        );
    }

    /// The mip-shedding pass under budget pressure has the same contract: the
    /// shed set must not depend on hash iteration order. Previously each
    /// demotion lowered the running total that the very next texture's pressure
    /// test compared against, so which textures shed depended on visit order.
    #[test]
    fn test_pressure_demotion_is_instance_independent() {
        // Three textures claiming the same footprint: 4 mips of 256x256 BC1 is
        // 56 B each, 168 B total. A 150 B budget is over the 90% mark until one
        // of them sheds down to its baseline mip (8 B, freeing 48 B).
        let mut outcomes = Vec::new();
        for _ in 0..12 {
            let mut streamer = TextureStreamer::new(150);
            for id in 1..=3u64 {
                streamer.register_texture(StreamableTexture::new(
                    TextureId(id),
                    "co-located",
                    256,
                    256,
                    TextureFormat::Bc1Dxt1,
                    Vec3::ZERO,
                ));
                force_resident(&mut streamer, TextureId(id), 4);
            }
            streamer.update(
                Vec3::new(0.0, 0.0, -2_000.0),
                Vec3::new(0.0, 0.0, -1.0),
                0.016,
            );
            outcomes.push(
                (1..=3u64)
                    .map(|id| {
                        streamer
                            .get_texture(TextureId(id))
                            .expect("texture")
                            .resident_mips
                    })
                    .collect::<Vec<_>>(),
            );
            assert_cache_consistent(&streamer);
        }
        assert!(
            outcomes.windows(2).all(|pair| pair[0] == pair[1]),
            "the shed set must not depend on hash iteration order: {outcomes:?}"
        );
        assert_eq!(
            outcomes[0],
            vec![1, 4, 4],
            "only as many textures shed as the budget needs, lowest id first"
        );
    }

    /// A promotion the VRAM budget cannot satisfy must be reported, so a caller
    /// can tell "every texture sits at its target LOD" from "this frame was
    /// starved". The refused request leaves the queue for a retry next update,
    /// so the starve counter is the only evidence left in the frame's stats.
    #[test]
    fn test_starved_request_is_reported_in_stats() {
        // Room for the ambient baseline mip of both textures and nothing else.
        let mut streamer = TextureStreamer::new(32);
        streamer.register_texture(StreamableTexture::new(
            TextureId(1),
            "horizon",
            256,
            256,
            TextureFormat::Bc1Dxt1,
            Vec3::new(0.0, 0.0, 900.0),
        ));
        streamer.register_texture(StreamableTexture::new(
            TextureId(2),
            "near",
            256,
            256,
            TextureFormat::Bc1Dxt1,
            Vec3::new(0.0, 0.0, 5.0),
        ));

        streamer.update(Vec3::ZERO, Vec3::new(0.0, 0.0, 1.0), 0.016);

        assert_eq!(
            streamer
                .get_texture(TextureId(2))
                .expect("texture")
                .resident_mips,
            1,
            "the promotion does not fit and there is nothing to shed"
        );
        assert_eq!(
            streamer.stats().starved_requests_this_frame,
            1,
            "the refused promotion must be reported, not silently dropped"
        );
        assert_eq!(
            streamer.stats().pending_requests_count,
            1,
            "a starved request is still pending work"
        );
        assert_eq!(streamer.stats().bytes_streamed_this_frame, 0);
    }

    /// Declared dimensions come from texture headers, so they can be the full
    /// `u32` range. The per-mip byte count already saturates, but the *sum* over
    /// mips used to overflow `usize` (a debug panic in `full_vram_bytes` /
    /// `resident_vram_bytes_at`), and registering two such textures overflowed
    /// the resident total as well.
    #[test]
    fn test_huge_declared_dimensions_saturate_vram_accounting() {
        let huge = StreamableTexture::new(
            TextureId(1),
            "huge",
            u32::MAX,
            u32::MAX,
            TextureFormat::Rgba8,
            Vec3::ZERO,
        );
        assert_eq!(
            huge.full_vram_bytes(),
            usize::MAX,
            "the mip sum must saturate instead of overflowing"
        );
        assert_eq!(
            huge.resident_vram_bytes_at(huge.total_mips),
            usize::MAX,
            "the resident mip sum must saturate too"
        );

        let mut streamer = TextureStreamer::new(usize::MAX);
        streamer.register_texture(huge);
        // Promote the first texture to full resolution: its footprint
        // saturates the resident total.
        let total_mips = streamer
            .get_texture(TextureId(1))
            .expect("texture")
            .total_mips;
        force_resident(&mut streamer, TextureId(1), total_mips);
        assert_eq!(streamer.current_vram_used(), usize::MAX);

        streamer.register_texture(StreamableTexture::new(
            TextureId(2),
            "huge again",
            u32::MAX,
            u32::MAX,
            TextureFormat::Rgba8,
            Vec3::ZERO,
        ));
        assert_eq!(
            streamer.current_vram_used(),
            usize::MAX,
            "registration must saturate, not overflow"
        );
        // A saturated budget must keep updating without panicking.
        streamer.update(Vec3::ZERO, Vec3::new(0.0, 0.0, 1.0), 0.016);
        assert_eq!(streamer.current_vram_used(), usize::MAX);
    }

    /// A non-finite camera is not a viewpoint. `f32::max` ignores NaN, so a NaN
    /// camera position turned the distance floor into 0.1 m: every texture was
    /// priced as ultra-close and promoted to its full pyramid. Worse, the
    /// NaN-derived focus key was cached like a real one, so the next valid
    /// update in that sector skipped as "unchanged" and the over-promoted mips
    /// were never re-evaluated.
    #[test]
    fn test_non_finite_camera_is_rejected_without_promoting_or_caching_focus() {
        let mut streamer = TextureStreamer::new(1 << 30);
        streamer.register_texture(StreamableTexture::new(
            TextureId(1),
            "far",
            1024,
            1024,
            TextureFormat::Bc1Dxt1,
            Vec3::new(0.0, 0.0, 1000.0),
        ));
        let dir = Vec3::new(0.0, 0.0, 1.0);
        // A valid camera two sectors away, so the NaN position's sector-0 key
        // is a genuine change and forces the rebuild under test.
        streamer.update(Vec3::new(128.0, 0.0, 0.0), dir, 0.016);
        let frame = streamer.frame_counter;
        let baseline = streamer
            .get_texture(TextureId(1))
            .expect("texture")
            .resident_mips;
        assert_eq!(baseline, 1, "a 1 km texture sits at the ambient baseline");

        streamer.update(Vec3::new(f32::NAN, 0.0, 0.0), dir, 0.016);

        assert_eq!(
            streamer
                .get_texture(TextureId(1))
                .expect("texture")
                .resident_mips,
            baseline,
            "a NaN camera must not be read as ultra-close"
        );
        assert_eq!(
            streamer.frame_counter, frame,
            "an invalid camera is not a new streaming frame"
        );

        // The NaN frame must not have cached a focus key that makes the next
        // valid update in the same sector skip: the texture is still at its
        // baseline and must be re-evaluated (and here, stays baseline).
        streamer.update(Vec3::ZERO, dir, 0.016);
        assert_eq!(
            streamer
                .get_texture(TextureId(1))
                .expect("texture")
                .resident_mips,
            baseline,
            "the poisoned focus must not freeze an over-promoted LOD"
        );
    }

    /// Header edge cases: a zero-size declaration still costs one mip block,
    /// and re-registering an id replaces its footprint instead of doubling it.
    #[test]
    fn test_zero_size_and_reregistered_textures_keep_accounting_exact() {
        let mut streamer = TextureStreamer::new(1024);
        streamer.register_texture(StreamableTexture::new(
            TextureId(1),
            "zero",
            0,
            0,
            TextureFormat::Bc1Dxt1,
            Vec3::ZERO,
        ));
        let zero = streamer.get_texture(TextureId(1)).expect("texture");
        assert_eq!(zero.total_mips, 1, "a zero-size texture is one mip");
        let zero_bytes = zero.resident_vram_bytes();
        assert!(zero_bytes > 0, "the block math floors dimensions at 1");
        assert_eq!(streamer.current_vram_used(), zero_bytes);

        // Same id again: the old footprint is replaced, not added.
        streamer.register_texture(StreamableTexture::new(
            TextureId(1),
            "zero",
            0,
            0,
            TextureFormat::Bc1Dxt1,
            Vec3::ZERO,
        ));
        assert_eq!(streamer.current_vram_used(), zero_bytes);
        assert_eq!(streamer.stats().total_registered_textures, 1);

        // Replaced by a different declaration: the total follows the new
        // texture instead of retaining the old footprint (the ambient baseline
        // is one block for both, so a double count would read 2x).
        streamer.register_texture(StreamableTexture::new(
            TextureId(1),
            "big",
            256,
            256,
            TextureFormat::Bc1Dxt1,
            Vec3::ZERO,
        ));
        let replaced = streamer.get_texture(TextureId(1)).expect("texture");
        assert_eq!(replaced.base_width, 256);
        assert_eq!(
            streamer.current_vram_used(),
            replaced.resident_vram_bytes()
        );
        assert_eq!(streamer.current_vram_used(), zero_bytes);
        assert_cache_consistent(&streamer);
    }

    /// A budget smaller than one baseline mip cannot be honored: the ambient
    /// baseline is always resident by contract. The streamer must report the
    /// starvation and keep exact accounting instead of underflowing or
    /// pretending the promotion fit.
    #[test]
    fn test_budget_below_one_baseline_starves_without_underflow() {
        let mut streamer = TextureStreamer::new(0);
        streamer.register_texture(StreamableTexture::new(
            TextureId(1),
            "near",
            256,
            256,
            TextureFormat::Bc1Dxt1,
            Vec3::new(0.0, 0.0, 5.0),
        ));
        let baseline = streamer
            .get_texture(TextureId(1))
            .expect("texture")
            .resident_vram_bytes();
        assert_eq!(streamer.current_vram_used(), baseline);

        streamer.update(Vec3::ZERO, Vec3::new(0.0, 0.0, 1.0), 0.016);

        assert_eq!(
            streamer
                .get_texture(TextureId(1))
                .expect("texture")
                .resident_mips,
            1
        );
        assert_eq!(streamer.current_vram_used(), baseline);
        assert_eq!(streamer.stats().starved_requests_this_frame, 1);
        assert_cache_consistent(&streamer);
    }

    /// A texture whose position is not a number has no distance. `f32::max`
    /// ignores NaN, so the distance floor made it the *closest* texture: it
    /// outranked real nearby geometry and streamed to full resolution.
    #[test]
    fn test_nan_texture_position_does_not_outrank_real_geometry() {
        let mut streamer = TextureStreamer::new(1 << 20);
        streamer.set_bandwidth_limit(0); // Keep requests queued for inspection.
        streamer.register_texture(StreamableTexture::new(
            TextureId(1),
            "malformed",
            1024,
            1024,
            TextureFormat::Bc7,
            Vec3::new(f32::NAN, 0.0, 0.0),
        ));
        streamer.register_texture(StreamableTexture::new(
            TextureId(2),
            "near",
            1024,
            1024,
            TextureFormat::Bc7,
            Vec3::new(0.0, 0.0, 5.0),
        ));

        streamer.update(Vec3::ZERO, Vec3::new(0.0, 0.0, 1.0), 0.016);

        assert!(
            streamer
                .request_queue
                .iter()
                .all(|req| req.texture_id != TextureId(1)),
            "a NaN position must not be priced as ultra-close"
        );
        assert!(
            streamer
                .request_queue
                .iter()
                .any(|req| req.texture_id == TextureId(2)),
            "the genuinely near texture still streams"
        );
    }

    /// Repeatedly re-registering a header-max texture at a saturated budget
    /// used to overflow the cumulative streamed-bytes counter (`usize` ->
    /// `u64`, debug panic): each promotion reports ~`usize::MAX` bytes and the
    /// plain `+=` wrapped on the second one.
    #[test]
    fn test_cumulative_streamed_bytes_saturate_across_huge_reregistrations() {
        let huge = || {
            StreamableTexture::new(
                TextureId(1),
                "huge",
                u32::MAX,
                u32::MAX,
                TextureFormat::Rgba8,
                Vec3::ZERO,
            )
        };
        let mut streamer = TextureStreamer::new(usize::MAX);
        let cam = Vec3::ZERO;
        let dir = Vec3::new(0.0, 0.0, 1.0);

        streamer.register_texture(huge());
        streamer.update(cam, dir, 0.016);
        let first = streamer.stats().cumulative_bytes_streamed;
        assert!(first > 0, "the header-max promotion must be priced");

        streamer.register_texture(huge());
        streamer.update(cam, dir, 0.016);
        assert!(
            streamer.stats().cumulative_bytes_streamed >= first,
            "the counter must saturate, not wrap or panic"
        );
    }

    /// Eviction accumulates the bytes it frees across candidates in one call.
    /// With two saturated footprints each freeing more than `usize::MAX / 2`,
    /// the second addition used to overflow (debug panic) even though the
    /// first candidate alone could not satisfy the request.
    #[test]
    fn test_eviction_byte_tally_saturates_for_huge_footprints() {
        let mut streamer = TextureStreamer::new(usize::MAX / 2);
        for id in [TextureId(1), TextureId(2)] {
            streamer.register_texture(StreamableTexture::new(
                id,
                "huge",
                u32::MAX,
                u32::MAX,
                TextureFormat::Bc1Dxt1,
                Vec3::ZERO,
            ));
            let total = streamer.get_texture(id).expect("texture").total_mips;
            force_resident(&mut streamer, id, total);
        }
        // Promotion of a third header-max texture needs more than one
        // candidate can free.
        streamer.register_texture(StreamableTexture::new(
            TextureId(3),
            "huge again",
            u32::MAX,
            u32::MAX,
            TextureFormat::Rgba8,
            Vec3::ZERO,
        ));

        streamer.update(Vec3::ZERO, Vec3::new(0.0, 0.0, 1.0), 0.016);

        assert_eq!(
            streamer.get_texture(TextureId(1)).expect("texture").resident_mips,
            1,
            "the first candidate was evicted to its baseline"
        );
        assert_eq!(
            streamer.get_texture(TextureId(2)).expect("texture").resident_mips,
            1,
            "the second candidate was evicted to its baseline"
        );
    }
}
