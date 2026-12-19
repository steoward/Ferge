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

    /// Dimensions of mip `level`: each level halves the base size, floored at
    /// one texel.
    ///
    /// `total_mips` (and therefore the levels this is called with) is a public
    /// header field, so it can be larger than 32: `1u32 << level` panicked in
    /// debug builds past that point even though every `u32` dimension has
    /// already reached one texel. Shifting past the width of the dimension
    /// returns the floor instead.
    fn mip_dimension(base: u32, level: u8) -> u32 {
        if level >= 32 {
            1
        } else {
            (base >> level).max(1)
        }
    }

    /// Computes the VRAM footprint in bytes if `resident_mips` levels were resident.
    ///
    /// This lets the streamer price a promotion without cloning the texture.
    pub fn resident_vram_bytes_at(&self, resident_mips: u8) -> usize {
        // `total_mips` is a public header field and can be zero; a texture
        // always has at least the ambient baseline level. Clamping against the
        // raw field panicked (`clamp` requires min <= max).
        let total_mips = self.total_mips.max(1);
        let resident_mips = resident_mips.clamp(1, total_mips);
        let mut bytes: usize = 0;
        let coarsest_level = total_mips - 1;
        let start_level = coarsest_level.saturating_sub(resident_mips.saturating_sub(1));

        for level in start_level..=coarsest_level {
            let w = Self::mip_dimension(self.base_width, level);
            let h = Self::mip_dimension(self.base_height, level);
            // Dimensions come from headers: a single mip can already saturate.
            bytes = bytes.saturating_add(self.format.compute_mip_bytes(w, h));
        }
        bytes
    }

    /// Total VRAM bytes if all mips up to Mip 0 (native full resolution) were loaded.
    pub fn full_vram_bytes(&self) -> usize {
        let mut bytes: usize = 0;
        for level in 0..self.total_mips.max(1) {
            let w = Self::mip_dimension(self.base_width, level);
            let h = Self::mip_dimension(self.base_height, level);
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
    /// Exact resident total. A `usize` total saturated to `usize::MAX` and
    /// then lost bytes when a footprint was subtracted back out (saturating
    /// arithmetic is not a group): after one `u32::MAX` footprint saturated the
    /// total, replacing or evicting it left the counter far below the actual
    /// resident set. `u128` holds the sum of any realistic texture count
    /// exactly; the public view saturates on read.
    vram_used_exact: u128,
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
            vram_used_exact: 0,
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
    pub fn register_texture(&mut self, mut texture: StreamableTexture) {
        // Mip counts are public header fields. A zero total made the resident
        // clamp panic (`min > max`), a total past the u32 range overflowed the
        // mip shift, and a resident count outside `[1, total]` made the texture
        // report mips it does not have. Normalize once on entry so everything
        // stored is self-consistent.
        texture.total_mips = texture.total_mips.max(1);
        texture.resident_mips = texture.resident_mips.clamp(1, texture.total_mips);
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
            self.vram_used_exact = self
                .vram_used_exact
                .saturating_sub(previous_bytes as u128);
        }
        self.resident_bytes.insert(id, initial_bytes);
        // A header-declared texture can already saturate the footprint.
        self.vram_used_exact = self.vram_used_exact.saturating_add(initial_bytes as u128);
        self.queued_targets.remove(&id);
        // New content must be evaluated even if the camera has not moved.
        self.last_focus = None;
        self.stats.total_registered_textures = self.textures.len();
        self.stats.current_vram_used_bytes = self.vram_used_saturated();
    }

    /// Removes a registered texture and its resident footprint.
    ///
    /// Queued requests for the id become stale and are dropped when popped,
    /// and the cached focus is invalidated so the next update re-evaluates the
    /// remaining set. Returns whether the id was registered.
    pub fn unregister_texture(&mut self, id: TextureId) -> bool {
        let Some(texture) = self.textures.remove(&id) else {
            return false;
        };
        let bytes = self
            .resident_bytes
            .remove(&id)
            .unwrap_or_else(|| texture.resident_vram_bytes());
        self.vram_used_exact = self.vram_used_exact.saturating_sub(bytes as u128);
        self.queued_targets.remove(&id);
        self.last_focus = None;
        self.stats.total_registered_textures = self.textures.len();
        self.stats.current_vram_used_bytes = self.vram_used_saturated();
        true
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
                if self.vram_used_saturated() <= threshold {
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

            if self.vram_used_saturated().saturating_add(delta) > self.vram_budget_bytes {
                self.evict_lru(delta, camera_pos, req.texture_id);
                if self.vram_used_saturated().saturating_add(delta) > self.vram_budget_bytes {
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
                self.vram_used_exact = self.vram_used_exact.saturating_add(delta as u128);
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
        self.stats.current_vram_used_bytes = self.vram_used_saturated();
    }

    /// Saturating public view of the exact resident total.
    ///
    /// Everything outside (budget checks, telemetry, `current_vram_used`)
    /// keeps the historical `usize` semantics; only the accumulator itself is
    /// exact so a subtraction cannot lose bytes a saturated `usize` total
    /// already dropped.
    fn vram_used_saturated(&self) -> usize {
        usize::try_from(self.vram_used_exact).unwrap_or(usize::MAX)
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
            self.vram_used_exact = self.vram_used_exact.saturating_sub(freed as u128);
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
                self.vram_used_exact = self.vram_used_exact.saturating_sub(freed as u128);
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
        self.vram_used_saturated()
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
        assert_eq!(total, streamer.current_vram_used());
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
        streamer.vram_used_exact = streamer
            .vram_used_exact
            .saturating_sub(old as u128)
            .saturating_add(new as u128);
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
        let used = streamer.current_vram_used();

        // Identical focus: nothing is rebuilt.
        streamer.update(Vec3::ZERO, cam_dir, 0.016);
        assert_eq!(streamer.frame_counter, frame);
        assert_eq!(streamer.current_vram_used(), used);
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

    // =================== Reference-model check ===================
    //
    // The streamer is a stateful accountant: the resident set, every per-texture
    // byte count and the running total must equal an independent computation
    // over what is actually registered, and no texture may ever report a mip
    // above its declaration. This model keeps that truth separately (size, mip
    // level, priority, resident flag, total bytes, focus) and drives the
    // streamer through a fixed-seed random script of register/re-register with
    // different sizes, unregister, camera moves (finite, NaN, huge), budget and
    // bandwidth changes, priority changes, duplicate ids, mip requests and
    // header-declared `u32::MAX` footprints - with hostile public fields mixed
    // in - asserting the invariants after every step.

    /// SplitMix64: fixed seed, dependency-free, identical on every run.
    struct ModelRng(u64);

    impl ModelRng {
        fn new(seed: u64) -> Self {
            Self(seed)
        }

        fn next_u64(&mut self) -> u64 {
            self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
            let mut z = self.0;
            z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
            z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
            z ^ (z >> 31)
        }

        fn below(&mut self, bound: u32) -> u32 {
            (self.next_u64() % u64::from(bound)) as u32
        }

        fn unit(&mut self) -> f32 {
            // 24 exactly-representable bits.
            ((self.next_u64() >> 40) as f32) / ((1u64 << 24) as f32)
        }

        fn range(&mut self, low: f32, high: f32) -> f32 {
            low + (high - low) * self.unit()
        }

        fn pick<T: Copy>(&mut self, items: &[T]) -> T {
            items[self.below(items.len() as u32) as usize]
        }
    }

    /// Independent mip footprint: an explicit level loop with 128-bit
    /// intermediate math, saturating only at the public `usize` edge (the same
    /// edge the streamer's per-mip sum saturates at).
    fn model_mip_bytes(
        width: u32,
        height: u32,
        format: TextureFormat,
        total_mips: u8,
        resident_mips: u8,
    ) -> usize {
        let total = u32::from(total_mips.max(1));
        let resident = u32::from(resident_mips.clamp(1, total_mips.max(1)));
        let coarsest = total - 1;
        let start = coarsest.saturating_sub(resident - 1);
        let mut sum = 0usize;
        for level in start..=coarsest {
            let w = if level >= 32 { 1 } else { (width >> level).max(1) };
            let h = if level >= 32 { 1 } else { (height >> level).max(1) };
            let blocks_x = u128::from(w).div_ceil(4);
            let blocks_y = u128::from(h).div_ceil(4);
            let bytes = match format {
                TextureFormat::Bc1Dxt1 => blocks_x * blocks_y * 8,
                TextureFormat::Bc3Dxt5 | TextureFormat::Bc7 => blocks_x * blocks_y * 16,
                TextureFormat::Rgba8 => u128::from(w) * u128::from(h) * 4,
            };
            sum = sum.saturating_add(usize::try_from(bytes).unwrap_or(usize::MAX));
        }
        sum
    }

    /// Independent restatement of the documented LOD table (15/40/100/250 m,
    /// facing term, importance bias).
    fn model_desired_mips(entry: &ModelTexture, camera_pos: Vec3, camera_dir: Vec3) -> u8 {
        let spec = &entry.spec;
        let to_texture = spec.world_pos - camera_pos;
        let length = to_texture.length();
        let distance = if length.is_nan() {
            f32::MAX
        } else if length < 0.1 {
            0.1
        } else {
            length
        };
        let facing = (to_texture / distance).dot(&camera_dir);
        let facing = if facing.is_nan() || facing < 0.0 {
            0.0
        } else {
            facing
        };
        let raw_bias = spec.importance_bias;
        let bias = if raw_bias.is_nan() || raw_bias < 0.1 {
            0.1
        } else {
            raw_bias
        };
        let effective = distance / (1.0 + facing * 1.5) / bias;
        let total = entry.total_mips;
        if effective < 15.0 {
            total
        } else if effective < 40.0 {
            total.saturating_sub(1).max(1)
        } else if effective < 100.0 {
            total.saturating_sub(2).max(1)
        } else if effective < 250.0 {
            total.saturating_sub(3).max(1)
        } else {
            1
        }
    }

    #[derive(Clone, Debug)]
    struct ModelSpec {
        id: TextureId,
        width: u32,
        height: u32,
        format: TextureFormat,
        world_pos: Vec3,
        bounding_radius: f32,
        importance_bias: f32,
        declared_total_mips: u8,
        declared_resident_mips: u8,
    }

    impl ModelSpec {
        fn build(&self) -> StreamableTexture {
            StreamableTexture {
                id: self.id,
                name: format!("texture_{}", self.id.0),
                base_width: self.width,
                base_height: self.height,
                format: self.format,
                total_mips: self.declared_total_mips,
                resident_mips: self.declared_resident_mips,
                world_pos: self.world_pos,
                bounding_radius: self.bounding_radius,
                importance_bias: self.importance_bias,
                last_access_frame: 0,
            }
        }

        fn total_mips(&self) -> u8 {
            self.declared_total_mips.max(1)
        }

        fn resident_mips(&self) -> u8 {
            self.declared_resident_mips.clamp(1, self.total_mips())
        }
    }

    struct ModelTexture {
        spec: ModelSpec,
        total_mips: u8,
        resident_mips: u8,
        resident: bool,
    }

    struct ReferenceModel {
        textures: HashMap<TextureId, ModelTexture>,
        budget: usize,
        focus: Option<(Vec3, Vec3)>,
    }

    impl ReferenceModel {
        fn new(budget: usize) -> Self {
            Self {
                textures: HashMap::new(),
                budget,
                focus: None,
            }
        }

        fn register(&mut self, spec: ModelSpec) {
            let total_mips = spec.total_mips();
            let resident_mips = spec.resident_mips();
            self.textures.insert(
                spec.id,
                ModelTexture {
                    spec,
                    total_mips,
                    resident_mips,
                    resident: true,
                },
            );
            // `register_texture` invalidates the cached focus so the new
            // content is evaluated even if the camera has not moved.
            self.focus = None;
        }

        fn unregister(&mut self, id: TextureId) {
            if let Some(entry) = self.textures.get_mut(&id) {
                if entry.resident {
                    entry.resident = false;
                    // Only a real removal invalidates the cached focus; a
                    // no-op unregister changes nothing.
                    self.focus = None;
                }
            }
        }

        fn resident_entries(&self) -> impl Iterator<Item = (&TextureId, &ModelTexture)> + '_ {
            self.textures.iter().filter(|(_, entry)| entry.resident)
        }

        fn texture_bytes(entry: &ModelTexture) -> usize {
            model_mip_bytes(
                entry.spec.width,
                entry.spec.height,
                entry.spec.format,
                entry.total_mips,
                entry.resident_mips,
            )
        }

        fn total_bytes(&self) -> usize {
            self.resident_entries().fold(0usize, |acc, (_, entry)| {
                acc.saturating_add(Self::texture_bytes(entry))
            })
        }

        /// The whole-pyramid truth: the resident set, every cached byte count,
        /// the running total, mip legality, telemetry and focus.
        fn check(&self, streamer: &TextureStreamer, context: &str) {
            let mut expected_ids: Vec<TextureId> =
                self.resident_entries().map(|(id, _)| *id).collect();
            expected_ids.sort();
            let mut actual_ids: Vec<TextureId> = streamer.textures.keys().copied().collect();
            actual_ids.sort();
            assert_eq!(actual_ids, expected_ids, "resident set diverged ({context})");
            assert_eq!(
                streamer.resident_bytes.len(),
                streamer.textures.len(),
                "byte cache size ({context})"
            );

            for (id, entry) in self.resident_entries() {
                let tex = streamer
                    .textures
                    .get(id)
                    .unwrap_or_else(|| panic!("model resident {id:?} missing from streamer ({context})"));
                assert!(tex.total_mips >= 1, "texture {id:?} declares no mip ({context})");
                assert!(
                    tex.resident_mips >= 1,
                    "texture {id:?} reports zero resident mips ({context})"
                );
                assert!(
                    tex.resident_mips <= tex.total_mips,
                    "texture {id:?} reports mip {} above its declared {} ({context})",
                    tex.resident_mips,
                    tex.total_mips
                );
                assert_eq!(tex.total_mips, entry.total_mips, "total mips for {id:?} ({context})");
                assert_eq!(
                    tex.resident_mips, entry.resident_mips,
                    "resident mips for {id:?} ({context})"
                );
                assert_eq!(tex.base_width, entry.spec.width, "width for {id:?} ({context})");
                assert_eq!(tex.base_height, entry.spec.height, "height for {id:?} ({context})");
                assert_eq!(tex.format, entry.spec.format, "format for {id:?} ({context})");
                assert_eq!(
                    tex.importance_bias.to_bits(),
                    entry.spec.importance_bias.to_bits(),
                    "importance bias for {id:?} ({context})"
                );

                let bytes = Self::texture_bytes(entry);
                assert_eq!(
                    streamer.resident_bytes.get(id).copied(),
                    Some(bytes),
                    "cached bytes for {id:?} ({context})"
                );
                assert_eq!(
                    tex.resident_vram_bytes(),
                    bytes,
                    "texture bytes for {id:?} ({context})"
                );
            }
            let expected_total = self.total_bytes();
            assert_eq!(
                streamer.current_vram_used(),
                expected_total,
                "resident total ({context})"
            );
            assert_eq!(
                streamer.stats().current_vram_used_bytes,
                expected_total,
                "stats total ({context})"
            );
            assert_eq!(
                streamer.stats().total_registered_textures,
                streamer.textures.len(),
                "registered count ({context})"
            );

            for (id, target) in &streamer.queued_targets {
                let tex = streamer
                    .textures
                    .get(id)
                    .unwrap_or_else(|| panic!("queued target for unregistered {id:?} ({context})"));
                assert!(
                    *target >= 1 && *target <= tex.total_mips,
                    "queued target {target} outside 1..={} for {id:?} ({context})",
                    tex.total_mips
                );
                assert!(
                    streamer
                        .request_queue
                        .iter()
                        .any(|req| req.texture_id == *id && req.target_resident_mips == *target),
                    "queued target without a heap entry for {id:?} ({context})"
                );
            }

            match self.focus {
                Some((pos, dir)) => assert_eq!(
                    streamer.last_focus,
                    Some(FocusKey::new(pos, dir)),
                    "focus is not the last finite camera ({context})"
                ),
                None => assert_eq!(
                    streamer.last_focus, None,
                    "focus cache must be empty after invalidation ({context})"
                ),
            }
        }

        /// What one `update` may and may not have done, checked against the
        /// pre-update state, then the streamer becomes the authority for the
        /// reached mip levels.
        #[allow(clippy::too_many_arguments)]
        fn observe_update(
            &mut self,
            streamer: &TextureStreamer,
            camera_pos: Vec3,
            camera_dir: Vec3,
            vram_before: usize,
            frame_before: u64,
            queued_before: &HashMap<TextureId, u8>,
            context: &str,
        ) {
            let ran = streamer.frame_counter > frame_before;
            let dir = if is_finite(camera_dir) {
                camera_dir
            } else {
                Vec3::ZERO
            };
            if is_finite(camera_pos) {
                self.focus = Some((camera_pos, dir));
            }

            let desired: HashMap<TextureId, u8> = self
                .resident_entries()
                .map(|(id, entry)| (*id, model_desired_mips(entry, camera_pos, dir)))
                .collect();

            if ran {
                let stats = streamer.stats();
                for (id, entry) in self.resident_entries() {
                    let tex = streamer.textures.get(id).expect("resident texture");
                    let before = entry.resident_mips;
                    let after = tex.resident_mips;
                    let want = desired[id];
                    if after > before {
                        let queued = queued_before.get(id).copied().unwrap_or(0);
                        assert!(
                            after >= want,
                            "promoted {id:?} to {after}, below desired {want} ({context})"
                        );
                        assert!(
                            after <= want.max(queued),
                            "promoted {id:?} to {after} past desired {want} and queued {queued} ({context})"
                        );
                    } else if after == before && want > before {
                        assert!(
                            stats.starved_requests_this_frame > 0
                                || stats.bytes_streamed_this_frame
                                    >= streamer.max_transfer_bytes_per_frame,
                            "texture {id:?} wanted {want} mips, stayed at {before}, but the frame was neither starved nor bandwidth-limited ({context})"
                        );
                    }
                    // A calm frame (unbounded budget and bandwidth) never
                    // leaves a texture below its documented LOD; over-residency
                    // is fine because shedding only runs under pressure. A
                    // stale request or the saturating bandwidth cap can still
                    // explain a shortfall.
                    if streamer.vram_budget_bytes == usize::MAX
                        && streamer.max_transfer_bytes_per_frame == usize::MAX
                        && after < want
                    {
                        let queued = queued_before.get(id).copied().unwrap_or(0);
                        assert!(
                            queued > want || stats.bytes_streamed_this_frame == usize::MAX,
                            "calm frame left {id:?} at {after}, wanted {want} (queued before {queued}) ({context})"
                        );
                    }
                }
                if streamer.max_transfer_bytes_per_frame == 0 {
                    for (id, entry) in self.resident_entries() {
                        let after = streamer.textures.get(id).expect("resident").resident_mips;
                        assert!(
                            after <= entry.resident_mips,
                            "zero bandwidth promoted {id:?} from {} to {after} ({context})",
                            entry.resident_mips
                        );
                    }
                }
            }
            assert!(
                streamer.current_vram_used() <= self.budget.max(vram_before),
                "update raised resident bytes {} above max(budget {}, before {}) ({context})",
                streamer.current_vram_used(),
                self.budget,
                vram_before
            );

            for (id, entry) in self.textures.iter_mut().filter(|(_, entry)| entry.resident) {
                entry.resident_mips = streamer
                    .textures
                    .get(id)
                    .expect("resident texture")
                    .resident_mips;
            }
        }
    }

    const MODEL_FORMATS: [TextureFormat; 4] = [
        TextureFormat::Bc1Dxt1,
        TextureFormat::Bc3Dxt5,
        TextureFormat::Bc7,
        TextureFormat::Rgba8,
    ];
    const MODEL_DIMENSIONS: [u32; 10] = [0, 1, 2, 3, 4, 63, 64, 255, 1024, u32::MAX];
    const MODEL_BUDGETS: [usize; 9] = [
        0,
        1,
        7,
        64,
        4096,
        1 << 20,
        usize::MAX / 2,
        usize::MAX - 1,
        usize::MAX,
    ];
    const MODEL_BANDWIDTHS: [usize; 6] = [0, 1, 8, 1024, 1 << 20, usize::MAX];

    fn model_geometric_mips(dimension: u32) -> u8 {
        let mut mips = 1u8;
        let mut dim = dimension;
        while dim > 1 {
            dim /= 2;
            mips += 1;
        }
        mips
    }

    fn model_random_camera(rng: &mut ModelRng) -> Vec3 {
        match rng.below(10) {
            0 => Vec3::new(f32::NAN, rng.range(-100.0, 100.0), 0.0),
            1 => Vec3::new(f32::INFINITY, 0.0, 0.0),
            2 => Vec3::new(f32::NEG_INFINITY, f32::NAN, f32::INFINITY),
            3 => Vec3::new(f32::MAX, f32::MAX, f32::MAX),
            4 => Vec3::new(-f32::MAX, 0.0, f32::MAX),
            5 => Vec3::ZERO,
            _ => Vec3::new(
                rng.range(-1.0e6, 1.0e6),
                rng.range(-1.0e6, 1.0e6),
                rng.range(-1.0e6, 1.0e6),
            ),
        }
    }

    fn model_random_direction(rng: &mut ModelRng) -> Vec3 {
        match rng.below(8) {
            0 => Vec3::ZERO,
            1 => Vec3::new(f32::NAN, 0.0, 0.0),
            2 => Vec3::new(f32::INFINITY, 0.0, 1.0),
            3 => Vec3::new(f32::MAX, f32::MAX, f32::MAX),
            _ => Vec3::new(
                rng.range(-1.0, 1.0),
                rng.range(-1.0, 1.0),
                rng.range(-1.0, 1.0),
            ),
        }
    }

    fn model_random_spec(rng: &mut ModelRng, id: TextureId) -> ModelSpec {
        let width = rng.pick(&MODEL_DIMENSIONS);
        let height = rng.pick(&MODEL_DIMENSIONS);
        let format = rng.pick(&MODEL_FORMATS);
        let world_pos = match rng.below(8) {
            0 => Vec3::new(f32::NAN, rng.range(-10.0, 10.0), 0.0),
            1 => Vec3::new(f32::INFINITY, 0.0, rng.range(-10.0, 10.0)),
            2 => Vec3::new(f32::NEG_INFINITY, 0.0, 0.0),
            3 => Vec3::new(f32::MAX, f32::MAX, -f32::MAX),
            4 => Vec3::new(
                rng.range(-1.0e9, 1.0e9),
                rng.range(-1.0e9, 1.0e9),
                rng.range(-1.0e9, 1.0e9),
            ),
            _ => Vec3::new(
                rng.range(-500.0, 500.0),
                rng.range(-500.0, 500.0),
                rng.range(-500.0, 500.0),
            ),
        };
        let importance_bias = match rng.below(8) {
            0 => f32::NAN,
            1 => f32::INFINITY,
            2 => -1.0,
            3 => 0.0,
            4 => 1.0e30,
            _ => rng.range(0.01, 4.0),
        };
        let bounding_radius = match rng.below(5) {
            0 => f32::NAN,
            1 => f32::INFINITY,
            2 => -10.0,
            3 => f32::MAX,
            _ => rng.range(0.0, 1000.0),
        };
        let (declared_total_mips, declared_resident_mips) = match rng.below(12) {
            0 => (0, rng.below(4) as u8),
            1 => (u8::MAX, rng.below(4) as u8),
            2 => (rng.below(40) as u8 + 1, u8::MAX),
            3 => {
                let total = rng.below(6) as u8 + 1;
                (total, total.saturating_add(1))
            }
            4 => {
                let total = rng.below(6) as u8 + 1;
                (total, total)
            }
            5 => (0, u8::MAX),
            _ => (model_geometric_mips(width.max(height)), 1),
        };
        ModelSpec {
            id,
            width,
            height,
            format,
            world_pos,
            bounding_radius,
            importance_bias,
            declared_total_mips,
            declared_resident_mips,
        }
    }

    #[derive(Debug, PartialEq)]
    struct ModelSnapshot {
        textures: Vec<(u64, u8, usize, u64)>,
        stats: [usize; 4],
    }

    fn model_snapshot(streamer: &TextureStreamer) -> ModelSnapshot {
        let mut entries: Vec<(u64, u8, usize, u64)> = streamer
            .textures
            .iter()
            .map(|(id, tex)| {
                (
                    id.0,
                    tex.resident_mips,
                    tex.resident_vram_bytes(),
                    tex.last_access_frame,
                )
            })
            .collect();
        entries.sort();
        let stats = streamer.stats();
        ModelSnapshot {
            textures: entries,
            stats: [
                stats.mips_loaded_this_frame,
                stats.mips_evicted_this_frame,
                stats.starved_requests_this_frame,
                stats.bytes_streamed_this_frame,
            ],
        }
    }

    /// Same contents, opposite registration order: the outcome of one update
    /// must not depend on `HashMap` insertion order.
    fn model_check_twin_determinism(
        streamer: &TextureStreamer,
        rng: &mut ModelRng,
        context: &str,
    ) {
        if streamer.textures.len() < 2 {
            return;
        }
        let mut ordered: Vec<StreamableTexture> = streamer.textures.values().cloned().collect();
        ordered.sort_by_key(|tex| tex.id);
        let mut reversed = ordered.clone();
        reversed.reverse();

        let budget = streamer.vram_budget_bytes;
        let bandwidth = streamer.max_transfer_bytes_per_frame;
        let build = |order: &[StreamableTexture]| {
            let mut twin = TextureStreamer::new(budget);
            twin.set_bandwidth_limit(bandwidth);
            for tex in order {
                twin.register_texture(tex.clone());
            }
            twin
        };
        let camera_pos = model_random_camera(rng);
        let camera_dir = model_random_direction(rng);
        let mut forward = build(&ordered);
        let mut backward = build(&reversed);
        forward.update(camera_pos, camera_dir, 0.016);
        backward.update(camera_pos, camera_dir, 0.016);

        assert_eq!(
            model_snapshot(&forward),
            model_snapshot(&backward),
            "update outcome depends on registration order ({context})"
        );
        assert_eq!(
            forward.current_vram_used(),
            backward.current_vram_used(),
            "resident total depends on registration order ({context})"
        );
    }

    fn model_run_script(seed: u64, steps: usize) {
        let mut rng = ModelRng::new(seed);
        let mut streamer = TextureStreamer::new(1 << 20);
        let mut model = ReferenceModel::new(1 << 20);
        let mut next_id = 0u64;

        for step in 0..steps {
            let context = format!("seed {seed:#x} step {step}");
            match rng.below(100) {
                0..=24 => {
                    // Register or re-register: half the time an existing id
                    // with a completely different declaration.
                    let id = if !model.textures.is_empty() && rng.below(3) == 0 {
                        let mut ids: Vec<TextureId> = model.textures.keys().copied().collect();
                        ids.sort();
                        rng.pick(&ids)
                    } else {
                        next_id += 1;
                        TextureId(next_id)
                    };
                    let spec = model_random_spec(&mut rng, id);
                    streamer.register_texture(spec.build());
                    model.register(spec);
                }
                25..=32 => {
                    if !model.textures.is_empty() {
                        let mut ids: Vec<TextureId> = model.textures.keys().copied().collect();
                        ids.sort();
                        let id = rng.pick(&ids);
                        let was_resident = model.textures[&id].resident;
                        assert_eq!(
                            streamer.unregister_texture(id),
                            was_resident,
                            "unregister result ({context})"
                        );
                        model.unregister(id);
                    }
                }
                33..=62 => {
                    let camera_pos = model_random_camera(&mut rng);
                    let camera_dir = model_random_direction(&mut rng);
                    let vram_before = streamer.current_vram_used();
                    let frame_before = streamer.frame_counter;
                    let queued_before = streamer.queued_targets.clone();
                    streamer.update(camera_pos, camera_dir, rng.range(0.0, 0.05));
                    model.observe_update(
                        &streamer,
                        camera_pos,
                        camera_dir,
                        vram_before,
                        frame_before,
                        &queued_before,
                        &context,
                    );
                }
                63..=70 => {
                    // Budget changes: 0, tiny, huge. There is no public setter,
                    // so the harness writes the field (and the telemetry copy)
                    // exactly as a setter would.
                    let budget = rng.pick(&MODEL_BUDGETS);
                    streamer.vram_budget_bytes = budget;
                    streamer.stats.total_vram_budget_bytes = budget;
                    model.budget = budget;
                }
                71..=78 => {
                    streamer.set_bandwidth_limit(rng.pick(&MODEL_BANDWIDTHS));
                }
                79..=88 => {
                    // Priority change: the public path is re-registration.
                    if !model.textures.is_empty() {
                        let mut ids: Vec<TextureId> = model.textures.keys().copied().collect();
                        ids.sort();
                        let id = rng.pick(&ids);
                        let mut spec = model.textures[&id].spec.clone();
                        spec.importance_bias = match rng.below(3) {
                            0 => f32::NAN,
                            1 => f32::INFINITY,
                            _ => rng.range(-2.0, 5.0),
                        };
                        streamer.register_texture(spec.build());
                        model.register(spec);
                    }
                }
                _ => {
                    // Mip requests: zero bandwidth keeps the queue intact.
                    let camera_pos = model_random_camera(&mut rng);
                    let camera_dir = model_random_direction(&mut rng);
                    streamer.set_bandwidth_limit(0);
                    let vram_before = streamer.current_vram_used();
                    let frame_before = streamer.frame_counter;
                    let queued_before = streamer.queued_targets.clone();
                    streamer.update(camera_pos, camera_dir, 0.016);
                    model.observe_update(
                        &streamer,
                        camera_pos,
                        camera_dir,
                        vram_before,
                        frame_before,
                        &queued_before,
                        &context,
                    );
                }
            }
            model.check(&streamer, &context);
            if step % 9 == 0 {
                model_check_twin_determinism(&streamer, &mut rng, &context);
            }
        }
    }

    /// Fixed-seed script against the independent model: resident set, per-mip
    /// bytes, saturating total, mip legality, focus and budget bounds after
    /// every single step.
    #[test]
    fn texture_streamer_matches_the_reference_model_under_random_operations() {
        for seed in [0x5EED_0001u64, 0x5EED_0002, 0x5EED_0003] {
            model_run_script(seed, 220);
        }
    }

    /// The eviction victim order is the documented rule - farthest squared
    /// distance first, then oldest access, then lowest id - and it must not
    /// depend on registration order.
    #[test]
    fn eviction_order_matches_the_documented_rule_across_insertion_orders() {
        for seed in [0xE71C_0001u64, 0xE71C_0002, 0xE71C_0003, 0xE71C_0004] {
            let mut rng = ModelRng::new(seed);
            let mut textures: Vec<StreamableTexture> = Vec::new();
            let count = 8 + rng.below(9) as usize;
            for index in 0..count {
                let id = TextureId(index as u64 + 1);
                // Mirrored positions give exact distance ties and a shared age
                // column gives exact age ties, so both tie-breaks are exercised.
                let radius = rng.pick(&[10.0f32, 100.0, 1000.0]);
                let sign = if index % 2 == 0 { 1.0 } else { -1.0 };
                let world_pos = match rng.below(3) {
                    0 => Vec3::new(sign * radius, 0.0, 0.0),
                    1 => Vec3::new(0.0, sign * radius, 0.0),
                    _ => Vec3::new(0.0, 0.0, sign * radius),
                };
                let format = rng.pick(&MODEL_FORMATS);
                let mut texture = StreamableTexture::new(
                    id,
                    "evict",
                    rng.pick(&[64u32, 256, 1024]),
                    rng.pick(&[64u32, 256, 1024]),
                    format,
                    world_pos,
                );
                texture.resident_mips = 1 + rng.below(u32::from(texture.total_mips)) as u8;
                texture.last_access_frame = rng.pick(&[0u64, 1, 2, 2, 3]);
                textures.push(texture);
            }
            let camera_pos = Vec3::new(
                rng.range(-50.0, 50.0),
                rng.range(-50.0, 50.0),
                rng.range(-50.0, 50.0),
            );
            let exclude = if rng.below(3) == 0 {
                textures[rng.below(textures.len() as u32) as usize].id
            } else {
                TextureId(u64::MAX)
            };
            let bytes_needed = rng.pick(&[0usize, 1, 64, 4096, 1 << 20, usize::MAX / 2, usize::MAX]);
            let original: HashMap<TextureId, u8> =
                textures.iter().map(|tex| (tex.id, tex.resident_mips)).collect();

            let run = |order: &[StreamableTexture]| -> (Vec<TextureId>, usize) {
                let mut streamer = TextureStreamer::new(usize::MAX);
                for texture in order {
                    streamer.register_texture(texture.clone());
                }
                streamer.evict_lru(bytes_needed, camera_pos, exclude);
                let mut demoted: Vec<TextureId> = streamer
                    .textures
                    .iter()
                    .filter(|(id, tex)| {
                        tex.resident_mips == 1 && original.get(id).copied().unwrap_or(0) > 1
                    })
                    .map(|(id, _)| *id)
                    .collect();
                demoted.sort();
                (demoted, streamer.stats().mips_evicted_this_frame)
            };

            let oracle = || -> Vec<TextureId> {
                let mut candidates: Vec<(TextureId, f32, u64, usize, usize)> = textures
                    .iter()
                    .filter(|tex| tex.resident_mips > 1)
                    .map(|tex| {
                        let current = model_mip_bytes(
                            tex.base_width,
                            tex.base_height,
                            tex.format,
                            tex.total_mips,
                            tex.resident_mips,
                        );
                        let baseline = model_mip_bytes(
                            tex.base_width,
                            tex.base_height,
                            tex.format,
                            tex.total_mips,
                            1,
                        );
                        (
                            tex.id,
                            (tex.world_pos - camera_pos).length_squared(),
                            tex.last_access_frame,
                            current,
                            baseline,
                        )
                    })
                    .collect();
                candidates.sort_by(|a, b| {
                    b.1.partial_cmp(&a.1)
                        .unwrap_or(Ordering::Equal)
                        .then_with(|| a.2.cmp(&b.2))
                        .then_with(|| a.0.cmp(&b.0))
                });
                let mut freed = 0usize;
                let mut demoted = Vec::new();
                for (id, _, age, current, baseline) in candidates {
                    if freed >= bytes_needed {
                        break;
                    }
                    if id == exclude || age == 0 {
                        continue;
                    }
                    freed = freed.saturating_add(current.saturating_sub(baseline));
                    demoted.push(id);
                }
                demoted.sort();
                demoted
            };

            let (forward, evicted) = run(&textures);
            let mut reversed_textures = textures.clone();
            reversed_textures.reverse();
            let (backward, evicted_backward) = run(&reversed_textures);
            assert_eq!(
                forward,
                oracle(),
                "eviction order diverged from the documented distance/age/id rule (seed {seed:#x})"
            );
            assert_eq!(
                backward, forward,
                "eviction depends on registration order (seed {seed:#x})"
            );
            assert_eq!(evicted_backward, evicted);
            assert_eq!(
                evicted,
                forward.len(),
                "each demotion is counted once (seed {seed:#x})"
            );
        }
    }

    /// `total_mips` and `resident_mips` are public header fields: a zero total
    /// used to panic the resident clamp, a total past the `u32` mip range
    /// overflowed the `1u32 << level` shift, and a resident count outside
    /// `[1, total]` made a texture report a mip it does not have.
    #[test]
    fn hostile_mip_declarations_never_panic_and_stay_within_the_declaration() {
        for format in MODEL_FORMATS {
            for (width, height) in [(0u32, 0u32), (1, 1), (256, 256), (u32::MAX, u32::MAX)] {
                for total in [0u8, 1, 32, 33, u8::MAX] {
                    for resident in [0u8, 1, 2, total, total.saturating_add(1), u8::MAX] {
                        let texture = StreamableTexture {
                            id: TextureId(7),
                            name: "hostile".to_string(),
                            base_width: width,
                            base_height: height,
                            format,
                            total_mips: total,
                            resident_mips: resident,
                            world_pos: Vec3::new(f32::NAN, f32::INFINITY, f32::MAX),
                            bounding_radius: f32::NAN,
                            importance_bias: f32::NAN,
                            last_access_frame: u64::MAX,
                        };

                        // Direct math on the public fields must not panic.
                        let _ = texture.resident_vram_bytes();
                        for mips in [0u8, 1, total, total.saturating_add(1), u8::MAX] {
                            let _ = texture.resident_vram_bytes_at(mips);
                        }
                        let full = texture.full_vram_bytes();
                        let _ = texture.compute_desired_mips(Vec3::ZERO, Vec3::new(0.0, 0.0, 1.0));
                        let _ = texture.compute_desired_mips(
                            Vec3::new(f32::NAN, 0.0, f32::INFINITY),
                            Vec3::ZERO,
                        );

                        // Registering normalizes once: the stored declaration is
                        // self-consistent and the reported mip stays inside it.
                        let mut streamer = TextureStreamer::new(64);
                        streamer.register_texture(texture);
                        let stored = streamer.get_texture(TextureId(7)).expect("registered");
                        assert!(stored.total_mips >= 1);
                        assert!(
                            (1..=stored.total_mips).contains(&stored.resident_mips),
                            "reported {} of {} mips",
                            stored.resident_mips,
                            stored.total_mips
                        );
                        assert_eq!(
                            full,
                            model_mip_bytes(
                                width,
                                height,
                                format,
                                stored.total_mips,
                                stored.total_mips
                            ),
                            "full pyramid for {width}x{height} {format:?}"
                        );
                        assert_eq!(
                            stored.resident_vram_bytes(),
                            model_mip_bytes(
                                width,
                                height,
                                format,
                                stored.total_mips,
                                stored.resident_mips
                            ),
                            "resident bytes for {width}x{height} {format:?} at {} mips",
                            stored.resident_mips
                        );

                        streamer.update(Vec3::ZERO, Vec3::new(0.0, 0.0, 1.0), 0.016);
                        let stored = streamer.get_texture(TextureId(7)).expect("registered");
                        assert!(
                            (1..=stored.total_mips).contains(&stored.resident_mips),
                            "update left {} of {} mips",
                            stored.resident_mips,
                            stored.total_mips
                        );
                    }
                }
            }
        }
    }

    /// A saturated running total is not a group: once a header-max footprint
    /// pinned the counter at `usize::MAX`, subtracting it back out (replace or
    /// unregister) left the total far below what is still resident.
    #[test]
    fn vram_accounting_stays_exact_after_a_saturated_footprint_is_replaced() {
        let huge = |id: u64| {
            StreamableTexture::new(
                TextureId(id),
                "huge",
                u32::MAX,
                u32::MAX,
                TextureFormat::Rgba8,
                Vec3::ZERO,
            )
        };
        let mut streamer = TextureStreamer::new(usize::MAX);
        streamer.register_texture(huge(1));
        streamer.register_texture(huge(2));
        let total_mips = streamer.get_texture(TextureId(1)).expect("texture").total_mips;
        force_resident(&mut streamer, TextureId(1), total_mips);
        force_resident(&mut streamer, TextureId(2), total_mips);
        assert_eq!(
            streamer.current_vram_used(),
            usize::MAX,
            "two saturated footprints saturate the public view"
        );

        streamer.register_texture(StreamableTexture::new(
            TextureId(1),
            "replaced",
            16,
            16,
            TextureFormat::Bc1Dxt1,
            Vec3::ZERO,
        ));
        let survivor = streamer
            .get_texture(TextureId(2))
            .expect("texture")
            .resident_vram_bytes();
        let replaced = streamer
            .get_texture(TextureId(1))
            .expect("texture")
            .resident_vram_bytes();
        assert_eq!(
            streamer.current_vram_used(),
            survivor.saturating_add(replaced),
            "replacing one footprint must keep the survivor's bytes"
        );

        assert!(streamer.unregister_texture(TextureId(2)));
        assert_eq!(
            streamer.current_vram_used(),
            replaced,
            "unregistering the survivor must leave exactly the replaced texture"
        );
        assert!(
            !streamer.unregister_texture(TextureId(2)),
            "unregistering twice reports false"
        );
    }
}
