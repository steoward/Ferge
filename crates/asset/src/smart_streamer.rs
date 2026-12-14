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
}
