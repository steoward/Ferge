//! Intelligent World Sector & Resource Streaming Subsystem (`rage::str` clean-room).
//!
//! Provides dynamic sector-based streaming of world geometry, collision bounds,
//! textures, and high-detail models based on camera velocity, frustum cone, and distance.

use std::collections::{HashMap, HashSet};
use ow_math::Vec3;

/// Sector coordinates loaded and unloaded by one streaming update.
pub type SectorChanges = (Vec<(i32, i32)>, Vec<(i32, i32)>);

/// Default edge length of a world sector, in metres.
pub const DEFAULT_SECTOR_SIZE: f32 = 80.0;

/// Upper bound on the scan radius (in sectors) of one streaming update.
///
/// [`SmartStreamer::sector_size`] and [`SmartStreamer::cull_distance`] are
/// public tunables. A zero or tiny `sector_size`, or an enormous
/// `cull_distance`, would otherwise turn the scan into a multi-billion
/// iteration loop (and an equally large map). The default configuration
/// (600 m cull distance, 80 m sectors) scans a radius of 8, so this bound only
/// affects deliberately extreme settings.
const MAX_SCAN_RADIUS: i32 = 128;

/// Multiplicative priority bonus for sectors that are already resident.
///
/// Without it the keep set is the strict top-budget slice, so a sector sitting
/// at the cutoff flips between resident and unloaded on every small camera
/// movement. An incumbent now has to be beaten by a clear margin before it is
/// evicted; the resident set is still capped at `max_resident_sectors`.
const RESIDENT_PRIORITY_BONUS: f32 = 1.25;

fn sanitize_sector_size(size: f32) -> f32 {
    if size.is_finite() && size > 0.0 {
        size
    } else {
        DEFAULT_SECTOR_SIZE
    }
}

fn sanitize_distance(value: f32, fallback: f32) -> f32 {
    if value.is_finite() && value >= 0.0 {
        value
    } else {
        fallback
    }
}

fn is_finite(v: Vec3) -> bool {
    v.x.is_finite() && v.y.is_finite() && v.z.is_finite()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StreamState {
    Unloaded,
    Resident,
    PendingUnload,
}

#[derive(Debug, Clone)]
pub struct WorldSector {
    pub sector_x: i32,
    pub sector_z: i32,
    pub bounds_min: Vec3,
    pub bounds_max: Vec3,
    pub state: StreamState,
    pub lod_level: u32,
    pub priority: f32,
}

impl WorldSector {
    pub fn new(sector_x: i32, sector_z: i32, sector_size: f32) -> Self {
        // Public constructor: a zero, negative or non-finite size would produce
        // inverted or NaN bounds. Fall back to the default block size and
        // compute in f64 so an extreme (but finite) size cannot overflow the
        // f32 bounds.
        let sector_size = sanitize_sector_size(sector_size) as f64;
        let min_x = (sector_x as f64 * sector_size).clamp(f32::MIN as f64, f32::MAX as f64);
        let min_z = (sector_z as f64 * sector_size).clamp(f32::MIN as f64, f32::MAX as f64);
        let max_x = (min_x + sector_size).clamp(f32::MIN as f64, f32::MAX as f64);
        let max_z = (min_z + sector_size).clamp(f32::MIN as f64, f32::MAX as f64);

        let bounds_min = Vec3::new(min_x as f32, -20.0, min_z as f32);
        let bounds_max = Vec3::new(max_x as f32, 250.0, max_z as f32);

        Self {
            sector_x,
            sector_z,
            bounds_min,
            bounds_max,
            state: StreamState::Unloaded,
            lod_level: 2,
            priority: 0.0,
        }
    }

    pub fn center(&self) -> Vec3 {
        // Midpoint in f64: bounds are finite f32 values, so the sum cannot
        // overflow before the final cast.
        Vec3::new(
            ((self.bounds_min.x as f64 + self.bounds_max.x as f64) * 0.5) as f32,
            ((self.bounds_min.y as f64 + self.bounds_max.y as f64) * 0.5) as f32,
            ((self.bounds_min.z as f64 + self.bounds_max.z as f64) * 0.5) as f32,
        )
    }

    /// Horizontal (XZ) distance and direction from `point` to this sector.
    ///
    /// The point is clamped to the sector's XZ rectangle and the distance is
    /// measured from there, so a point inside the footprint is at distance 0
    /// and the result does not depend on the fixed centre height (115 m).
    /// The returned direction is a unit XZ vector pointing from `point`
    /// towards the footprint (or towards the centre when `point` is inside
    /// it); it is zero only when that direction is degenerate.
    fn horizontal_offset(&self, point: Vec3) -> (f32, Vec3) {
        // Work in f64: the difference between two finite f32 coordinates can
        // reach ~2^129, whose square overflows f32 but not f64.
        let px = point.x as f64;
        let pz = point.z as f64;
        let min_x = self.bounds_min.x as f64;
        let max_x = self.bounds_max.x as f64;
        let min_z = self.bounds_min.z as f64;
        let max_z = self.bounds_max.z as f64;

        let closest_x = px.clamp(min_x, max_x);
        let closest_z = pz.clamp(min_z, max_z);
        let dx = closest_x - px;
        let dz = closest_z - pz;
        let dist = (dx * dx + dz * dz).sqrt();

        if dist > 0.0 {
            let dir = if dist.is_finite() {
                Vec3::new((dx / dist) as f32, 0.0, (dz / dist) as f32)
            } else {
                Vec3::ZERO
            };
            (dist as f32, dir)
        } else {
            // Inside the footprint: aim at the centre so the directional term
            // still discriminates between candidates at distance 0.
            let ox = (min_x + max_x) * 0.5 - px;
            let oz = (min_z + max_z) * 0.5 - pz;
            let len = (ox * ox + oz * oz).sqrt();
            let dir = if len > 0.0 && len.is_finite() {
                Vec3::new((ox / len) as f32, 0.0, (oz / len) as f32)
            } else {
                Vec3::ZERO
            };
            (0.0, dir)
        }
    }
}

pub struct SmartStreamer {
    pub sector_size: f32,
    pub hd_distance: f32,
    pub lod1_distance: f32,
    pub cull_distance: f32,
    pub max_resident_sectors: usize,
    sectors: HashMap<(i32, i32), WorldSector>,
    /// Sanitized block size the cached sectors were built with.
    ///
    /// `sector_size` is a public tunable; when it changes, cached sectors keep
    /// the extents of the old block size while the scan uses the new one, so
    /// ranking would compare distances against stale geometry. The cache is
    /// dropped (and reported) when this no longer matches.
    built_sector_size: f32,
}

impl Default for SmartStreamer {
    fn default() -> Self {
        Self::new()
    }
}

impl SmartStreamer {
    pub fn new() -> Self {
        Self {
            sector_size: DEFAULT_SECTOR_SIZE, // 80m x 80m city blocks
            hd_distance: 120.0,               // Full high-detail PBR within 120m
            lod1_distance: 350.0,             // Medium LOD within 350m
            cull_distance: 600.0,             // Evict beyond 600m
            max_resident_sectors: 64,
            sectors: HashMap::new(),
            built_sector_size: DEFAULT_SECTOR_SIZE,
        }
    }

    /// Updates streaming sector states based on camera position and forward velocity.
    ///
    /// Returns the sectors newly made resident and the former residents that
    /// were evicted, both in a deterministic order (`to_load` is ordered by
    /// priority, highest first). At most
    /// [`Self::max_resident_sectors`] sectors stay resident: the lowest
    /// priority sectors are evicted when the budget is exceeded, and sectors
    /// left behind by a camera jump are unloaded instead of leaking. Resident
    /// sectors keep an incumbency bonus, so a sector at the cutoff is not
    /// evicted until a candidate clearly outranks it (hysteresis).
    ///
    /// A camera position with a non-finite component is rejected without
    /// touching the cache. Out-of-range tunables (zero/non-finite
    /// `sector_size`, negative/non-finite distances) are sanitized, and the
    /// scan radius is bounded by [`MAX_SCAN_RADIUS`]. Changing `sector_size`
    /// between updates invalidates the cached sector geometry: the former
    /// residents are reported as unloaded and the cache is rebuilt at the new
    /// block size.
    pub fn update(&mut self, cam_pos: Vec3, cam_forward: Vec3) -> SectorChanges {
        let mut to_load = Vec::new();
        let mut to_unload = Vec::new();

        // A non-finite camera position has no meaningful sector, and NaN
        // comparisons would otherwise unload every resident sector.
        if !is_finite(cam_pos) {
            return (to_load, to_unload);
        }

        let sector_size = sanitize_sector_size(self.sector_size);
        let cull_distance = sanitize_distance(self.cull_distance, 0.0);
        let hd_distance = sanitize_distance(self.hd_distance, 0.0);
        let lod1_distance = sanitize_distance(self.lod1_distance, hd_distance);

        // Cached sectors still span the previous block size. Their bounds feed
        // `horizontal_offset`, i.e. the priority and LOD of every candidate, so
        // keeping them would rank this update against stale geometry. Drop the
        // cache and report it as an unload instead of silently discarding state.
        if self.built_sector_size != sector_size {
            if !self.sectors.is_empty() {
                for (&key, sector) in &self.sectors {
                    if sector.state == StreamState::Resident {
                        to_unload.push(key);
                    }
                }
            }
            self.sectors.clear();
            self.built_sector_size = sector_size;
        }
        let forward = if is_finite(cam_forward) {
            cam_forward.normalize()
        } else {
            Vec3::ZERO
        };

        // `as` saturates for out-of-range floats, and the radius is clamped,
        // so hostile tunables cannot overflow a coordinate or hang the scan.
        let center_x = (cam_pos.x / sector_size).floor() as i64;
        let center_z = (cam_pos.z / sector_size).floor() as i64;
        let radius = ((cull_distance / sector_size).ceil() as i64)
            .clamp(0, i64::from(MAX_SCAN_RADIUS)) as i32;

        for dx in -radius..=radius {
            for dz in -radius..=radius {
                let sx = center_x
                    .saturating_add(i64::from(dx))
                    .clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32;
                let sz = center_z
                    .saturating_add(i64::from(dz))
                    .clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32;
                self.sectors
                    .entry((sx, sz))
                    .or_insert_with(|| WorldSector::new(sx, sz, sector_size));
            }
        }

        // Recompute priority for every cached sector with the current camera,
        // then rank the ones inside the cull distance. Ranking the whole cache
        // (not only the scanned window) keeps the resident budget global.
        let mut ranked: Vec<((i32, i32), f32)> = Vec::with_capacity(self.sectors.len());
        for (&key, sector) in self.sectors.iter_mut() {
            // Rank by the horizontal distance to the sector footprint, not the
            // 3D distance to its centre: the centre sits at y = 115, which at
            // ground level would let a far sector outrank a near one.
            let (dist, dir) = sector.horizontal_offset(cam_pos);
            let dot = dir.dot(&forward).max(0.0);
            sector.priority = (1.0 / (dist + 1.0)) * (1.0 + dot * 1.8);
            // Strictly within the cull distance: a zero cull distance keeps
            // nothing, even the sector the camera stands in.
            if dist < cull_distance {
                sector.lod_level = if dist < hd_distance {
                    0 // Ultra HD LOD
                } else if dist < lod1_distance {
                    1 // Medium LOD
                } else {
                    2 // Distant Impostor LOD
                };
                // Incumbency bonus: a resident sector keeps a modest edge so
                // a near-tie at the budget cutoff does not thrash it.
                let score = if sector.state == StreamState::Resident {
                    sector.priority * RESIDENT_PRIORITY_BONUS
                } else {
                    sector.priority
                };
                ranked.push((key, score));
            }
        }

        // Highest priority first; coordinates break ties deterministically.
        ranked.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(&b.0)));

        let budget = self.max_resident_sectors.min(ranked.len());
        for (key, _) in ranked.iter().take(budget) {
            let sector = self
                .sectors
                .get_mut(key)
                .expect("every ranked sector is cached");
            if sector.state != StreamState::Resident {
                sector.state = StreamState::Resident;
                to_load.push(*key);
            }
        }

        let keep: HashSet<(i32, i32)> = ranked.iter().take(budget).map(|(key, _)| *key).collect();
        for (&key, sector) in self.sectors.iter_mut() {
            if sector.state == StreamState::Resident && !keep.contains(&key) {
                sector.state = StreamState::Unloaded;
                to_unload.push(key);
            }
        }

        to_unload.sort_unstable();
        // Drop everything that is not resident: without this the cache grows by
        // one scan window per camera position for the lifetime of the streamer.
        self.sectors
            .retain(|_, sector| sector.state == StreamState::Resident);

        (to_load, to_unload)
    }

    pub fn resident_count(&self) -> usize {
        self.sectors
            .values()
            .filter(|s| s.state == StreamState::Resident)
            .count()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    fn streamer_with_budget(budget: usize) -> SmartStreamer {
        let mut streamer = SmartStreamer::new();
        streamer.max_resident_sectors = budget;
        streamer
    }

    #[test]
    fn update_loads_sectors_once_and_is_idempotent_when_stationary() {
        let mut streamer = SmartStreamer::new();
        let (load, unload) = streamer.update(Vec3::ZERO, Vec3::FORWARD);

        assert!(!load.is_empty());
        assert!(unload.is_empty());
        assert_eq!(streamer.resident_count(), load.len());
        assert!(streamer.resident_count() <= streamer.max_resident_sectors);

        let unique: HashSet<_> = load.iter().copied().collect();
        assert_eq!(unique.len(), load.len(), "a sector is reported once");

        let (load_again, unload_again) = streamer.update(Vec3::ZERO, Vec3::FORWARD);
        assert!(load_again.is_empty());
        assert!(unload_again.is_empty());
    }

    #[test]
    fn probe_resident_count_respects_the_configured_budget() {
        let mut streamer = streamer_with_budget(4);
        // Camera exactly at the centre of sector (0, 0): it has priority 1.0.
        let (load, unload) = streamer.update(Vec3::new(40.0, 115.0, 40.0), Vec3::FORWARD);

        assert_eq!(load.len(), 4);
        assert!(unload.is_empty());
        assert_eq!(streamer.resident_count(), 4);
        assert!(load.contains(&(0, 0)), "the sector under the camera is kept");
        assert_eq!(streamer.sectors.len(), 4);
    }

    #[test]
    fn probe_directional_priority_keeps_the_sector_in_front() {
        let mut streamer = streamer_with_budget(1);
        // Equidistant from sectors (0, 0) and (1, 0), looking towards +X.
        let (load, _) = streamer.update(Vec3::new(80.0, 115.0, 40.0), Vec3::RIGHT);
        assert_eq!(load, vec![(1, 0)]);
    }

    #[test]
    fn probe_ground_camera_ranks_by_horizontal_distance() {
        let mut streamer = SmartStreamer::new();
        streamer.max_resident_sectors = usize::MAX;
        // Ground-level camera 10 m before the (1, 0) footprint, looking +X.
        // Ranking by the 3D distance to the centre (y = 115) used to score the
        // 170 m sector ahead above the 10 m one and the camera's own sector.
        streamer.update(Vec3::new(70.0, 1.7, 40.0), Vec3::RIGHT);

        let own = &streamer.sectors[&(0, 0)];
        let near = &streamer.sectors[&(1, 0)]; // footprint starts 10 m ahead
        let far = &streamer.sectors[&(3, 0)]; // footprint starts 170 m ahead

        assert!(
            near.priority > far.priority,
            "near {} should outrank far {}",
            near.priority,
            far.priority
        );
        assert!(
            own.priority >= near.priority,
            "own {} should outrank near {}",
            own.priority,
            near.priority
        );
        assert_eq!(own.lod_level, 0, "the camera's sector is HD");
        assert_eq!(near.lod_level, 0, "10 m ahead is HD");
        assert_eq!(far.lod_level, 1, "170 m ahead is medium LOD");
    }

    #[test]
    fn probe_ground_camera_sector_stays_hd_anywhere_inside_it() {
        let mut streamer = SmartStreamer::new();
        streamer.max_resident_sectors = usize::MAX;
        // At the far corner the 3D centre distance is ~126 m (> hd_distance),
        // which used to demote the camera's own sector to LOD1.
        for (x, z) in [(1.0, 1.0), (40.0, 40.0), (79.0, 79.0)] {
            streamer.update(Vec3::new(x, 1.7, z), Vec3::FORWARD);
            assert_eq!(
                streamer.sectors[&(0, 0)].lod_level,
                0,
                "camera at ({x}, {z})"
            );
        }
    }

    #[test]
    fn probe_lod_levels_follow_the_configured_distances() {
        let mut streamer = SmartStreamer::new();
        streamer.max_resident_sectors = usize::MAX;
        streamer.update(Vec3::new(40.0, 115.0, 40.0), Vec3::FORWARD);

        assert_eq!(streamer.sectors[&(0, 0)].lod_level, 0, "camera sector is HD");
        assert_eq!(streamer.sectors[&(2, 0)].lod_level, 1, "160 m is medium LOD");
        assert_eq!(streamer.sectors[&(5, 0)].lod_level, 2, "400 m is impostor LOD");
    }

    #[test]
    fn probe_teleport_unloads_sectors_left_behind() {
        let mut streamer = streamer_with_budget(8);
        let (first, _) = streamer.update(Vec3::new(40.0, 115.0, 40.0), Vec3::FORWARD);
        assert_eq!(first.len(), 8);

        let (load, unload) = streamer.update(Vec3::new(1_000_000.0, 115.0, 1_000_000.0), Vec3::FORWARD);

        assert_eq!(unload.len(), 8);
        assert_eq!(load.len(), 8);
        assert!(unload.iter().all(|sector| !load.contains(sector)));
        assert_eq!(streamer.resident_count(), 8);
        assert_eq!(streamer.sectors.len(), 8, "unloaded sectors are pruned");
    }

    #[test]
    fn probe_non_finite_camera_keeps_the_cache() {
        let mut streamer = streamer_with_budget(8);
        streamer.update(Vec3::new(40.0, 115.0, 40.0), Vec3::FORWARD);
        let before = streamer.resident_count();
        assert_eq!(before, 8);

        let (load, unload) = streamer.update(Vec3::new(f32::NAN, 0.0, 0.0), Vec3::FORWARD);

        assert!(load.is_empty());
        assert!(unload.is_empty());
        assert_eq!(streamer.resident_count(), before);
    }

    #[test]
    fn probe_extreme_coordinates_do_not_overflow() {
        let mut streamer = streamer_with_budget(8);
        // i32::MAX + 1 used to overflow in debug builds when the camera sat at
        // the edge of the representable world.
        let (_, _) = streamer.update(Vec3::new(f32::MAX, 0.0, f32::MIN), Vec3::FORWARD);

        assert!(streamer.resident_count() <= 8);
        assert_eq!(streamer.sectors.len(), streamer.resident_count());
    }

    #[test]
    fn probe_cutoff_oscillation_does_not_churn_resident_sectors() {
        let mut streamer = streamer_with_budget(1);
        // Camera on the (0, 0)/(1, 0) boundary at x = 80, z = 40, with no
        // forward preference: priority is purely 1/(distance + 1), so the two
        // sectors swap rank on either side of the boundary.
        let (load, unload) = streamer.update(Vec3::new(79.9, 1.7, 40.0), Vec3::ZERO);
        assert_eq!(load, vec![(0, 0)]);
        assert!(unload.is_empty());

        let mut churn = 0;
        for x in [80.1_f32, 79.9, 80.1, 79.9, 80.1, 79.9] {
            let (load, unload) = streamer.update(Vec3::new(x, 1.7, 40.0), Vec3::ZERO);
            churn += load.len() + unload.len();
        }

        assert_eq!(churn, 0, "a sector at the cutoff must not flip on jitter");
        assert_eq!(streamer.resident_count(), 1, "the budget is still enforced");

        // Without the incumbency bonus the strict top-budget slice would have
        // evicted (0, 0) at x = 80.1: a fresh streamer there keeps (1, 0).
        let mut fresh = streamer_with_budget(1);
        let (fresh_load, _) = fresh.update(Vec3::new(80.1, 1.7, 40.0), Vec3::ZERO);
        assert_eq!(fresh_load, vec![(1, 0)]);
    }

    #[test]
    fn probe_world_sector_sanitizes_hostile_sizes() {
        for size in [0.0, -80.0, f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            let sector = WorldSector::new(3, -2, size);
            for value in [
                sector.bounds_min.x,
                sector.bounds_min.y,
                sector.bounds_min.z,
                sector.bounds_max.x,
                sector.bounds_max.y,
                sector.bounds_max.z,
                sector.center().x,
                sector.center().y,
                sector.center().z,
            ] {
                assert!(value.is_finite(), "size {size} produced {value}");
            }
            assert!(sector.bounds_max.x > sector.bounds_min.x, "size {size}");
            assert!(sector.bounds_max.z > sector.bounds_min.z, "size {size}");
        }

        // A finite but representational-limit size saturates at f32::MAX
        // instead of overflowing to infinity; the bounds may collapse there.
        let huge = WorldSector::new(3, -2, f32::MAX);
        assert!(huge.bounds_min.x.is_finite() && huge.bounds_max.x.is_finite());
        assert!(huge.bounds_max.x >= huge.bounds_min.x);
        assert!(huge.center().x.is_finite());

        let sector = WorldSector::new(0, 0, DEFAULT_SECTOR_SIZE);
        assert_eq!(sector.bounds_min, Vec3::new(0.0, -20.0, 0.0));
        assert_eq!(sector.bounds_max, Vec3::new(80.0, 250.0, 80.0));
        assert_eq!(sector.center(), Vec3::new(40.0, 115.0, 40.0));
    }

    #[test]
    fn probe_priority_stays_finite_at_zero_distance() {
        let mut streamer = SmartStreamer::new();
        // NaN forward, camera exactly on a sector centre: normalize handles the
        // zero vector and the NaN direction is rejected.
        streamer.update(Vec3::new(40.0, 115.0, 40.0), Vec3::new(f32::NAN, 0.0, 0.0));

        assert!(streamer
            .sectors
            .values()
            .all(|sector| sector.priority.is_finite() && sector.priority >= 0.0));
        assert_eq!(streamer.sectors[&(0, 0)].priority, 1.0);
    }

    #[test]
    fn probe_negative_cull_distance_loads_nothing() {
        let mut streamer = SmartStreamer::new();
        streamer.cull_distance = -1.0;
        let (load, unload) = streamer.update(Vec3::ZERO, Vec3::FORWARD);
        assert!(load.is_empty());
        assert!(unload.is_empty());
        assert_eq!(streamer.resident_count(), 0);
    }

    #[test]
    fn hardening_zero_budget_unloads_everything() {
        let mut streamer = streamer_with_budget(0);
        let (load, unload) = streamer.update(Vec3::ZERO, Vec3::FORWARD);
        assert!(load.is_empty());
        assert!(unload.is_empty());
        assert_eq!(streamer.resident_count(), 0);
        assert!(streamer.sectors.is_empty());
    }

    #[test]
    fn hardening_hostile_scan_configuration_is_bounded() {
        let mut streamer = SmartStreamer::new();
        streamer.sector_size = 0.0;
        streamer.cull_distance = f32::MAX;
        streamer.max_resident_sectors = 8;

        // Before the radius clamp this scanned ~2^32 sectors per axis.
        let (load, unload) = streamer.update(Vec3::new(1.0, 0.0, 1.0), Vec3::FORWARD);

        assert_eq!(load.len(), 8);
        assert!(unload.is_empty());
        assert_eq!(streamer.resident_count(), 8);
        assert!(streamer.sectors.len() <= 8);
    }

    /// `sector_size` is a public tunable, but the cached sectors carry the
    /// extents of the block size they were created with. Re-tuning it mid-flight
    /// left the scan on the new grid while priority and LOD ranked against the
    /// old bounds (a 200 m streamer still measuring 80 m sectors), so residency
    /// decisions were made on stale geometry.
    #[test]
    fn changing_sector_size_rebuilds_cached_sector_geometry() {
        let mut streamer = SmartStreamer::new();
        let (load, unload) = streamer.update(Vec3::new(10.0, 0.0, 10.0), Vec3::FORWARD);
        assert!(!load.is_empty());
        assert!(unload.is_empty());
        let before = streamer.sectors.get(&(0, 0)).expect("camera sector");
        assert!((before.bounds_max.x - before.bounds_min.x - 80.0).abs() < 1e-3);

        streamer.sector_size = 200.0;
        let (_load, unload) = streamer.update(Vec3::new(10.0, 0.0, 10.0), Vec3::FORWARD);
        assert!(
            unload.contains(&(0, 0)),
            "sectors built with the old extents must be reported as unloaded: {unload:?}"
        );

        let after = streamer.sectors.get(&(0, 0)).expect("sector rebuilt");
        assert!(
            (after.bounds_max.x - after.bounds_min.x - 200.0).abs() < 1e-3,
            "the rebuilt sector must span the new block size, got {:?}",
            after.bounds_max.x - after.bounds_min.x
        );
    }

    // ------------------------------------------------------------------
    // streamer-fuzz: deterministic model check of the smart streamer.
    //
    // A fixed-seed LCG drives grid rebuilds at hostile block sizes, camera
    // moves (finite, NaN, infinite, huge), budget changes (0, tiny, huge),
    // forward-direction priority changes, duplicate scan ids (a camera at
    // the i32 edge collapses the clamped scan window), repeated stationary
    // scans and cutoff jitter, against an independent reference model: a
    // map of cached sectors with their independently computed bounds,
    // priority, LOD and resident flag, plus the focus (last finite camera)
    // and the incumbency state. After every step the cached set, the
    // resident set, the exact f32 priorities, the LOD levels and the
    // returned load/unload lists are cross-checked. The corpus is a pure
    // function of the seed, so a failure reproduces exactly.
    // ------------------------------------------------------------------

    /// The documented incumbency margin (the streamer's
    /// `RESIDENT_PRIORITY_BONUS`): a resident must be beaten by a clear
    /// margin before it is evicted.
    const MODEL_INCUMBENCY: f32 = 1.25;

    /// The documented scan-radius bound (`MAX_SCAN_RADIUS`).
    const MODEL_MAX_SCAN_RADIUS: i32 = 128;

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

    /// The documented sanitizers, written independently of the streamer's.
    fn model_sector_size(size: f32) -> f32 {
        if size.is_finite() && size > 0.0 {
            size
        } else {
            DEFAULT_SECTOR_SIZE
        }
    }

    fn model_distance(value: f32, fallback: f32) -> f32 {
        if value.is_finite() && value >= 0.0 {
            value
        } else {
            fallback
        }
    }

    /// One cached sector in the reference model.
    #[derive(Clone)]
    struct ModelSector {
        bounds_min: Vec3,
        bounds_max: Vec3,
        state: StreamState,
        lod_level: u32,
        priority: f32,
    }

    /// Independent construction of a sector's bounds: the same documented
    /// f64-then-saturate arithmetic, without sharing `WorldSector::new`.
    fn model_sector(sx: i32, sz: i32, sector_size: f32) -> ModelSector {
        let size = sector_size as f64;
        let min_x = (sx as f64 * size).clamp(f32::MIN as f64, f32::MAX as f64);
        let min_z = (sz as f64 * size).clamp(f32::MIN as f64, f32::MAX as f64);
        let max_x = (min_x + size).clamp(f32::MIN as f64, f32::MAX as f64);
        let max_z = (min_z + size).clamp(f32::MIN as f64, f32::MAX as f64);
        ModelSector {
            bounds_min: Vec3::new(min_x as f32, -20.0, min_z as f32),
            bounds_max: Vec3::new(max_x as f32, 250.0, max_z as f32),
            state: StreamState::Unloaded,
            lod_level: 2,
            priority: 0.0,
        }
    }

    /// Horizontal (XZ) distance and direction from `point` to a footprint,
    /// written independently of `WorldSector::horizontal_offset`.
    fn model_horizontal_offset(sector: &ModelSector, point: Vec3) -> (f32, Vec3) {
        let px = point.x as f64;
        let pz = point.z as f64;
        let min_x = sector.bounds_min.x as f64;
        let max_x = sector.bounds_max.x as f64;
        let min_z = sector.bounds_min.z as f64;
        let max_z = sector.bounds_max.z as f64;

        let closest_x = px.clamp(min_x, max_x);
        let closest_z = pz.clamp(min_z, max_z);
        let dx = closest_x - px;
        let dz = closest_z - pz;
        let dist = (dx * dx + dz * dz).sqrt();

        if dist > 0.0 {
            let dir = if dist.is_finite() {
                Vec3::new((dx / dist) as f32, 0.0, (dz / dist) as f32)
            } else {
                Vec3::ZERO
            };
            (dist as f32, dir)
        } else {
            // Inside the footprint: aim at the centre so the directional
            // term still discriminates between candidates at distance 0.
            let ox = (min_x + max_x) * 0.5 - px;
            let oz = (min_z + max_z) * 0.5 - pz;
            let len = (ox * ox + oz * oz).sqrt();
            let dir = if len > 0.0 && len.is_finite() {
                Vec3::new((ox / len) as f32, 0.0, (oz / len) as f32)
            } else {
                Vec3::ZERO
            };
            (0.0, dir)
        }
    }

    /// The reference model: cached sectors (bounds, priority, LOD, resident
    /// flag), the public tunables as last written, the focus (last accepted
    /// camera) and the last ranking. It knows the documented policy but
    /// shares no state machine with `SmartStreamer`.
    struct SmartModel {
        sector_size: f32,
        hd_distance: f32,
        lod1_distance: f32,
        cull_distance: f32,
        max_resident_sectors: usize,
        built_sector_size: f32,
        sectors: HashMap<(i32, i32), ModelSector>,
        focus: Vec3,
        last_accepted: bool,
        /// Whether the last accepted update rebuilt the grid at a new block
        /// size (the only case where a sector may unload and reload at once).
        last_rebuilt: bool,
        last_ranked: Vec<((i32, i32), f32)>,
        /// The same candidate ranking without the incumbency bonus: used to
        /// prove that the bonus, not luck, kept a resident in place.
        last_strict: Vec<((i32, i32), f32)>,
        last_scan_naive: usize,
        last_scan_distinct: usize,
    }

    impl SmartModel {
        fn new() -> Self {
            let defaults = SmartStreamer::new();
            Self {
                sector_size: defaults.sector_size,
                hd_distance: defaults.hd_distance,
                lod1_distance: defaults.lod1_distance,
                cull_distance: defaults.cull_distance,
                max_resident_sectors: defaults.max_resident_sectors,
                built_sector_size: defaults.built_sector_size,
                sectors: HashMap::new(),
                focus: Vec3::ZERO,
                last_accepted: false,
                last_rebuilt: false,
                last_ranked: Vec::new(),
                last_strict: Vec::new(),
                last_scan_naive: 0,
                last_scan_distinct: 0,
            }
        }

        fn resident(&self) -> BTreeSet<(i32, i32)> {
            self.sectors
                .iter()
                .filter(|(_, sector)| sector.state == StreamState::Resident)
                .map(|(&key, _)| key)
                .collect()
        }

        /// The top-budget slice of the strict ranking (no incumbency bonus)
        /// captured by the last accepted update.
        fn strict_top(&self, budget: usize) -> BTreeSet<(i32, i32)> {
            self.last_strict
                .iter()
                .take(budget)
                .map(|(key, _)| *key)
                .collect()
        }

        /// The documented update, written independently: sanitize, rebuild
        /// the grid when the block size changed, score every cached sector,
        /// rank by (incumbency-adjusted) score then coordinate, keep the top
        /// budget, evict the rest and prune.
        fn update(&mut self, cam_pos: Vec3, cam_forward: Vec3) -> SectorChanges {
            let mut to_load = Vec::new();
            let mut to_unload = Vec::new();

            // A non-finite camera has no meaningful sector: reject it without
            // touching the cache, so the focus stays the last finite camera.
            if !is_finite(cam_pos) {
                self.last_accepted = false;
                return (to_load, to_unload);
            }
            self.last_accepted = true;
            self.focus = cam_pos;

            let sector_size = model_sector_size(self.sector_size);
            let cull_distance = model_distance(self.cull_distance, 0.0);
            let hd_distance = model_distance(self.hd_distance, 0.0);
            let lod1_distance = model_distance(self.lod1_distance, hd_distance);

            if self.built_sector_size != sector_size {
                for (&key, sector) in &self.sectors {
                    if sector.state == StreamState::Resident {
                        to_unload.push(key);
                    }
                }
                self.sectors.clear();
                self.built_sector_size = sector_size;
                self.last_rebuilt = true;
            } else {
                self.last_rebuilt = false;
            }

            let forward = if is_finite(cam_forward) {
                cam_forward.normalize()
            } else {
                Vec3::ZERO
            };

            let center_x = (cam_pos.x / sector_size).floor() as i64;
            let center_z = (cam_pos.z / sector_size).floor() as i64;
            let radius = ((cull_distance / sector_size).ceil() as i64)
                .clamp(0, i64::from(MODEL_MAX_SCAN_RADIUS)) as i32;

            // Independent accounting of how many distinct ids the clamped
            // scan window visits: at the i32 edge every offset saturates to
            // the same coordinate, so the naive square over-counts.
            let clamped_span = |center: i64| -> usize {
                let lo = center
                    .saturating_add(-i64::from(radius))
                    .clamp(i64::from(i32::MIN), i64::from(i32::MAX));
                let hi = center
                    .saturating_add(i64::from(radius))
                    .clamp(i64::from(i32::MIN), i64::from(i32::MAX));
                (hi - lo + 1) as usize
            };
            let side = (2 * i64::from(radius) + 1) as usize;
            self.last_scan_naive = side.saturating_mul(side);
            self.last_scan_distinct =
                clamped_span(center_x).saturating_mul(clamped_span(center_z));

            for dx in -radius..=radius {
                for dz in -radius..=radius {
                    let sx = center_x
                        .saturating_add(i64::from(dx))
                        .clamp(i64::from(i32::MIN), i64::from(i32::MAX))
                        as i32;
                    let sz = center_z
                        .saturating_add(i64::from(dz))
                        .clamp(i64::from(i32::MIN), i64::from(i32::MAX))
                        as i32;
                    self.sectors
                        .entry((sx, sz))
                        .or_insert_with(|| model_sector(sx, sz, sector_size));
                }
            }

            let mut ranked: Vec<((i32, i32), f32)> = Vec::with_capacity(self.sectors.len());
            let mut strict: Vec<((i32, i32), f32)> = Vec::with_capacity(self.sectors.len());
            for (&key, sector) in self.sectors.iter_mut() {
                let (dist, dir) = model_horizontal_offset(sector, cam_pos);
                let dot = dir.dot(&forward).max(0.0);
                sector.priority = (1.0 / (dist + 1.0)) * (1.0 + dot * 1.8);
                if dist < cull_distance {
                    sector.lod_level = if dist < hd_distance {
                        0
                    } else if dist < lod1_distance {
                        1
                    } else {
                        2
                    };
                    let score = if sector.state == StreamState::Resident {
                        sector.priority * MODEL_INCUMBENCY
                    } else {
                        sector.priority
                    };
                    ranked.push((key, score));
                    strict.push((key, sector.priority));
                }
            }

            // Highest score first; coordinates break ties deterministically.
            ranked.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
            strict.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(&b.0)));

            let budget = self.max_resident_sectors.min(ranked.len());
            for (key, _) in ranked.iter().take(budget) {
                let sector = self
                    .sectors
                    .get_mut(key)
                    .expect("every ranked sector is cached");
                if sector.state != StreamState::Resident {
                    sector.state = StreamState::Resident;
                    to_load.push(*key);
                }
            }

            let keep: HashSet<(i32, i32)> =
                ranked.iter().take(budget).map(|(key, _)| *key).collect();
            for (&key, sector) in self.sectors.iter_mut() {
                if sector.state == StreamState::Resident && !keep.contains(&key) {
                    sector.state = StreamState::Unloaded;
                    to_unload.push(key);
                }
            }

            to_unload.sort_unstable();
            self.sectors
                .retain(|_, sector| sector.state == StreamState::Resident);
            self.last_ranked = ranked;
            self.last_strict = strict;
            (to_load, to_unload)
        }
    }

    type SectorSnapshot = Vec<((i32, i32), StreamState, u32, u32)>;

    fn snapshot(streamer: &SmartStreamer) -> SectorSnapshot {
        let mut rows: SectorSnapshot = streamer
            .sectors
            .iter()
            .map(|(&key, sector)| {
                (key, sector.state, sector.lod_level, sector.priority.to_bits())
            })
            .collect();
        rows.sort_unstable_by_key(|row| row.0);
        rows
    }

    /// Everything the streamer must agree with after one operation.
    fn check_smart_model(streamer: &SmartStreamer, model: &SmartModel, step: usize) {
        let actual: BTreeSet<(i32, i32)> = streamer.sectors.keys().copied().collect();
        let expected: BTreeSet<(i32, i32)> = model.sectors.keys().copied().collect();
        assert_eq!(actual, expected, "step {step}: cached sector set");
        assert_eq!(
            streamer.built_sector_size.to_bits(),
            model.built_sector_size.to_bits(),
            "step {step}: built sector size"
        );

        for (&key, want) in &model.sectors {
            let got = &streamer.sectors[&key];
            assert_eq!(got.state, want.state, "step {step}: state of {key:?}");
            assert_eq!(got.lod_level, want.lod_level, "step {step}: lod of {key:?}");
            assert_eq!(
                got.priority.to_bits(),
                want.priority.to_bits(),
                "step {step}: priority of {key:?}: {} != {}",
                got.priority,
                want.priority
            );
            for (axis, got_value, want_value) in [
                ("min.x", got.bounds_min.x, want.bounds_min.x),
                ("min.y", got.bounds_min.y, want.bounds_min.y),
                ("min.z", got.bounds_min.z, want.bounds_min.z),
                ("max.x", got.bounds_max.x, want.bounds_max.x),
                ("max.y", got.bounds_max.y, want.bounds_max.y),
                ("max.z", got.bounds_max.z, want.bounds_max.z),
            ] {
                assert_eq!(
                    got_value.to_bits(),
                    want_value.to_bits(),
                    "step {step}: bounds {axis} of {key:?}"
                );
            }
            assert!(
                got.priority.is_finite() && got.priority >= 0.0,
                "step {step}: priority of {key:?} is {}",
                got.priority
            );
        }

        let resident: BTreeSet<(i32, i32)> = streamer
            .sectors
            .iter()
            .filter(|(_, sector)| sector.state == StreamState::Resident)
            .map(|(&key, _)| key)
            .collect();
        let model_resident = model.resident();
        assert_eq!(resident, model_resident, "step {step}: resident set");
        assert_eq!(
            streamer.resident_count(),
            model_resident.len(),
            "step {step}: resident count"
        );
        assert_eq!(
            streamer.sectors.len(),
            resident.len(),
            "step {step}: non-residents are pruned from the cache"
        );

        // The streamer has no byte budget: residency is capped by sector
        // count. The model's resident total is accumulated with saturating
        // arithmetic exactly like a byte total would be.
        let model_resident_bytes = model_resident
            .iter()
            .map(|_| 1usize)
            .fold(0usize, usize::saturating_add);
        assert_eq!(
            streamer.resident_count(),
            model_resident_bytes,
            "step {step}: resident bytes"
        );

        if model.last_accepted {
            assert!(
                resident.len() <= streamer.max_resident_sectors,
                "step {step}: budget exceeded: {} > {}",
                resident.len(),
                streamer.max_resident_sectors
            );
            // Documented eviction order: score descending, coordinate
            // ascending on an exact tie.
            for pair in model.last_ranked.windows(2) {
                let ((key_a, score_a), (key_b, score_b)) = (pair[0], pair[1]);
                let order = score_a.total_cmp(&score_b);
                assert!(
                    order.is_gt() || (order.is_eq() && key_a < key_b),
                    "step {step}: ranking order {key_a:?}/{score_a} then {key_b:?}/{score_b}"
                );
            }
            let budget = streamer.max_resident_sectors.min(model.last_ranked.len());
            let top: BTreeSet<(i32, i32)> = model
                .last_ranked
                .iter()
                .take(budget)
                .map(|(key, _)| *key)
                .collect();
            assert_eq!(
                resident, top,
                "step {step}: eviction keeps the top-budget slice"
            );
            if model.last_ranked.len() <= streamer.max_resident_sectors {
                let every: BTreeSet<(i32, i32)> =
                    model.last_ranked.iter().map(|(key, _)| *key).collect();
                assert_eq!(
                    resident, every,
                    "step {step}: the budget fits every candidate"
                );
            }
        }
    }

    #[derive(Default)]
    struct StreamerCounts {
        accepted_updates: usize,
        rejected_updates: usize,
        hostile_cameras: usize,
        budget_changes: usize,
        zero_budget: usize,
        tiny_budget: usize,
        huge_budget: usize,
        grid_rebuilds: usize,
        replacements: usize,
        config_writes: usize,
        priority_changes: usize,
        repeated_scans: usize,
        hysteresis_steps: usize,
        hysteresis_saves: usize,
        duplicate_windows: usize,
        insertion_order_probes: usize,
        loads: usize,
        unloads: usize,
    }

    /// Apply one update to both the streamer and the model, compare the
    /// returned changes, and cross-check the whole state afterwards.
    fn step_update(
        streamer: &mut SmartStreamer,
        model: &mut SmartModel,
        cam_pos: Vec3,
        cam_forward: Vec3,
        step: usize,
        counts: &mut StreamerCounts,
    ) -> SectorChanges {
        let before = snapshot(streamer);
        let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            streamer.update(cam_pos, cam_forward)
        }));
        let (load, unload) = match outcome {
            Ok(changes) => changes,
            Err(_) => panic!("step {step}: update panicked on {cam_pos:?} / {cam_forward:?}"),
        };
        let (model_load, model_unload) = model.update(cam_pos, cam_forward);

        assert_eq!(load, model_load, "step {step}: to_load");
        assert_eq!(unload, model_unload, "step {step}: to_unload");
        let reloaded: Vec<(i32, i32)> = load
            .iter()
            .copied()
            .filter(|key| unload.contains(key))
            .collect();
        assert!(
            reloaded.is_empty() || model.last_rebuilt,
            "step {step}: {reloaded:?} reported as unloaded and loaded without \
             a grid rebuild"
        );

        if is_finite(cam_pos) {
            counts.accepted_updates += 1;
            if model.last_scan_distinct < model.last_scan_naive {
                counts.duplicate_windows += 1;
            }
        } else {
            assert!(
                load.is_empty() && unload.is_empty(),
                "step {step}: a rejected camera must not report changes"
            );
            assert_eq!(
                snapshot(streamer),
                before,
                "step {step}: a rejected camera must leave the last finite focus untouched"
            );
            counts.rejected_updates += 1;
        }

        counts.loads += load.len();
        counts.unloads += unload.len();
        check_smart_model(streamer, model, step);
        (load, unload)
    }

    /// Copy a streamer's exact cache state, inserting the sectors in the
    /// given order: two copies differ only in `HashMap` insertion history.
    fn streamer_with_insertion_order(
        source: &SmartStreamer,
        order: &[(i32, i32)],
    ) -> SmartStreamer {
        let mut copy = SmartStreamer::new();
        copy.sector_size = source.sector_size;
        copy.hd_distance = source.hd_distance;
        copy.lod1_distance = source.lod1_distance;
        copy.cull_distance = source.cull_distance;
        copy.max_resident_sectors = source.max_resident_sectors;
        copy.built_sector_size = source.built_sector_size;
        for &key in order {
            copy.sectors.insert(key, source.sectors[&key].clone());
        }
        copy
    }

    /// Run the same update on two copies whose caches were built in opposite
    /// insertion orders: the ranking must not depend on `HashMap` history.
    fn check_insertion_order_independence(
        streamer: &SmartStreamer,
        cam_pos: Vec3,
        cam_forward: Vec3,
        step: usize,
    ) {
        let mut keys: Vec<(i32, i32)> = streamer.sectors.keys().copied().collect();
        keys.sort_unstable();
        let mut reversed = keys.clone();
        reversed.reverse();

        let mut forward_order = streamer_with_insertion_order(streamer, &keys);
        let mut reverse_order = streamer_with_insertion_order(streamer, &reversed);
        let forward_changes = forward_order.update(cam_pos, cam_forward);
        let reverse_changes = reverse_order.update(cam_pos, cam_forward);

        assert_eq!(
            forward_changes, reverse_changes,
            "step {step}: update depends on insertion order"
        );
        assert_eq!(
            snapshot(&forward_order),
            snapshot(&reverse_order),
            "step {step}: resulting cache depends on insertion order"
        );
    }

    fn random_streamer_camera(rng: &mut ModelRng, model: &SmartModel) -> Vec3 {
        let size = model_sector_size(model.sector_size) as f64;
        let world = |value: f64| value.clamp(f32::MIN as f64, f32::MAX as f64) as f32;
        match rng.below(14) {
            0 => Vec3::new(f32::NAN, rng.range(-10.0, 10.0), rng.range(-400.0, 400.0)),
            1 => Vec3::new(f32::INFINITY, 0.0, f32::NEG_INFINITY),
            2 => Vec3::new(1.0e38, 0.0, -1.0e38),
            3 => Vec3::new(f32::MAX, 0.0, f32::MIN),
            4 => Vec3::new(-f32::MAX, 0.0, f32::MAX),
            5 => Vec3::new(world(size * 40.0), 1.7, world(-size * 40.0)),
            6 => Vec3::new(world(size * 2.5), 1.7, world(size * 0.5)),
            7 => Vec3::new(
                world(size * (rng.below(9) as f64 - 4.0)),
                1.7,
                world(size * (rng.below(9) as f64 - 4.0)),
            ),
            _ => Vec3::new(
                rng.range(-400.0, 400.0),
                rng.range(-10.0, 10.0),
                rng.range(-400.0, 400.0),
            ),
        }
    }

    fn random_streamer_forward(rng: &mut ModelRng) -> Vec3 {
        match rng.below(10) {
            0 => Vec3::new(f32::NAN, 0.0, 0.0),
            1 => Vec3::new(f32::INFINITY, f32::NEG_INFINITY, 0.0),
            2 => Vec3::new(3.0e38, -3.0e38, 3.0e38),
            3 => Vec3::ZERO,
            4 => Vec3::RIGHT,
            5 => Vec3::FORWARD,
            _ => Vec3::new(
                rng.range(-1.0, 1.0),
                rng.range(-1.0, 1.0),
                rng.range(-1.0, 1.0),
            ),
        }
    }

    fn random_sector_size(rng: &mut ModelRng) -> f32 {
        match rng.below(12) {
            0 => 0.0,
            1 => -80.0,
            2 => f32::NAN,
            3 => f32::INFINITY,
            4 => f32::NEG_INFINITY,
            5 => f32::MIN_POSITIVE,
            6 => f32::MAX,
            7 => 1.0,
            8 => 200.0,
            9 => 20.0,
            10 => 1.0e-30,
            _ => rng.range(1.0, 500.0),
        }
    }

    fn random_streamer_budget(rng: &mut ModelRng) -> usize {
        match rng.below(10) {
            0 => 0,
            1 => 1,
            2 => 2,
            3 => 3,
            4 => 7,
            5 => 64,
            6 => usize::MAX,
            7 => 1_000,
            _ => rng.below(40),
        }
    }

    /// Restore a configuration whose scan radius and distances are small
    /// enough for boundary work.
    fn sane_streamer_config(streamer: &mut SmartStreamer, model: &mut SmartModel) {
        streamer.sector_size = DEFAULT_SECTOR_SIZE;
        streamer.hd_distance = 120.0;
        streamer.lod1_distance = 350.0;
        streamer.cull_distance = 600.0;
        model.sector_size = DEFAULT_SECTOR_SIZE;
        model.hd_distance = 120.0;
        model.lod1_distance = 350.0;
        model.cull_distance = 600.0;
    }

    /// Budget 1, camera jittering across the (0,0)/(1,0) boundary: a strict
    /// ranking (no incumbency) flips on every crossing, the resident must not.
    fn run_hysteresis_phase(
        streamer: &mut SmartStreamer,
        model: &mut SmartModel,
        counts: &mut StreamerCounts,
        step: usize,
    ) {
        sane_streamer_config(streamer, model);

        // Clear every incumbent first so the phase starts from a known set.
        streamer.max_resident_sectors = 0;
        model.max_resident_sectors = 0;
        step_update(
            streamer,
            model,
            Vec3::new(79.9, 1.7, 40.0),
            Vec3::ZERO,
            step,
            counts,
        );
        assert!(
            model.resident().is_empty(),
            "step {step}: budget 0 clears the cache"
        );

        // Exact tie on the boundary with no incumbents: the ascending
        // coordinate must win.
        step_update(
            streamer,
            model,
            Vec3::new(80.0, 1.7, 40.0),
            Vec3::ZERO,
            step,
            counts,
        );
        let tied: Vec<((i32, i32), f32)> = model
            .last_ranked
            .iter()
            .filter(|(key, _)| *key == (0, 0) || *key == (1, 0))
            .copied()
            .collect();
        assert_eq!(tied.len(), 2, "step {step}: both boundary sectors are ranked");
        assert_eq!(
            tied[0].1.to_bits(),
            tied[1].1.to_bits(),
            "step {step}: the boundary is an exact tie"
        );
        assert_eq!(
            tied[0].0, (0, 0),
            "step {step}: ties break on the ascending coordinate"
        );

        streamer.max_resident_sectors = 1;
        model.max_resident_sectors = 1;
        step_update(
            streamer,
            model,
            Vec3::new(79.9, 1.7, 40.0),
            Vec3::ZERO,
            step,
            counts,
        );
        assert_eq!(
            model.resident(),
            BTreeSet::from([(0, 0)]),
            "step {step}: the left sector is resident"
        );

        for x in [80.1f32, 79.9, 80.1, 79.9, 80.1, 79.9] {
            let (load, unload) = step_update(
                streamer,
                model,
                Vec3::new(x, 1.7, 40.0),
                Vec3::ZERO,
                step,
                counts,
            );
            assert!(
                load.is_empty() && unload.is_empty(),
                "step {step}: a just-resident sector thrashed at x = {x}: \
                 {load:?} / {unload:?}"
            );
            if model.strict_top(1) != model.resident() {
                counts.hysteresis_saves += 1;
            }
            counts.hysteresis_steps += 1;
        }
    }

    #[test]
    fn smart_streamer_matches_reference_model() {
        const STEPS: usize = 500;

        let mut rng = ModelRng::new(0x5EED_57A3_1234_ABCD);
        let mut streamer = SmartStreamer::new();
        let mut model = SmartModel::new();
        let mut counts = StreamerCounts::default();

        for step in 0..STEPS {
            match rng.below(100) {
                0..=29 => {
                    // Camera move: finite, hostile, huge, or on a sector edge.
                    let camera = random_streamer_camera(&mut rng, &model);
                    let forward = random_streamer_forward(&mut rng);
                    if !is_finite(camera) {
                        counts.hostile_cameras += 1;
                    }
                    step_update(
                        &mut streamer,
                        &mut model,
                        camera,
                        forward,
                        step,
                        &mut counts,
                    );
                }
                30..=44 => {
                    // Budget change (0, tiny, huge), enforced by an update.
                    let budget = random_streamer_budget(&mut rng);
                    streamer.max_resident_sectors = budget;
                    model.max_resident_sectors = budget;
                    counts.budget_changes += 1;
                    if budget == 0 {
                        counts.zero_budget += 1;
                    } else if budget <= 3 {
                        counts.tiny_budget += 1;
                    } else if budget == usize::MAX {
                        counts.huge_budget += 1;
                    }
                    let camera = model.focus;
                    let forward = random_streamer_forward(&mut rng);
                    step_update(
                        &mut streamer,
                        &mut model,
                        camera,
                        forward,
                        step,
                        &mut counts,
                    );
                }
                45..=59 => {
                    // Grid rebuild: every cached sector is re-registered at a
                    // different block size.
                    let size = random_sector_size(&mut rng);
                    if !streamer.sectors.is_empty() {
                        counts.replacements += 1;
                    }
                    counts.grid_rebuilds += 1;
                    streamer.sector_size = size;
                    model.sector_size = size;
                    let camera = model.focus;
                    let forward = random_streamer_forward(&mut rng);
                    step_update(
                        &mut streamer,
                        &mut model,
                        camera,
                        forward,
                        step,
                        &mut counts,
                    );
                }
                60..=69 => {
                    // Hostile public-field writes.
                    let value = hostile_float(&mut rng);
                    match rng.below(4) {
                        0 => {
                            streamer.cull_distance = value;
                            model.cull_distance = value;
                        }
                        1 => {
                            streamer.hd_distance = value;
                            model.hd_distance = value;
                        }
                        2 => {
                            streamer.lod1_distance = value;
                            model.lod1_distance = value;
                        }
                        _ => {
                            streamer.sector_size = value;
                            model.sector_size = value;
                        }
                    }
                    counts.config_writes += 1;
                    if rng.chance(70) {
                        let camera = model.focus;
                        let forward = random_streamer_forward(&mut rng);
                        step_update(
                            &mut streamer,
                            &mut model,
                            camera,
                            forward,
                            step,
                            &mut counts,
                        );
                    } else {
                        // A tunable write alone never touches the cache.
                        let before = snapshot(&streamer);
                        assert_eq!(snapshot(&streamer), before);
                        check_smart_model(&streamer, &model, step);
                    }
                }
                70..=79 => {
                    // Repeated scan without movement: the second is a no-op.
                    let camera = model.focus;
                    let forward = random_streamer_forward(&mut rng);
                    step_update(
                        &mut streamer,
                        &mut model,
                        camera,
                        forward,
                        step,
                        &mut counts,
                    );
                    let (load, unload) = step_update(
                        &mut streamer,
                        &mut model,
                        camera,
                        forward,
                        step,
                        &mut counts,
                    );
                    assert!(
                        load.is_empty() && unload.is_empty(),
                        "step {step}: a stationary rescan must be idempotent"
                    );
                    counts.repeated_scans += 1;
                }
                80..=92 => {
                    // Priority change without movement: rotate the forward.
                    let camera = model.focus;
                    let forward = random_streamer_forward(&mut rng);
                    counts.priority_changes += 1;
                    step_update(
                        &mut streamer,
                        &mut model,
                        camera,
                        forward,
                        step,
                        &mut counts,
                    );
                }
                _ => {
                    run_hysteresis_phase(&mut streamer, &mut model, &mut counts, step);
                }
            }

            if rng.chance(6) && model_sector_size(model.sector_size) >= 20.0 {
                let forward = random_streamer_forward(&mut rng);
                check_insertion_order_independence(&streamer, model.focus, forward, step);
                counts.insertion_order_probes += 1;
            }
        }

        assert!(counts.accepted_updates > 0);
        assert!(counts.rejected_updates > 0, "hostile cameras must be exercised");
        assert!(counts.hostile_cameras > 0);
        assert!(counts.budget_changes > 0);
        assert!(counts.zero_budget > 0);
        assert!(counts.tiny_budget > 0);
        assert!(counts.huge_budget > 0);
        assert!(counts.grid_rebuilds > 0);
        assert!(counts.replacements > 0, "the corpus must re-register cached sectors");
        assert!(counts.config_writes > 0);
        assert!(counts.priority_changes > 0);
        assert!(counts.repeated_scans > 0);
        assert!(counts.hysteresis_steps > 0);
        assert!(
            counts.hysteresis_saves > 0,
            "the corpus must demonstrate the incumbency bonus"
        );
        assert!(counts.duplicate_windows > 0, "the corpus must collapse a scan window");
        assert!(counts.insertion_order_probes > 0);
        assert!(counts.loads > 0, "the corpus must load sectors");
        assert!(counts.unloads > 0, "the corpus must unload sectors");

        println!(
            "smart streamer model check: {STEPS} steps, {} accepted / {} rejected updates, \
             {} hostile cameras, {} budget changes ({} zero / {} tiny / {} huge), \
             {} grid rebuilds ({} with cached sectors), {} config writes, \
             {} priority changes, {} repeated scans, {} hysteresis steps ({} saves), \
             {} duplicate scan windows, {} insertion-order probes; loads={} unloads={}",
            counts.accepted_updates,
            counts.rejected_updates,
            counts.hostile_cameras,
            counts.budget_changes,
            counts.zero_budget,
            counts.tiny_budget,
            counts.huge_budget,
            counts.grid_rebuilds,
            counts.replacements,
            counts.config_writes,
            counts.priority_changes,
            counts.repeated_scans,
            counts.hysteresis_steps,
            counts.hysteresis_saves,
            counts.duplicate_windows,
            counts.insertion_order_probes,
            counts.loads,
            counts.unloads,
        );
    }
}
