//! Capsule-vs-AABB collision, ground queries and level raycasts.
//!
//! The engine's `ow_physics` world is not used for the mission: it is a broad
//! framework without a solved narrowphase step. Everything here is direct
//! geometry so the 60 Hz loop stays flat.
//!
//! Level-wide queries ([`move_capsule`], [`ground_below`], [`raycast_level`])
//! go through a bucketed XZ index of the colliders. The index is cached per
//! thread and validated against a fingerprint of `Level::colliders` plus the
//! resident collider set, so it rebuilds automatically when the collider list
//! changes (count, geometry or tags, including the vault-door tag flip) or
//! when streaming loads or unloads a sector. When the index cannot be built
//! every query falls back to a linear scan.
//!
//! # Resident colliders
//!
//! A streaming owner can hide the colliders of unloaded sectors with
//! [`set_resident`] (or [`install_colliders`], which also validates the index
//! immediately) and restore the whole level with [`clear_resident`]. The API
//! takes plain `u32` indices into `Level::colliders` -- the handles a streamer
//! reports -- so this module never depends on the streaming implementation.
//! While a set is installed every collider query answers from it (an empty set
//! hides all colliders); terrain queries are unaffected because the heightfield
//! is not sectorized. Residency is part of the LOS memo fingerprint
//! ([`collision_revision`]), so a cached line-of-sight answer cannot survive a
//! sector change.

use std::cell::{Cell, RefCell};

use ow_math::Vec3;
use ow_physics::Heightfield;

use crate::level::{BoxCollider, ColliderTag, GroundField, Level};

/// Edge length of one spatial-index cell, in metres.
const GRID_CELL: f32 = 4.0;
/// Colliders are grown by this much when inserted so inclusive boundary tests
/// (such as `ground_below`'s point containment) still find them.
const GRID_PAD: f32 = 1e-3;
/// Upper bound on grid resolution, and with it the index's memory budget: at
/// most `MAX_GRID_CELLS_PER_AXIS²` cells are ever allocated, whatever the
/// collider coordinates are. Real levels are a few hundred metres wide, so
/// this is only a guard against pathological data; queries stay correct when
/// it clamps, they just see more candidates per cell.
const MAX_GRID_CELLS_PER_AXIS: usize = 512;
/// Maximum terrain rise a moving capsule steps onto, in metres.
const MAX_STEP: f32 = 0.5;
/// Minimum terrain normal Y for a rise to count as walkable (~60 degrees).
const MIN_WALKABLE_NORMAL_Y: f32 = 0.5;
/// Vertical window below/above the feet for "standing on something".
const GROUNDED_PROBE: f32 = 0.08;
/// Vertical window for the ground height fed to `Actor::integrate`: small
/// ledges snap, real drops do not.
const SNAP_UP: f32 = 0.5;
const SNAP_DOWN: f32 = 0.5;

/// Vertical capsule standing on `feet`.
#[derive(Clone, Copy, Debug)]
pub struct Capsule {
    pub feet: Vec3,
    pub radius: f32,
    pub height: f32,
}

impl Capsule {
    pub fn new(feet: Vec3, radius: f32, height: f32) -> Self {
        Self { feet, radius, height }
    }

    pub fn center(&self) -> Vec3 {
        self.feet + Vec3::new(0.0, self.height * 0.5, 0.0)
    }

    /// Eye height for camera / aim origin.
    pub fn eye(&self) -> Vec3 {
        self.feet + Vec3::new(0.0, self.height - 0.14, 0.0)
    }

    /// Approximate chest height for hit tests.
    pub fn chest(&self) -> Vec3 {
        self.feet + Vec3::new(0.0, self.height * 0.62, 0.0)
    }
}

/// Result of a depenetration pass.
#[derive(Clone, Copy, Debug, Default)]
pub struct MoveResult {
    pub hit_wall: bool,
    pub hit_ceiling: bool,
    pub grounded: bool,
    /// Highest walkable surface under the resolved feet within a 0.5 m step,
    /// as used by `Actor::integrate` to stay on the floor. `None` when the
    /// capsule is airborne over nothing.
    pub ground: Option<f32>,
}

// ---------------------------------------------------------------------------
// Spatial index
// ---------------------------------------------------------------------------

/// Bucketed XZ index over the visible colliders, stored as a compressed grid:
/// `starts[cell]..starts[cell + 1]` slices `items` for that cell.
///
/// The index is an accelerator, never the source of truth. Its extent is
/// capped at [`MAX_GRID_CELLS_PER_AXIS`]² cells and clamped to the level's
/// world bounds, so a hostile coordinate can neither resize it nor drag its
/// origin out of the f32 range where a cell is still representable. Colliders
/// outside the clamped extent are filed under the edge cells rather than
/// dropped: a probe at the same coordinate lands in the same edge cell, so it
/// still finds them. If even that degenerates, the grid stays empty and every
/// query uses the exact linear scan.
#[derive(Default)]
struct ColliderGrid {
    min_x: f32,
    min_z: f32,
    nx: usize,
    nz: usize,
    starts: Vec<usize>,
    items: Vec<u32>,
    /// Indices into `Level::colliders` covered by this grid, ascending. The
    /// empty-grid fallback scans exactly this list, so it also carries the
    /// resident filter (the whole level when no filter is installed).
    visible: Vec<u32>,
    /// Fingerprint of the collision state this grid was built from.
    fingerprint: u64,
}

impl ColliderGrid {
    /// An empty grid means "no acceleration available": every query falls
    /// back to iterating the visible colliders.
    fn is_empty(&self) -> bool {
        self.nx == 0 || self.nz == 0
    }

    /// Index over the whole level (unfiltered callers and tests).
    #[cfg(test)]
    fn build(level: &Level, fingerprint: u64) -> Self {
        Self::build_from(level, None, fingerprint)
    }

    /// Index over `resident` (`None` = the whole level), a list of indices
    /// into `level.colliders`.
    ///
    /// Items are stored as level indices and inserted in ascending order, so
    /// for the full set the bounds, cells and item lists are identical to the
    /// unfiltered build (only the fingerprint can differ).
    fn build_from(level: &Level, resident: Option<&[u32]>, fingerprint: u64) -> Self {
        let visible = visible_indices(level, resident);
        let mut min_x = f32::INFINITY;
        let mut min_z = f32::INFINITY;
        let mut max_x = f32::NEG_INFINITY;
        let mut max_z = f32::NEG_INFINITY;
        for &index in &visible {
            let c = &level.colliders[index as usize];
            let (cmin, cmax) = (c.min(), c.max());
            min_x = min_x.min(cmin.x);
            min_z = min_z.min(cmin.z);
            max_x = max_x.max(cmax.x);
            max_z = max_z.max(cmax.z);
        }
        if visible.is_empty()
            || !(min_x.is_finite() && min_z.is_finite() && max_x.is_finite() && max_z.is_finite())
        {
            return Self {
                visible,
                fingerprint,
                ..Self::default()
            };
        }

        min_x -= GRID_PAD;
        min_z -= GRID_PAD;
        max_x += GRID_PAD;
        max_z += GRID_PAD;
        // The index only needs to cover the world. Clamping the extent to the
        // level bounds keeps a hostile coordinate from dragging the origin out
        // to f32::MAX, where adding the grid's own width is absorbed and the
        // ray clip collapses. Colliders outside the bounds are still inserted
        // below -- `cell_span` files them under the edge cells -- so a query at
        // the same coordinate lands in the same edge cell and still finds them.
        let (min_x, max_x) = clamp_extent(min_x, max_x, level.bounds_min.x, level.bounds_max.x);
        let (min_z, max_z) = clamp_extent(min_z, max_z, level.bounds_min.z, level.bounds_max.z);
        let nx = axis_cells(min_x, max_x);
        let nz = axis_cells(min_z, max_z);
        // `collect_ray` rebuilds the grid's far edge as `min + cells * GRID_CELL`
        // in f32. At extreme magnitudes the addition is absorbed and the grid
        // degenerates to a point, which would hide every collider from ray
        // queries. Reject the accelerator instead (the documented empty-grid
        // state): every query then uses the exact linear scan. The `<=` form
        // also rejects a NaN edge.
        let far_x = min_x + nx as f32 * GRID_CELL;
        let far_z = min_z + nz as f32 * GRID_CELL;
        if far_x <= min_x || far_z <= min_z || !far_x.is_finite() || !far_z.is_finite() {
            return Self {
                visible,
                fingerprint,
                ..Self::default()
            };
        }
        let cells = nx * nz;

        // Count, prefix-sum, then fill: no per-cell Vec allocations.
        let mut counts = vec![0u32; cells];
        for &index in &visible {
            let c = &level.colliders[index as usize];
            let (cmin, cmax) = (c.min(), c.max());
            let (x0, x1) = cell_span(cmin.x - GRID_PAD, cmax.x + GRID_PAD, min_x, nx);
            let (z0, z1) = cell_span(cmin.z - GRID_PAD, cmax.z + GRID_PAD, min_z, nz);
            for z in z0..=z1 {
                for x in x0..=x1 {
                    counts[z * nx + x] += 1;
                }
            }
        }
        let mut starts = Vec::with_capacity(cells + 1);
        let mut total = 0usize;
        starts.push(0);
        for &count in &counts {
            total += count as usize;
            starts.push(total);
        }
        let mut cursor = starts[..cells].to_vec();
        let mut items = vec![0u32; total];
        for &index in &visible {
            let c = &level.colliders[index as usize];
            let (cmin, cmax) = (c.min(), c.max());
            let (x0, x1) = cell_span(cmin.x - GRID_PAD, cmax.x + GRID_PAD, min_x, nx);
            let (z0, z1) = cell_span(cmin.z - GRID_PAD, cmax.z + GRID_PAD, min_z, nz);
            for z in z0..=z1 {
                for x in x0..=x1 {
                    let slot = &mut cursor[z * nx + x];
                    items[*slot] = index;
                    *slot += 1;
                }
            }
        }

        Self {
            min_x,
            min_z,
            nx,
            nz,
            starts,
            items,
            visible,
            fingerprint,
        }
    }

    /// Collects every collider whose (padded) XZ extent shares a cell with
    /// the query box. The result is sorted by collider index so callers keep
    /// the level's original iteration order (resolution is order-dependent).
    fn collect_box(&self, min_x: f32, max_x: f32, min_z: f32, max_z: f32, out: &mut Vec<u32>) {
        out.clear();
        if self.is_empty() {
            self.collect_all(out);
            return;
        }
        let (x0, x1) = cell_span(min_x, max_x, self.min_x, self.nx);
        let (z0, z1) = cell_span(min_z, max_z, self.min_z, self.nz);
        for z in z0..=z1 {
            let row = z * self.nx;
            for x in x0..=x1 {
                let cell = row + x;
                let start = self.starts[cell];
                let end = self.starts[cell + 1];
                out.extend_from_slice(&self.items[start..end]);
            }
        }
        out.sort_unstable();
        out.dedup();
    }

    /// Collects the colliders under a single point (ground probes).
    fn collect_point(&self, x: f32, z: f32, out: &mut Vec<u32>) {
        self.collect_box(x, x, z, z, out);
    }

    /// Collects every visible collider in the grid.
    fn collect_all(&self, out: &mut Vec<u32>) {
        out.clear();
        out.extend_from_slice(&self.visible);
    }

    /// Collects the colliders in every cell crossed by the XZ projection of
    /// the ray segment, via a 2D Amanatides–Woo walk.
    fn collect_ray(&self, origin: Vec3, dir: Vec3, max_dist: f32, out: &mut Vec<u32>) {
        out.clear();
        if self.is_empty() {
            self.collect_all(out);
            return;
        }
        let grid_max_x = self.min_x + self.nx as f32 * GRID_CELL;
        let grid_max_z = self.min_z + self.nz as f32 * GRID_CELL;

        // Clip the segment to the grid in XZ. Every collider lives inside the
        // grid, so anything outside the clip cannot be hit. `s` is the
        // distance parameter along `dir`: position = origin + dir * s.
        let mut s0 = 0.0f32;
        let mut s1 = max_dist;
        let p = [origin.x, origin.z];
        let d = [dir.x, dir.z];
        let lo = [self.min_x, self.min_z];
        let hi = [grid_max_x, grid_max_z];
        for axis in 0..2 {
            let dd = d[axis];
            if dd.abs() < 1e-9 {
                if p[axis] < lo[axis] || p[axis] > hi[axis] {
                    return;
                }
            } else {
                let inv = 1.0 / dd;
                let mut ta = (lo[axis] - p[axis]) * inv;
                let mut tb = (hi[axis] - p[axis]) * inv;
                if ta > tb {
                    std::mem::swap(&mut ta, &mut tb);
                }
                s0 = s0.max(ta);
                s1 = s1.min(tb);
                if s0 > s1 {
                    return;
                }
            }
        }
        let start = origin + dir * s0;
        let end = origin + dir * s1;

        let cell_x = |x: f32| (((x - self.min_x) / GRID_CELL).floor().max(0.0) as usize).min(self.nx - 1);
        let cell_z = |z: f32| (((z - self.min_z) / GRID_CELL).floor().max(0.0) as usize).min(self.nz - 1);
        let mut cx = cell_x(start.x);
        let mut cz = cell_z(start.z);
        let end_x = cell_x(end.x);
        let end_z = cell_z(end.z);

        let step_x: i32 = if end.x > start.x {
            1
        } else if end.x < start.x {
            -1
        } else {
            0
        };
        let step_z: i32 = if end.z > start.z {
            1
        } else if end.z < start.z {
            -1
        } else {
            0
        };
        let inv_dx = if dir.x.abs() > 1e-9 { 1.0 / dir.x } else { f32::INFINITY };
        let inv_dz = if dir.z.abs() > 1e-9 { 1.0 / dir.z } else { f32::INFINITY };
        let mut t_max_x = if step_x != 0 {
            let boundary = self.min_x + (cx as f32 + if step_x > 0 { 1.0 } else { 0.0 }) * GRID_CELL;
            (boundary - start.x) * inv_dx
        } else {
            f32::INFINITY
        };
        let mut t_max_z = if step_z != 0 {
            let boundary = self.min_z + (cz as f32 + if step_z > 0 { 1.0 } else { 0.0 }) * GRID_CELL;
            (boundary - start.z) * inv_dz
        } else {
            f32::INFINITY
        };
        let t_delta_x = if step_x != 0 { (GRID_CELL * inv_dx).abs() } else { f32::INFINITY };
        let t_delta_z = if step_z != 0 { (GRID_CELL * inv_dz).abs() } else { f32::INFINITY };

        let mut guard = 0usize;
        loop {
            let cell = cz * self.nx + cx;
            let from = self.starts[cell];
            let to = self.starts[cell + 1];
            out.extend_from_slice(&self.items[from..to]);
            if (cx == end_x && cz == end_z) || guard > self.nx + self.nz + 2 {
                break;
            }
            if t_max_x < t_max_z {
                let next = cx as i32 + step_x;
                if next < 0 || next >= self.nx as i32 {
                    break;
                }
                cx = next as usize;
                t_max_x += t_delta_x;
            } else {
                let next = cz as i32 + step_z;
                if next < 0 || next >= self.nz as i32 {
                    break;
                }
                cz = next as usize;
                t_max_z += t_delta_z;
            }
            guard += 1;
        }
        out.sort_unstable();
        out.dedup();
    }
}

/// Cells along one axis covering `[min, max]`.
///
/// The span is computed in f64 and capped before the integer conversion. Two
/// finite f32 ends near the opposite extremes differ by more than f32::MAX, so
/// the f32 span is infinite, and `(span / GRID_CELL).ceil() as usize + 1` then
/// overflowed: a debug panic, and in release a wrapped count that made the grid
/// empty or wrong. The f64 difference of two f32 values is exact, and the cap
/// is applied as a float, so the cast always lands in `1..=MAX`.
fn axis_cells(min: f32, max: f32) -> usize {
    let span = max as f64 - min as f64;
    let cells = (span / GRID_CELL as f64).ceil() + 1.0;
    cells.clamp(1.0, MAX_GRID_CELLS_PER_AXIS as f64) as usize
}

/// Clamps an extent to the world bounds on one axis when the bounds are usable
/// (finite and ordered). Garbage bounds are ignored; the grid's
/// representability check decides afterwards whether the raw extent is
/// indexable at all.
fn clamp_extent(lo: f32, hi: f32, bound_lo: f32, bound_hi: f32) -> (f32, f32) {
    if bound_lo.is_finite() && bound_hi.is_finite() && bound_lo <= bound_hi {
        (lo.clamp(bound_lo, bound_hi), hi.clamp(bound_lo, bound_hi))
    } else {
        (lo, hi)
    }
}

/// Cell range `[lo, hi]` covered by a coordinate span, clamped to the grid.
fn cell_span(lo: f32, hi: f32, origin: f32, cells: usize) -> (usize, usize) {
    let inv = 1.0 / GRID_CELL;
    let a = (((lo - origin) * inv).floor().max(0.0) as usize).min(cells - 1);
    let b = (((hi - origin) * inv).floor().max(0.0) as usize).min(cells - 1);
    (a.min(b), a.max(b))
}

/// Level indices visible to collision queries, ascending.
///
/// `None` is the whole level. A resident list is sanitised here rather than at
/// install time because only the level knows how many colliders exist:
/// duplicates are removed and ids past the end are ignored, so a stale or
/// hostile streaming report cannot panic a query or index a missing collider.
fn visible_indices(level: &Level, resident: Option<&[u32]>) -> Vec<u32> {
    let count = level.colliders.len();
    match resident {
        None => (0..count as u32).collect(),
        Some(ids) => {
            let mut visible: Vec<u32> = ids
                .iter()
                .copied()
                .filter(|&id| (id as usize) < count)
                .collect();
            visible.sort_unstable();
            visible.dedup();
            visible
        }
    }
}

thread_local! {
    /// One grid per thread; the mission runs all collision on one thread.
    static COLLIDER_CACHE: RefCell<Option<ColliderGrid>> = const { RefCell::new(None) };
    /// Bumped whenever the cached grid is rebuilt or explicitly dropped.
    static GRID_REVISION: Cell<u64> = const { Cell::new(0) };
    /// Reused candidate buffer so queries stay allocation-free after warm-up.
    static QUERY_SCRATCH: RefCell<Vec<u32>> = const { RefCell::new(Vec::new()) };
    /// Resident collider subset installed by the streaming owner, or `None`
    /// when every collider is visible. Sorted and deduplicated.
    static RESIDENT_COLLIDERS: RefCell<Option<Vec<u32>>> = const { RefCell::new(None) };
}

/// FNV-1a offset basis, shared by the collision fingerprints.
const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
/// FNV-1a prime, shared by the collision fingerprints.
const FNV_PRIME: u64 = 0x0000_0100_0000_01b3;
/// Domain separator mixed before the resident ids so an installed set can
/// never produce the unfiltered fingerprint.
const RESIDENT_DOMAIN: u64 = 0x5245_5349_4445_4e54;

/// One FNV-1a step.
fn fnv_mix(hash: u64, value: u64) -> u64 {
    (hash ^ value).wrapping_mul(FNV_PRIME)
}

/// FNV-1a over everything that can affect collision: collider order, count,
/// geometry, tags and ids, plus the terrain revision and a cheap terrain
/// signature. Equal fingerprints guarantee an identical grid and identical
/// raycast/capsule/ground results.
fn collider_fingerprint(level: &Level) -> u64 {
    let mut hash = FNV_OFFSET;
    let mut mix = |value: u64| {
        hash = fnv_mix(hash, value);
    };
    mix(level.colliders.len() as u64);
    for c in &level.colliders {
        for v in [c.center.x, c.center.y, c.center.z, c.half.x, c.half.y, c.half.z] {
            mix(v.to_bits() as u64);
        }
        mix(c.tag as u64);
        mix(c.id as u64);
    }
    // Terrain queries are clamped to the level bounds (`Level::terrain_height`),
    // so bounds are collision state too even though they are not colliders.
    for v in [
        level.bounds_min.x,
        level.bounds_min.z,
        level.bounds_max.x,
        level.bounds_max.z,
    ] {
        mix(v.to_bits() as u64);
    }
    // The heightfield feeds ground probes and raycasts, so it is part of the
    // collision state. `GroundField::signature` hashes every sample and
    // coverage flag (computed once when the field is installed), so even a
    // direct replacement of the public field invalidates cached queries.
    mix(level.terrain_revision);
    mix(level.terrain.as_ref().map_or(0, GroundField::signature));
    mix(level.terrain.is_some() as u64);
    hash
}

/// [`collider_fingerprint`] plus the resident set, when one is installed.
///
/// Residency is collision state: hiding a collider must change the cached
/// index key and the LOS memo key ([`collision_revision`]), or a cached answer
/// from before the sector unloaded would be served as if it were fresh.
fn effective_fingerprint(level: &Level) -> u64 {
    let mut hash = collider_fingerprint(level);
    RESIDENT_COLLIDERS.with(|resident| {
        if let Some(ids) = resident.borrow().as_deref() {
            hash = fnv_mix(hash, RESIDENT_DOMAIN);
            hash = fnv_mix(hash, ids.len() as u64);
            for &id in ids {
                hash = fnv_mix(hash, id as u64);
            }
        }
    });
    hash
}

/// Runs `f` with the up-to-date spatial index for `level` and a scratch buffer.
///
/// The index is rebuilt only when the collision fingerprint (level content
/// plus the resident set) changed, so the expensive bucketing happens once per
/// level version.
fn with_index<R>(level: &Level, f: impl FnOnce(&ColliderGrid, &mut Vec<u32>) -> R) -> R {
    let fingerprint = effective_fingerprint(level);
    COLLIDER_CACHE.with(|cache| {
        let stale = cache
            .borrow()
            .as_ref()
            .is_none_or(|grid| grid.fingerprint != fingerprint);
        if stale {
            let grid = RESIDENT_COLLIDERS.with(|resident| {
                ColliderGrid::build_from(level, resident.borrow().as_deref(), fingerprint)
            });
            *cache.borrow_mut() = Some(grid);
            GRID_REVISION.with(|revision| revision.set(revision.get().wrapping_add(1)));
        }
        let cached = cache.borrow();
        let grid = cached.as_ref().expect("collision index was just built");
        QUERY_SCRATCH.with(|scratch| f(grid, &mut scratch.borrow_mut()))
    })
}

/// Monotonic revision of this thread's collision index.
///
/// Changes whenever the cached index is rebuilt because the collider set (or
/// the resident collider set) changed, or when [`invalidate_collision_index`]
/// is called. Actor AI uses it to key line-of-sight caches without inspecting
/// the level.
pub fn collision_revision() -> u64 {
    GRID_REVISION.with(|revision| revision.get())
}

/// [`collision_revision`] for `level`, validating (and if needed rebuilding)
/// the cached index first.
pub fn level_collision_revision(level: &Level) -> u64 {
    with_index(level, |_, _| collision_revision())
}

/// Drops this thread's cached spatial index.
///
/// The cache already notices collider changes through its fingerprint, so
/// this is only needed to force a rebuild after mutating collision-relevant
/// state that lives outside `Level::colliders`.
pub fn invalidate_collision_index() {
    COLLIDER_CACHE.with(|cache| *cache.borrow_mut() = None);
    GRID_REVISION.with(|revision| revision.set(revision.get().wrapping_add(1)));
}

// ---------------------------------------------------------------------------
// Resident collider set
// ---------------------------------------------------------------------------

/// Restricts every collider query in this module to a resident subset.
///
/// `ids` are indices into `Level::colliders` -- the handles a streaming layer
/// reports for the sectors it keeps loaded (`WorldStream::resident_collider_ids`
/// returns exactly this shape). The set is sorted and deduplicated; duplicates,
/// unknown ids and ids past the end of the level are harmless. Calling it again
/// with the same set is a no-op.
///
/// The cached spatial index is dropped and [`collision_revision`] advances
/// immediately, so a line-of-sight memo keyed on the revision cannot serve an
/// answer from before the change; the next query rebuilds the index from the
/// new set. An empty slice hides every collider (terrain queries still
/// answer); [`clear_resident`] restores the whole level.
///
/// The filter is per thread (like the index cache) and applies to every level
/// queried on that thread.
pub fn set_resident(ids: &[u32]) {
    let mut sorted = ids.to_vec();
    sorted.sort_unstable();
    sorted.dedup();
    let changed = RESIDENT_COLLIDERS.with(|resident| {
        let mut resident = resident.borrow_mut();
        if resident.as_deref() == Some(sorted.as_slice()) {
            return false;
        }
        *resident = Some(sorted);
        true
    });
    if changed {
        invalidate_collision_index();
    }
}

/// [`set_resident`] plus an immediate index rebuild for `level`.
///
/// A streaming caller pays the rebuild at the load/unload edge instead of on
/// the next frame's first query. Ids that do not name a collider of `level`
/// are ignored.
pub fn install_colliders(level: &Level, ids: &[u32]) {
    set_resident(ids);
    with_index(level, |_, _| ());
}

/// Removes the resident filter: every collider of the level participates again.
pub fn clear_resident() {
    let changed = RESIDENT_COLLIDERS.with(|resident| {
        let mut resident = resident.borrow_mut();
        if resident.is_none() {
            return false;
        }
        *resident = None;
        true
    });
    if changed {
        invalidate_collision_index();
    }
}

/// Whether collider `index` is visible under the installed resident set.
///
/// Direct-scan queries ([`point_in_solid`], [`resolve_spawn`]) use this so
/// they answer from the same set as the indexed ones. `set_resident` stores
/// sorted ids, so the lookup is a binary search.
fn collider_visible(index: usize) -> bool {
    RESIDENT_COLLIDERS.with(|resident| match resident.borrow().as_deref() {
        None => true,
        Some(ids) => ids.binary_search(&(index as u32)).is_ok(),
    })
}


// ---------------------------------------------------------------------------
// Capsule movement
// ---------------------------------------------------------------------------

/// Moves `capsule` by `delta`, resolving penetration against solid colliders.
///
/// Resolution keeps the historical per-axis semantics in the order Y → X → Z,
/// which stays stable for wall sliding and avoids tunnelling at the mission's
/// speeds (max ~9 m/s at 60 Hz = 15 cm per step). The broad phase runs once
/// for the whole move; the three axis passes then share that candidate list.
pub fn move_capsule(level: &Level, capsule: &mut Capsule, delta: Vec3) -> MoveResult {
    // A poisoned capsule or delta has no meaningful resolution: the axis
    // passes would compare NaN and write a half-updated pose (e.g. a finite Y
    // with a NaN X). Reject the move and leave the capsule untouched so the
    // caller can sanitise and retry.
    if !vec3_finite(capsule.feet)
        || !vec3_finite(delta)
        || !capsule.radius.is_finite()
        || !capsule.height.is_finite()
    {
        return MoveResult::default();
    }
    with_index(level, |grid, candidates| {
        move_capsule_with_grid(level, grid, candidates, capsule, delta)
    })
}

fn move_capsule_with_grid(
    level: &Level,
    grid: &ColliderGrid,
    candidates: &mut Vec<u32>,
    capsule: &mut Capsule,
    delta: Vec3,
) -> MoveResult {
    let start = *capsule;
    // Broad phase for the whole move: the swept XZ footprint plus room for
    // two full depenetration pushes on each side. A longer chain of pushes is
    // detected below and re-resolved against every collider.
    let reach = start.radius * 4.0;
    let min_x = start.feet.x.min(start.feet.x + delta.x) - start.radius - reach;
    let max_x = start.feet.x.max(start.feet.x + delta.x) + start.radius + reach;
    let min_z = start.feet.z.min(start.feet.z + delta.z) - start.radius - reach;
    let max_z = start.feet.z.max(start.feet.z + delta.z) + start.radius + reach;
    grid.collect_box(min_x, max_x, min_z, max_z, candidates);

    let mut cap = start;
    let mut res = MoveResult::default();
    let mut span = Span::around(&cap);
    resolve_axes(level, candidates, &mut cap, delta, &mut res, &mut span);

    if !span.covered_by(start.radius, (min_x, max_x, min_z, max_z)) {
        // Rare: a depenetration chain walked outside the broad phase. Redo
        // with the full list so the result matches a linear scan exactly.
        grid.collect_all(candidates);
        cap = start;
        res = MoveResult::default();
        span = Span::around(&cap);
        resolve_axes(level, candidates, &mut cap, delta, &mut res, &mut span);
    }

    if !vec3_finite(cap.feet) {
        // A huge finite delta can overflow the position sum inside the sweep.
        // Keep the last good pose (the capsule is only written at the end)
        // instead of storing ∞/NaN; callers treat this like a blocked move.
        return MoveResult::default();
    }

    // Short probe used to report "standing on something". Bounded below and
    // above: a floor metres below an airborne capsule is not ground contact.
    if !res.grounded && delta.y <= 0.0 {
        res.grounded =
            ground_height_window(level, candidates, cap.feet, GROUNDED_PROBE, GROUNDED_PROBE)
                .is_some();
    }
    // Ground height used by Actor::integrate to stay on the floor. Bounded so
    // walking off a ledge does not teleport the actor down to the street.
    res.ground = ground_height_window(
        level,
        candidates,
        cap.feet + Vec3::new(0.0, 0.2, 0.0),
        SNAP_UP,
        SNAP_DOWN,
    );
    *capsule = cap;
    res
}

/// XZ positions the capsule visited while resolving, so the caller can tell
/// whether the broad-phase box covered the whole move.
#[derive(Clone, Copy)]
struct Span {
    min_x: f32,
    max_x: f32,
    min_z: f32,
    max_z: f32,
}

impl Span {
    fn around(capsule: &Capsule) -> Self {
        Self {
            min_x: capsule.feet.x,
            max_x: capsule.feet.x,
            min_z: capsule.feet.z,
            max_z: capsule.feet.z,
        }
    }

    fn observe(&mut self, capsule: &Capsule) {
        self.min_x = self.min_x.min(capsule.feet.x);
        self.max_x = self.max_x.max(capsule.feet.x);
        self.min_z = self.min_z.min(capsule.feet.z);
        self.max_z = self.max_z.max(capsule.feet.z);
    }

    fn covered_by(&self, radius: f32, box_xz: (f32, f32, f32, f32)) -> bool {
        let (min_x, max_x, min_z, max_z) = box_xz;
        self.min_x - radius >= min_x
            && self.max_x + radius <= max_x
            && self.min_z - radius >= min_z
            && self.max_z + radius <= max_z
    }
}

/// The historical Y → X → Z resolution, unchanged, over a candidate subset
/// (sorted by collider index so the order matches a full scan).
fn resolve_axes(
    level: &Level,
    candidates: &[u32],
    capsule: &mut Capsule,
    delta: Vec3,
    res: &mut MoveResult,
    span: &mut Span,
) {
    // --- Vertical ---
    // Floors carry the vertical support; walls are Solid so they block here too,
    // which is what stops a jump from passing through a ledge.
    let feet_before_y = capsule.feet.y;
    let head_before_y = feet_before_y + capsule.height;
    capsule.feet.y += delta.y;
    for &index in candidates {
        let c = &level.colliders[index as usize];
        if !c.tag.supports_stance() {
            continue;
        }
        if !overlaps_xz(capsule, c) {
            continue;
        }
        let (cmin, cmax) = (c.min(), c.max());
        let (cmin_y, cmax_y) = (capsule.feet.y, capsule.feet.y + capsule.height);
        if cmax_y <= cmin.y || cmin_y >= cmax.y {
            continue;
        }
        // A `Solid` is a wall as much as it is a floor: it may only carry or
        // stop the capsule when the capsule actually reached it this step
        // (crossed its face) or when the overlap is no deeper than one
        // climbable step. Without this, merely standing next to a tall wall
        // while falling teleported the capsule onto its top, and jumping
        // beside it yanked the capsule down to below its bottom. `Floor` and
        // `OpenDoor` keep the historical snap (see `ColliderTag`), the vault
        // doorway being the documented case.
        let solid = c.tag == ColliderTag::Solid;
        let reached_top = !solid
            || feet_before_y >= cmax.y - 1.0e-4
            || cmax.y - feet_before_y <= MAX_STEP;
        let reached_bottom = !solid
            || head_before_y <= cmin.y + 1.0e-4
            || cmax_y - cmin.y <= MAX_STEP;
        if delta.y <= 0.0 {
            // Landing on top
            if cmin_y < cmax.y && cmin_y > cmin.y && reached_top {
                capsule.feet.y = cmax.y;
                res.grounded = true;
            }
        } else {
            // Head bump
            if cmax_y > cmin.y && cmax_y < cmax.y + 0.5 && reached_bottom {
                capsule.feet.y = cmin.y - capsule.height;
                res.hit_ceiling = true;
            }
        }
    }

    // --- Heightfield (vertical) ---
    // Treat the terrain like the collider floors: land only when the capsule
    // reaches the surface this step (crossed it, or shallow penetration).
    // Deeply buried capsules are not teleported on top (an upper floor over a
    // street is not the ground), jumps are not snapped, and a head bump is
    // never undone.
    if !res.hit_ceiling && delta.y <= 0.0 {
        if let Some(h) = terrain_support(level, capsule.feet, 0.0, Vec3::ZERO) {
            let rise = h - capsule.feet.y;
            let crossed = feet_before_y >= h - 1.0e-4 && capsule.feet.y <= h;
            if crossed || (0.0..=MAX_STEP).contains(&rise) {
                capsule.feet.y = h;
                res.grounded = true;
            }
        }
    }
    let (before_x, before_z) = (capsule.feet.x, capsule.feet.z);

    // --- X ---
    capsule.feet.x += delta.x;
    span.observe(capsule);
    for &index in candidates {
        let c = &level.colliders[index as usize];
        if !c.tag.blocks_movement() {
            continue;
        }
        if !overlaps_yz(capsule, c) {
            continue;
        }
        let (cmin, cmax) = (c.min(), c.max());
        let r = capsule.radius;
        if capsule.feet.x + r > cmin.x && capsule.feet.x - r < cmax.x {
            // Push out along the nearest face
            let push_left = (capsule.feet.x + r) - cmin.x;
            let push_right = cmax.x - (capsule.feet.x - r);
            if push_left < push_right {
                capsule.feet.x = cmin.x - r;
            } else {
                capsule.feet.x = cmax.x + r;
            }
            res.hit_wall = true;
            span.observe(capsule);
        }
    }

    // --- Z ---
    capsule.feet.z += delta.z;
    span.observe(capsule);
    for &index in candidates {
        let c = &level.colliders[index as usize];
        if !c.tag.blocks_movement() {
            continue;
        }
        if !overlaps_xy(capsule, c) {
            continue;
        }
        let (cmin, cmax) = (c.min(), c.max());
        let r = capsule.radius;
        if capsule.feet.z + r > cmin.z && capsule.feet.z - r < cmax.z {
            let push_near = (capsule.feet.z + r) - cmin.z;
            let push_far = cmax.z - (capsule.feet.z - r);
            if push_near < push_far {
                capsule.feet.z = cmin.z - r;
            } else {
                capsule.feet.z = cmax.z + r;
            }
            res.hit_wall = true;
            span.observe(capsule);
        }
    }

    // --- Heightfield (horizontal support) ---
    // The X/Z passes moved within the plane, so the terrain under the capsule
    // may have changed since the vertical pass. Re-check the footprint (centre
    // plus leading edge): walk up shallow, walkable rises and block anything
    // steeper instead of embedding the capsule in the slope.
    if !res.hit_ceiling {
        if let Some(h) = terrain_support(level, capsule.feet, capsule.radius, delta) {
            if h > capsule.feet.y {
                let rise = h - capsule.feet.y;
                let normal = level
                    .ground_normal(capsule.feet.x, capsule.feet.z)
                    .unwrap_or(Vec3::UP);
                if rise <= MAX_STEP + 1.0e-4 && normal.y >= MIN_WALKABLE_NORMAL_Y {
                    capsule.feet.y = h;
                    if delta.y <= 0.0 {
                        res.grounded = true;
                    }
                } else if delta.x.abs() + delta.z.abs() > 1.0e-6 {
                    // Too steep: undo the horizontal move instead of embedding.
                    capsule.feet.x = before_x;
                    capsule.feet.z = before_z;
                    res.hit_wall = true;
                }
            }
        }
    }
}

/// Highest terrain under the capsule footprint: the centre plus the leading
/// edge in the direction of horizontal motion.
fn terrain_support(level: &Level, feet: Vec3, radius: f32, motion: Vec3) -> Option<f32> {
    let mut best = level.terrain_height(feet.x, feet.z);
    let horizontal = Vec3::new(motion.x, 0.0, motion.z);
    let len = horizontal.length();
    if radius > 0.0 && len > 1.0e-6 {
        let dir = horizontal / len;
        if let Some(h) = level.terrain_height(feet.x + dir.x * radius, feet.z + dir.z * radius) {
            best = Some(best.map_or(h, |b: f32| b.max(h)));
        }
    }
    best
}

fn overlaps_xz(cap: &Capsule, c: &BoxCollider) -> bool {
    let (cmin, cmax) = (c.min(), c.max());
    cap.feet.x + cap.radius > cmin.x
        && cap.feet.x - cap.radius < cmax.x
        && cap.feet.z + cap.radius > cmin.z
        && cap.feet.z - cap.radius < cmax.z
}

fn overlaps_yz(cap: &Capsule, c: &BoxCollider) -> bool {
    let (cmin, cmax) = (c.min(), c.max());
    cap.feet.y + cap.height > cmin.y
        && cap.feet.y < cmax.y
        && cap.feet.z + cap.radius > cmin.z
        && cap.feet.z - cap.radius < cmax.z
}

fn overlaps_xy(cap: &Capsule, c: &BoxCollider) -> bool {
    let (cmin, cmax) = (c.min(), c.max());
    cap.feet.y + cap.height > cmin.y
        && cap.feet.y < cmax.y
        && cap.feet.x + cap.radius > cmin.x
        && cap.feet.x - cap.radius < cmax.x
}

/// Highest walkable surface at or below `from.y + step`.
pub fn ground_below(level: &Level, from: Vec3, step: f32) -> Option<f32> {
    with_index(level, |grid, candidates| {
        grid.collect_point(from.x, from.z, candidates);
        ground_height(level, candidates, from, step)
    })
}

/// [`ground_below`] over an already-collected candidate set.
fn ground_height(level: &Level, candidates: &[u32], from: Vec3, step: f32) -> Option<f32> {
    ground_height_window(level, candidates, from, step, f32::INFINITY)
}

/// Highest surface in the vertical window `[from.y - drop, from.y + step]`.
///
/// The lower bound is what stops an airborne capsule from treating a distant
/// floor as ground contact; deep probes pass an unbounded `drop`.
fn ground_height_window(
    level: &Level,
    candidates: &[u32],
    from: Vec3,
    step: f32,
    drop: f32,
) -> Option<f32> {
    // A NaN query coordinate makes every containment comparison false, so the
    // loop below would treat any candidate as lying under the probe.
    if from.x.is_nan() || from.z.is_nan() {
        return None;
    }
    let lowest = from.y - drop;
    let mut best: Option<f32> = None;
    for &index in candidates {
        let c = &level.colliders[index as usize];
        if !c.tag.supports_stance() {
            continue;
        }
        let (cmin, cmax) = (c.min(), c.max());
        // NaN geometry (hostile or unvalidated authoring data) also passes the
        // containment comparisons vacuously; it is not a surface.
        if cmin.x.is_nan() || cmax.x.is_nan() || cmin.z.is_nan() || cmax.z.is_nan() || cmax.y.is_nan()
        {
            continue;
        }
        if from.x < cmin.x || from.x > cmax.x || from.z < cmin.z || from.z > cmax.z {
            continue;
        }
        if cmax.y <= from.y + step && cmax.y >= lowest {
            best = Some(best.map_or(cmax.y, |b: f32| b.max(cmax.y)));
        }
    }
    // The heightfield carries ground where no collider does (slopes, terrain
    // outside the collider set); it never hides a higher collider floor.
    if let Some(h) = level.terrain_height(from.x, from.z) {
        if h <= from.y + step && h >= lowest {
            best = Some(best.map_or(h, |b: f32| b.max(h)));
        }
    }
    best
}

// ---------------------------------------------------------------------------
// Raycasts
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug)]
pub struct RayHit {
    pub t: f32,
    pub point: Vec3,
    pub normal: Vec3,
}

/// Slab test against every solid/floor collider, plus the terrain surface.
///
/// `dir` need not be unit length: it is normalized once here so the returned
/// `t` (and `max_dist`) are world-space distances for both halves of the query.
pub fn raycast_level(level: &Level, origin: Vec3, dir: Vec3, max_dist: f32) -> Option<RayHit> {
    // A negative or NaN range is not a query: without this the slab test can
    // still report a t=0 hit for an origin inside a collider (the terrain half
    // already rejects negative ranges). Non-finite origins are rejected for
    // the same reason: NaN comparisons in the slab test silently drop an axis.
    if max_dist.is_nan()
        || max_dist < 0.0
        || !origin.x.is_finite()
        || !origin.y.is_finite()
        || !origin.z.is_finite()
    {
        return None;
    }
    if !dir.x.is_finite() || !dir.y.is_finite() || !dir.z.is_finite() || dir == Vec3::ZERO {
        return None;
    }
    // Preserve already-normalized inputs. Scale before division for very
    // small directions and those whose true length exceeds f32::MAX.
    let len = dir.length();
    let dir = if !len.is_normal() {
        dir.normalize()
    } else if (len - 1.0).abs() > f32::EPSILON {
        dir / len
    } else {
        dir
    };
    with_index(level, |grid, candidates| {
        grid.collect_ray(origin, dir, max_dist, candidates);
        let mut best = raycast_candidates(level, candidates, origin, dir, max_dist);
        if let Some(terrain) = &level.terrain {
            let bounds = (level.bounds_min, level.bounds_max);
            if let Some(hit) = raycast_terrain(terrain, bounds, origin, dir, max_dist) {
                if best.is_none_or(|b| hit.t < b.t) {
                    best = Some(hit);
                }
            }
        }
        best
    })
}

/// Exact triangle traversal of the terrain grid.
///
/// This matches the triangle surface used by [`Heightfield`] while avoiding
/// [`Heightfield::raycast`]'s per-ray full-field bounds scan, and it never
/// treats "origin below the surface" as a hit: only forward triangle
/// intersections count (a horizontal ray under a deck is not blocked by it,
/// exactly like the `ow_physics` oracle). The walk is clipped to
/// [`terrain_query_rect`] -- the heightfield footprint *and* the level bounds,
/// which is exactly where [`Level::terrain_height`] answers -- and bounded by
/// the cell count, so huge `max_dist` values cannot stall it.
fn raycast_terrain(
    terrain: &GroundField,
    bounds: (Vec3, Vec3),
    origin: Vec3,
    dir: Vec3,
    max_dist: f32,
) -> Option<RayHit> {
    if max_dist < 0.0
        || !origin.x.is_finite()
        || !origin.y.is_finite()
        || !origin.z.is_finite()
    {
        return None;
    }
    let field = terrain.heightfield();
    // `Heightfield`'s fields are public, so `GroundField` can wrap a grid that
    // never passed `Heightfield::new`'s validation. Reject shapes the DDA
    // cannot index safely instead of underflowing `resolution - 2`, inverting
    // the `i64` clamp range or walking an unbacked sample buffer.
    let samples = field.resolution.checked_mul(field.resolution)?;
    if field.resolution < 2
        || !field.cell_size.is_finite()
        || field.cell_size <= 0.0
        || field.heights.len() < samples
    {
        return None;
    }
    let (t_enter, t_exit) = terrain_query_rect(field, bounds, origin, dir)?;
    let max_t = max_dist.min(t_exit);
    if t_enter > max_t {
        return None;
    }

    let last_cell = field.resolution - 2;
    let last_cell_i64 = i64::try_from(last_cell).ok()?;
    let inv_cell = 1.0 / field.cell_size;
    let start = origin + dir * t_enter.max(0.0);
    let mut ix = (((start.x - field.origin.x) * inv_cell).floor() as i64)
        .clamp(0, last_cell_i64);
    let mut iz = (((start.z - field.origin.z) * inv_cell).floor() as i64)
        .clamp(0, last_cell_i64);

    let step_x: i64 = if dir.x > 0.0 {
        1
    } else if dir.x < 0.0 {
        -1
    } else {
        0
    };
    let step_z: i64 = if dir.z > 0.0 {
        1
    } else if dir.z < 0.0 {
        -1
    } else {
        0
    };
    let boundary_x =
        field.origin.x + (ix + if step_x > 0 { 1 } else { 0 }) as f32 * field.cell_size;
    let boundary_z =
        field.origin.z + (iz + if step_z > 0 { 1 } else { 0 }) as f32 * field.cell_size;
    let mut t_max_x = if step_x != 0 {
        (boundary_x - origin.x) / dir.x
    } else {
        f32::INFINITY
    };
    let mut t_max_z = if step_z != 0 {
        (boundary_z - origin.z) / dir.z
    } else {
        f32::INFINITY
    };
    let t_delta_x = if step_x != 0 {
        (field.cell_size / dir.x).abs()
    } else {
        f32::INFINITY
    };
    let t_delta_z = if step_z != 0 {
        (field.cell_size / dir.z).abs()
    } else {
        f32::INFINITY
    };

    let mut best: Option<RayHit> = None;
    let mut guard = 0usize;
    loop {
        if terrain.cell_covered(ix as usize, iz as usize) {
            if let Some(hit) =
                raycast_terrain_cell(field, origin, dir, ix as usize, iz as usize, max_t)
            {
                if best.is_none_or(|b| hit.t < b.t) {
                    best = Some(hit);
                }
            }
        }
        let t_next = t_max_x.min(t_max_z);
        if !t_next.is_finite() || t_next > max_t {
            break;
        }
        if best.is_some_and(|b| b.t <= t_next) {
            break;
        }
        if t_max_x < t_max_z {
            ix += step_x;
            if ix < 0 || ix > last_cell_i64 {
                break;
            }
            t_max_x += t_delta_x;
        } else {
            iz += step_z;
            if iz < 0 || iz > last_cell_i64 {
                break;
            }
            t_max_z += t_delta_z;
        }
        guard += 1;
        if guard > field.resolution.saturating_mul(2).saturating_add(4) {
            break;
        }
    }
    best
}

/// Rectangle where the terrain answers queries, and the ray clip against it:
/// the parameter range `[enter, exit]` inside the rectangle (`enter` may be
/// negative when the origin is already inside), or `None` when the ray misses.
///
/// The rectangle is the heightfield footprint **clipped to the level bounds**,
/// because [`Level::terrain_height`] and [`Level::ground_normal`] refuse
/// anything outside the bounds. The footprint alone is not that rectangle: the
/// field is square (it is sized from the larger bounds span, so it overshoots
/// the shorter axis). Coverage normally keeps the overshoot empty, but the
/// bounds and the geometry that paints coverage are written in different places
/// (a hand-authored literal versus `Level`'s own colliders), so any drift
/// between them made a terrain ray report ground in the band where the matching
/// point query reports "no ground". There is deliberately one rule for both
/// halves, whichever way the bounds were produced:
///
/// - [`Level::procedural`] widens a literal envelope with
///   [`Level::fit_bounds_to_geometry`], so the rectangle follows the geometry;
/// - [`crate::level_data::load_from_json`] fits the bounds to the manifest
///   geometry by default, but a manifest may declare an explicit
///   `bounds { min, max }` envelope, which the loader validates (finite,
///   ordered, containing the geometry) and then honours exactly as written --
///   margins included, never unioned with the geometry.
///
/// A declared-envelope level can therefore have a rectangle that follows the
/// declaration exactly (margins included) rather than the square footprint's
/// overshoot, and clipping here is what keeps the ray and the point query
/// answering over exactly the same region in every case.
fn terrain_query_rect(
    field: &Heightfield,
    bounds: (Vec3, Vec3),
    origin: Vec3,
    dir: Vec3,
) -> Option<(f32, f32)> {
    let extent = field.extent();
    let mut t0 = f32::NEG_INFINITY;
    let mut t1 = f32::INFINITY;
    for (o, d, lo, hi) in [
        (
            origin.x,
            dir.x,
            field.origin.x.max(bounds.0.x),
            (field.origin.x + extent).min(bounds.1.x),
        ),
        (
            origin.z,
            dir.z,
            field.origin.z.max(bounds.0.z),
            (field.origin.z + extent).min(bounds.1.z),
        ),
    ] {
        // An empty rectangle (bounds that miss the field entirely) is a miss.
        // The explicit NaN tests keep the range comparison total, so hostile
        // bounds cannot turn the clip into an unbounded march.
        if lo.is_nan() || hi.is_nan() || lo > hi {
            return None;
        }
        if d.abs() < 1.0e-9 {
            if o < lo || o > hi {
                return None;
            }
        } else {
            let inv = 1.0 / d;
            let mut ta = (lo - o) * inv;
            let mut tb = (hi - o) * inv;
            if ta > tb {
                std::mem::swap(&mut ta, &mut tb);
            }
            t0 = t0.max(ta);
            t1 = t1.min(tb);
            if t0 > t1 {
                return None;
            }
        }
    }
    Some((t0, t1))
}

/// Ray against the two triangles of one heightfield cell.
fn raycast_terrain_cell(
    field: &Heightfield,
    origin: Vec3,
    dir: Vec3,
    ix: usize,
    iz: usize,
    max_t: f32,
) -> Option<RayHit> {
    let x0 = field.origin.x + ix as f32 * field.cell_size;
    let z0 = field.origin.z + iz as f32 * field.cell_size;
    let x1 = x0 + field.cell_size;
    let z1 = z0 + field.cell_size;
    let p00 = Vec3::new(x0, field.sample(ix, iz), z0);
    let p10 = Vec3::new(x1, field.sample(ix + 1, iz), z0);
    let p01 = Vec3::new(x0, field.sample(ix, iz + 1), z1);
    let p11 = Vec3::new(x1, field.sample(ix + 1, iz + 1), z1);

    let mut best: Option<(f32, Vec3)> = None;
    for (a, b, c) in [(p00, p01, p10), (p10, p01, p11)] {
        if let Some(hit) = ray_triangle(origin, dir, a, b, c, max_t) {
            if best.is_none_or(|(t, _)| hit.0 < t) {
                best = Some(hit);
            }
        }
    }
    best.map(|(t, normal)| RayHit {
        t,
        point: origin + dir * t,
        normal,
    })
}

/// True when every component is finite (not NaN and not ±∞).
fn vec3_finite(v: Vec3) -> bool {
    v.x.is_finite() && v.y.is_finite() && v.z.is_finite()
}

/// Cross product whose magnitude stays representable whenever the geometric
/// result is non-zero: each operand is divided by its largest component
/// first. A plain `a.cross(b)` underflows to the zero vector for edges below
/// ~1e-19 m, which would hand back a zero surface normal for a valid hit.
fn scale_free_cross(a: Vec3, b: Vec3) -> Vec3 {
    let sa = a.x.abs().max(a.y.abs()).max(a.z.abs());
    let sb = b.x.abs().max(b.y.abs()).max(b.z.abs());
    if sa == 0.0 || sb == 0.0 || !sa.is_finite() || !sb.is_finite() {
        return Vec3::ZERO;
    }
    (a / sa).cross(b / sb)
}

/// Möller–Trumbore ray/triangle intersection with the normal oriented against
/// the ray (the same semantics as the heightfield raycast in `ow_physics`).
fn ray_triangle(
    origin: Vec3,
    dir: Vec3,
    a: Vec3,
    b: Vec3,
    c: Vec3,
    max_t: f32,
) -> Option<(f32, Vec3)> {
    const EPS: f32 = 1.0e-5;
    let edge1 = b - a;
    let edge2 = c - a;
    let pvec = dir.cross(edge2);
    let det = edge1.dot(&pvec);
    // Scale-relative epsilon: an absolute one rejects tiny cells entirely.
    // Evaluated in f64 because the f32 product underflows to zero for
    // sub-metre cells (a 1e-20 m triangle has |det| ~ 1e-40), which would
    // silently accept degenerate triangles instead of rejecting them.
    let det_epsilon = 1.0e-12 * edge1.length() as f64 * edge2.length() as f64;
    if (det as f64).abs() <= det_epsilon {
        return None;
    }
    // The reciprocal of a tiny determinant overflows f32 (1/1e-40 > f32::MAX)
    // even though every quotient below is representable, so a valid hit on a
    // tiny cell was lost. Divide in f64 and narrow the results back to f32.
    let inv_det = 1.0f64 / det as f64;
    let tvec = origin - a;
    let u = (tvec.dot(&pvec) as f64 * inv_det) as f32;
    if !(-EPS..=1.0 + EPS).contains(&u) {
        return None;
    }
    let qvec = tvec.cross(edge1);
    let v = (dir.dot(&qvec) as f64 * inv_det) as f32;
    if v < -EPS || u + v > 1.0 + EPS {
        return None;
    }
    let t = (edge2.dot(&qvec) as f64 * inv_det) as f32;
    if t < 0.0 || t > max_t {
        return None;
    }
    let mut normal = scale_free_cross(edge1, edge2).normalize();
    if normal.dot(&dir) > 0.0 {
        normal = -normal;
    }
    Some((t, normal))
}

/// [`raycast_level`] over an already-collected candidate set. Candidates are
/// sorted by collider index, so ties resolve exactly like a full scan.
fn raycast_candidates(
    level: &Level,
    candidates: &[u32],
    origin: Vec3,
    dir: Vec3,
    max_dist: f32,
) -> Option<RayHit> {
    // One reciprocal for the whole level instead of one per collider.
    let inv = reciprocal(dir);
    let mut best: Option<RayHit> = None;
    for &index in candidates {
        let c = &level.colliders[index as usize];
        // Sight and fire agree with walkability: walls and closed doors stop a
        // ray; floors do not (design choice — ground is not cover) and neither do
        // opened doors (the script retags `Door -> OpenDoor`, and a doorway has to
        // stay passable). This filter is what makes a closed vault opaque; before
        // wave 18 this loop had no tag filter at all and every collider stopped a
        // ray.
        if !c.tag.blocks_rays() {
            continue;
        }
        let (cmin, cmax) = (c.min(), c.max());
        if let Some((t, n)) = ray_aabb_inv(origin, dir, inv, cmin, cmax, max_dist) {
            if best.is_none_or(|b| t < b.t) {
                best = Some(RayHit {
                    t,
                    point: origin + dir * t,
                    normal: n,
                });
            }
        }
    }
    best
}

fn reciprocal(dir: Vec3) -> Vec3 {
    Vec3::new(
        if dir.x.abs() > 1e-8 { 1.0 / dir.x } else { f32::INFINITY },
        if dir.y.abs() > 1e-8 { 1.0 / dir.y } else { f32::INFINITY },
        if dir.z.abs() > 1e-8 { 1.0 / dir.z } else { f32::INFINITY },
    )
}

/// Standard slab intersection. Returns `(t, face_normal)`.
///
/// Non-finite origins/directions and a NaN range are not a query: the slab
/// test's `min`/`max` chain silently drops a NaN axis, which could otherwise
/// fabricate a `t = 0` hit with a meaningless normal.
pub fn ray_aabb(origin: Vec3, dir: Vec3, bmin: Vec3, bmax: Vec3, max_dist: f32) -> Option<(f32, Vec3)> {
    if !vec3_finite(origin) || !vec3_finite(dir) || max_dist.is_nan() || max_dist < 0.0 {
        return None;
    }
    ray_aabb_inv(origin, dir, reciprocal(dir), bmin, bmax, max_dist)
}

fn ray_aabb_inv(
    origin: Vec3,
    dir: Vec3,
    inv: Vec3,
    bmin: Vec3,
    bmax: Vec3,
    max_dist: f32,
) -> Option<(f32, Vec3)> {
    // The slab test drops a NaN axis from its min/max chain, which would turn a
    // malformed box into a phantom hit; a NaN bound is never a real box.
    if bmin.x.is_nan()
        || bmin.y.is_nan()
        || bmin.z.is_nan()
        || bmax.x.is_nan()
        || bmax.y.is_nan()
        || bmax.z.is_nan()
    {
        return None;
    }
    let t0 = Vec3::new(
        (bmin.x - origin.x) * inv.x,
        (bmin.y - origin.y) * inv.y,
        (bmin.z - origin.z) * inv.z,
    );
    let t1 = Vec3::new(
        (bmax.x - origin.x) * inv.x,
        (bmax.y - origin.y) * inv.y,
        (bmax.z - origin.z) * inv.z,
    );

    let tmin = Vec3::new(t0.x.min(t1.x), t0.y.min(t1.y), t0.z.min(t1.z));
    let tmax = Vec3::new(t0.x.max(t1.x), t0.y.max(t1.y), t0.z.max(t1.z));

    let t_enter = tmin.x.max(tmin.y).max(tmin.z);
    let t_exit = tmax.x.min(tmax.y).min(tmax.z);

    if t_exit < 0.0 || t_enter > t_exit || t_enter > max_dist {
        return None;
    }
    let t = t_enter.max(0.0);

    // Pick the axis that produced t_enter.
    let n = if t_enter == tmin.x {
        Vec3::new(-dir.x.signum(), 0.0, 0.0)
    } else if t_enter == tmin.y {
        Vec3::new(0.0, -dir.y.signum(), 0.0)
    } else {
        Vec3::new(0.0, 0.0, -dir.z.signum())
    };
    Some((t, n))
}

/// Ray vs vertical capsule. Returns the distance to the first hit.
pub fn ray_capsule(origin: Vec3, dir: Vec3, feet: Vec3, radius: f32, height: f32, max_dist: f32) -> Option<f32> {
    // Segment from feet+radius to feet+height-radius, then a cylinder test.
    let a = feet + Vec3::new(0.0, radius, 0.0);
    let b = feet + Vec3::new(0.0, (height - radius).max(radius), 0.0);
    let ab = b - a;
    let ao = origin - a;

    let ab_dot = ab.dot(&ab).max(1e-6);
    let ab_d = ab.dot(&dir);
    let ab_ao = ab.dot(&ao);

    // Solve |ao + t*dir - s*ab|^2 = r^2 for the infinite cylinder.
    let oc = ao - ab * (ab_ao / ab_dot);
    let d = dir - ab * (ab_d / ab_dot);
    let a_q = d.dot(&d);
    let b_q = 2.0 * oc.dot(&d);
    let c_q = oc.dot(&oc) - radius * radius;

    let mut best: Option<f32> = None;
    if a_q.abs() > 1e-8 {
        let disc = b_q * b_q - 4.0 * a_q * c_q;
        if disc >= 0.0 {
            let sq = disc.sqrt();
            let t0 = (-b_q - sq) / (2.0 * a_q);
            let t1 = (-b_q + sq) / (2.0 * a_q);
            for t in [t0, t1] {
                if t < 0.0 || t > max_dist {
                    continue;
                }
                let p = origin + dir * t;
                let s = (p - a).dot(&ab) / ab_dot;
                if (0.0..=1.0).contains(&s) {
                    best = Some(best.map_or(t, |bt: f32| bt.min(t)));
                    break;
                }
            }
        }
    }

    // Spherical caps. The quadratic is solved in general form so scaled
    // directions stay in parameter units, and both roots are considered: when
    // the origin is already inside a cap the near root is negative and the
    // exit is the far one.
    let dir_dot = dir.dot(&dir);
    if dir_dot > 1.0e-12 {
        for center in [a, b] {
            let oc = origin - center;
            let bq = oc.dot(&dir);
            let cq = oc.dot(&oc) - radius * radius;
            let disc = bq * bq - dir_dot * cq;
            if disc < 0.0 {
                continue;
            }
            let sq = disc.sqrt();
            for t in [(-bq - sq) / dir_dot, (-bq + sq) / dir_dot] {
                if t >= 0.0 && t <= max_dist {
                    best = Some(best.map_or(t, |bt: f32| bt.min(t)));
                    break;
                }
            }
        }
    }

    best
}

/// True when `point` is inside any visible solid collider or below the terrain.
///
/// Visibility follows the resident set: a collider in an unloaded sector does
/// not answer here either (terrain is not sectorized and always answers).
pub fn point_in_solid(level: &Level, point: Vec3) -> bool {
    level
        .colliders
        .iter()
        .enumerate()
        .any(|(index, c)| {
            collider_visible(index) && c.tag == ColliderTag::Solid && c.contains(point, 0.0)
        })
        || level
            .terrain_height(point.x, point.z)
            .is_some_and(|h| point.y < h)
}

/// Pushes a point out of the nearest visible solid (or up out of the terrain).
/// Used for actor spawns.
pub fn resolve_spawn(level: &Level, mut p: Vec3) -> Vec3 {
    for _ in 0..4 {
        let mut moved = false;
        for (index, c) in level.colliders.iter().enumerate() {
            if !collider_visible(index) || c.tag != ColliderTag::Solid {
                continue;
            }
            if !c.contains(p, 0.3) {
                continue;
            }
            let (cmin, cmax) = (c.min(), c.max());
            // Move along the axis with the smallest penetration.
            let dx_min = (p.x - cmin.x).abs();
            let dx_max = (cmax.x - p.x).abs();
            let dz_min = (p.z - cmin.z).abs();
            let dz_max = (cmax.z - p.z).abs();
            let m = dx_min.min(dx_max).min(dz_min).min(dz_max);
            if m == dx_min {
                p.x = cmin.x - 0.35;
            } else if m == dx_max {
                p.x = cmax.x + 0.35;
            } else if m == dz_min {
                p.z = cmin.z - 0.35;
            } else {
                p.z = cmax.z + 0.35;
            }
            moved = true;
        }
        // Lift inside the loop so a lift that lands in a solid is pushed out
        // again on the next iteration.
        if let Some(h) = level.terrain_height(p.x, p.z) {
            if p.y < h {
                p.y = h;
                moved = true;
            }
        }
        if !moved {
            break;
        }
    }
    p
}

/// Simple 2D distance helper used by trigger volumes.
///
/// Computed in `f64` (like [`Vec3::length`]) so coordinate differences near
/// `f32::MAX` do not square to infinity: the naive f32 sum overflowed for any
/// pair more than ~1.8e19 apart and returned `∞` for a finite distance.
pub fn dist_xz(a: Vec3, b: Vec3) -> f32 {
    let dx = a.x as f64 - b.x as f64;
    let dz = a.z as f64 - b.z as f64;
    dx.hypot(dz) as f32
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::level::{GroundField, LevelSource};
    use crate::weapons::Rng;

    // -- helpers ------------------------------------------------------------

    fn test_level(colliders: Vec<BoxCollider>) -> Level {
        Level {
            source: LevelSource::Procedural,
            batches: Vec::new(),
            colliders,
            markers: Vec::new(),
            camera_paths: Vec::new(),
            getaway_path: Vec::new(),
            enemy_path: Vec::new(),
            companion_route: Vec::new(),
            bounds_min: Vec3::new(-200.0, -20.0, -200.0),
            bounds_max: Vec3::new(200.0, 40.0, 200.0),
            terrain: None,
            terrain_revision: 0,
        }
    }

    fn random_collider(rng: &mut Rng, spread: f32) -> BoxCollider {
        let center = Vec3::new(
            rng.range(-spread, spread),
            rng.range(-1.0, 4.0),
            rng.range(-spread, spread),
        );
        let half = Vec3::new(
            rng.range(0.2, 3.0),
            rng.range(0.2, 3.0),
            rng.range(0.2, 3.0),
        );
        let tag = match rng.next_u32() % 4 {
            0 => ColliderTag::Solid,
            1 => ColliderTag::Floor,
            2 => ColliderTag::Door,
            _ => ColliderTag::OpenDoor,
        };
        BoxCollider {
            center,
            half,
            tag,
            id: (rng.next_u32() % 3) as u8,
        }
    }

    fn random_scene(rng: &mut Rng, count: usize, spread: f32) -> Level {
        test_level((0..count).map(|_| random_collider(rng, spread)).collect())
    }

    /// The pre-spatial-index `move_capsule`, verbatim, as the behavioural
    /// oracle for the merged implementation.
    fn move_capsule_reference(level: &Level, capsule: &mut Capsule, delta: Vec3) -> MoveResult {
        let mut res = MoveResult::default();

        let feet_before_y = capsule.feet.y;
        let head_before_y = feet_before_y + capsule.height;
        capsule.feet.y += delta.y;
        // The reference restates the stance rule on purpose (the pre-fix capsule
        // code and ground_below were the two places it was stated): if the
        // predicate and this copy ever disagree, these pins fail.
        for c in level
            .colliders
            .iter()
            .filter(|c| matches!(c.tag, ColliderTag::Solid | ColliderTag::Floor | ColliderTag::OpenDoor))
        {
            if !overlaps_xz(capsule, c) {
                continue;
            }
            let (cmin, cmax) = (c.min(), c.max());
            let (cmin_y, cmax_y) = (capsule.feet.y, capsule.feet.y + capsule.height);
            if cmax_y <= cmin.y || cmin_y >= cmax.y {
                continue;
            }
            // Same Solid reach rule as the implementation: a wall is only
            // support/ceiling when it was reached this step.
            let solid = c.tag == ColliderTag::Solid;
            let reached_top = !solid
                || feet_before_y >= cmax.y - 1.0e-4
                || cmax.y - feet_before_y <= MAX_STEP;
            let reached_bottom = !solid
                || head_before_y <= cmin.y + 1.0e-4
                || cmax_y - cmin.y <= MAX_STEP;
            if delta.y <= 0.0 {
                if cmin_y < cmax.y && cmin_y > cmin.y && reached_top {
                    capsule.feet.y = cmax.y;
                    res.grounded = true;
                }
            } else if cmax_y > cmin.y && cmax_y < cmax.y + 0.5 && reached_bottom {
                capsule.feet.y = cmin.y - capsule.height;
                res.hit_ceiling = true;
            }
        }

        capsule.feet.x += delta.x;
        for c in level.colliders.iter().filter(|c| c.tag == ColliderTag::Solid) {
            if !overlaps_yz(capsule, c) {
                continue;
            }
            let (cmin, cmax) = (c.min(), c.max());
            let r = capsule.radius;
            if capsule.feet.x + r > cmin.x && capsule.feet.x - r < cmax.x {
                let push_left = (capsule.feet.x + r) - cmin.x;
                let push_right = cmax.x - (capsule.feet.x - r);
                if push_left < push_right {
                    capsule.feet.x = cmin.x - r;
                } else {
                    capsule.feet.x = cmax.x + r;
                }
                res.hit_wall = true;
            }
        }

        capsule.feet.z += delta.z;
        for c in level.colliders.iter().filter(|c| c.tag == ColliderTag::Solid) {
            if !overlaps_xy(capsule, c) {
                continue;
            }
            let (cmin, cmax) = (c.min(), c.max());
            let r = capsule.radius;
            if capsule.feet.z + r > cmin.z && capsule.feet.z - r < cmax.z {
                let push_near = (capsule.feet.z + r) - cmin.z;
                let push_far = cmax.z - (capsule.feet.z - r);
                if push_near < push_far {
                    capsule.feet.z = cmin.z - r;
                } else {
                    capsule.feet.z = cmax.z + r;
                }
                res.hit_wall = true;
            }
        }

        if !res.grounded && delta.y <= 0.0 {
            res.grounded =
                ground_height_window_reference(level, capsule.feet, 0.08, 0.08).is_some();
        }
        res
    }

    /// Windowed oracle matching the bounded grounded/ground probes.
    fn ground_height_window_reference(
        level: &Level,
        from: Vec3,
        step: f32,
        drop: f32,
    ) -> Option<f32> {
        let lowest = from.y - drop;
        ground_below_reference(level, from, step).filter(|h| *h >= lowest)
    }

    fn ground_below_reference(level: &Level, from: Vec3, step: f32) -> Option<f32> {
        let mut best: Option<f32> = None;
        // The reference restates the stance rule on purpose (the pre-fix capsule
        // code and ground_below were the two places it was stated): if the
        // predicate and this copy ever disagree, these pins fail.
        for c in level
            .colliders
            .iter()
            .filter(|c| matches!(c.tag, ColliderTag::Solid | ColliderTag::Floor | ColliderTag::OpenDoor))
        {
            let (cmin, cmax) = (c.min(), c.max());
            if from.x < cmin.x || from.x > cmax.x || from.z < cmin.z || from.z > cmax.z {
                continue;
            }
            if cmax.y <= from.y + step {
                best = Some(best.map_or(cmax.y, |b: f32| b.max(cmax.y)));
            }
        }
        best
    }

    fn raycast_level_reference(level: &Level, origin: Vec3, dir: Vec3, max_dist: f32) -> Option<RayHit> {
        let mut best: Option<RayHit> = None;
        for c in &level.colliders {
            // The tag rule is restated here on purpose rather than calling
            // `ColliderTag::blocks_rays`: if the predicate drifts, this
            // reference has to disagree with it.
            if !matches!(c.tag, ColliderTag::Solid | ColliderTag::Door) {
                continue;
            }
            let (cmin, cmax) = (c.min(), c.max());
            if let Some((t, n)) = ray_aabb(origin, dir, cmin, cmax, max_dist) {
                if best.is_none_or(|b: RayHit| t < b.t) {
                    best = Some(RayHit {
                        t,
                        point: origin + dir * t,
                        normal: n,
                    });
                }
            }
        }
        best
    }

    // -- grid ---------------------------------------------------------------

    #[test]
    fn grid_query_matches_brute_force() {
        let mut rng = Rng::new(0x5EED_1234);
        for _scene in 0..10 {
            let level = random_scene(&mut rng, 48, 30.0);
            let grid = ColliderGrid::build(&level, collider_fingerprint(&level));
            assert!(!grid.is_empty());
            for _ in 0..30 {
                let x = rng.range(grid.min_x, grid.min_x + grid.nx as f32 * GRID_CELL);
                let z = rng.range(grid.min_z, grid.min_z + grid.nz as f32 * GRID_CELL);
                let w = rng.range(0.0, 12.0);
                let d = rng.range(0.0, 12.0);
                let mut got = Vec::new();
                grid.collect_box(x, x + w, z, z + d, &mut got);

                // Brute force over cell spans: a collider is a candidate when
                // its padded extent shares a cell with the query box.
                let qx = cell_span(x, x + w, grid.min_x, grid.nx);
                let qz = cell_span(z, z + d, grid.min_z, grid.nz);
                let mut want: Vec<u32> = level
                    .colliders
                    .iter()
                    .enumerate()
                    .filter(|(_, c)| {
                        let (cmin, cmax) = (c.min(), c.max());
                        let cx = cell_span(cmin.x - GRID_PAD, cmax.x + GRID_PAD, grid.min_x, grid.nx);
                        let cz = cell_span(cmin.z - GRID_PAD, cmax.z + GRID_PAD, grid.min_z, grid.nz);
                        cx.0 <= qx.1 && cx.1 >= qx.0 && cz.0 <= qz.1 && cz.1 >= qz.0
                    })
                    .map(|(i, _)| i as u32)
                    .collect();
                want.sort_unstable();
                assert_eq!(got, want, "grid query disagreed with brute force");
            }
        }
    }

    #[test]
    fn grid_returns_every_overlapping_collider() {
        let mut rng = Rng::new(0xC0FF_EE42);
        for _scene in 0..10 {
            let level = random_scene(&mut rng, 40, 25.0);
            let grid = ColliderGrid::build(&level, collider_fingerprint(&level));
            for _ in 0..30 {
                let x = rng.range(-28.0, 20.0);
                let z = rng.range(-28.0, 20.0);
                let w = rng.range(0.1, 8.0);
                let d = rng.range(0.1, 8.0);
                let mut got = Vec::new();
                grid.collect_box(x, x + w, z, z + d, &mut got);
                for (i, c) in level.colliders.iter().enumerate() {
                    let (cmin, cmax) = (c.min(), c.max());
                    let overlaps = cmin.x <= x + w && cmax.x >= x && cmin.z <= z + d && cmax.z >= z;
                    if overlaps {
                        assert!(
                            got.contains(&(i as u32)),
                            "collider {i} overlaps the query but was not returned"
                        );
                    }
                }
                // Every candidate must at least be near the query box.
                for &i in &got {
                    let (cmin, cmax) = (level.colliders[i as usize].min(), level.colliders[i as usize].max());
                    assert!(cmin.x <= x + w + GRID_CELL + GRID_PAD && cmax.x >= x - GRID_CELL - GRID_PAD);
                    assert!(cmin.z <= z + d + GRID_CELL + GRID_PAD && cmax.z >= z - GRID_CELL - GRID_PAD);
                }
            }
        }
    }

    #[test]
    fn empty_level_falls_back_to_linear_scan() {
        let level = test_level(Vec::new());
        assert!(ground_below(&level, Vec3::ZERO, 1.0).is_none());
        assert!(raycast_level(&level, Vec3::ZERO, Vec3::UP, 10.0).is_none());
        let mut cap = Capsule::new(Vec3::ZERO, 0.35, 1.8);
        let res = move_capsule(&level, &mut cap, Vec3::new(0.1, -0.1, 0.1));
        assert!(!res.grounded);
        assert!(res.ground.is_none());
    }

    #[test]
    fn cached_index_tracks_collider_changes() {
        let mut level = test_level(vec![BoxCollider::solid(
            Vec3::new(0.0, 1.0, 0.0),
            Vec3::new(1.0, 1.0, 1.0),
        )]);
        // Prime the cache.
        assert!(ground_below(&level, Vec3::new(0.0, 5.0, 0.0), 10.0).is_some());

        // In-place geometry changes are detected by the fingerprint.
        level.colliders[0].center.x = 100.0;
        assert!(ground_below(&level, Vec3::new(0.0, 5.0, 0.0), 10.0).is_none());
        assert!(ground_below(&level, Vec3::new(100.0, 5.0, 0.0), 10.0).is_some());

        // Tag flips (the vault-door mutation) are picked up too.
        level.colliders[0].tag = ColliderTag::Door;
        assert!(ground_below(&level, Vec3::new(100.0, 5.0, 0.0), 10.0).is_none());

        // Count changes.
        level.colliders.push(BoxCollider::floor(
            Vec3::new(0.0, 0.0, 0.0),
            Vec3::new(2.0, 0.5, 2.0),
        ));
        assert!(ground_below(&level, Vec3::new(0.0, 5.0, 0.0), 10.0).is_some());

        // Explicit invalidation keeps working.
        invalidate_collision_index();
        assert!(ground_below(&level, Vec3::new(0.0, 5.0, 0.0), 10.0).is_some());
    }

    /// A collider coordinate near `f32::MAX` must not overflow the grid sizing.
    ///
    /// `(span / GRID_CELL).ceil() as usize + 1` saturated the cast for a span
    /// that overflows f32 to infinity, and the `+ 1` then panicked in debug
    /// (release wrapped it, leaving the grid empty or wrong). The span is now
    /// computed in f64 and capped, and the extent is clamped to the world
    /// bounds: a box outside the bounds is filed under the edge cells, never
    /// dropped, so it still answers at its own coordinate while it changes
    /// nothing for the normal colliders and never grows the index past its
    /// memory budget.
    #[test]
    fn hostile_collider_extents_are_clamped_and_bounded() {
        let normal = vec![
            BoxCollider::floor(Vec3::new(0.0, 0.0, 0.0), Vec3::new(2.0, 0.5, 2.0)),
            BoxCollider::solid(Vec3::new(5.0, 1.0, 0.0), Vec3::new(0.5, 1.0, 2.0)),
        ];
        let base = test_level(normal.clone());
        let mut colliders = normal;
        colliders.push(BoxCollider::solid(Vec3::new(3e38, 1.0, 0.0), Vec3::splat(1.0)));
        colliders.push(BoxCollider::solid(Vec3::new(-3e38, 1.0, 0.0), Vec3::splat(1.0)));
        let level = test_level(colliders);

        // No panic while building, and the index stays within its budget: at
        // most MAX² cells and one item per (collider, spanned cell) pair.
        let grid = ColliderGrid::build(&level, collider_fingerprint(&level));
        let max_cells = MAX_GRID_CELLS_PER_AXIS * MAX_GRID_CELLS_PER_AXIS;
        assert!(grid.nx >= 1 && grid.nx <= MAX_GRID_CELLS_PER_AXIS);
        assert!(grid.nz >= 1 && grid.nz <= MAX_GRID_CELLS_PER_AXIS);
        assert_eq!(grid.starts.len(), grid.nx * grid.nz + 1);
        assert!(grid.items.len() <= level.colliders.len() * max_cells);

        // Every query about the normal colliders answers exactly as in the
        // hostile-free level.
        for (from, step) in [
            (Vec3::new(0.0, 5.0, 0.0), 10.0),
            (Vec3::new(5.0, 5.0, 0.0), 10.0),
            (Vec3::new(-3.0, 2.0, 1.0), 1.0),
        ] {
            assert_eq!(
                ground_below(&level, from, step),
                ground_below(&base, from, step),
                "ground probe {from:?} changed"
            );
        }
        for (origin, dir, max_dist) in [
            (Vec3::new(-10.0, 1.0, 0.0), Vec3::RIGHT, 100.0),
            (Vec3::new(0.0, 5.0, 0.0), Vec3::DOWN, 20.0),
            (Vec3::new(0.0, 1.0, -10.0), Vec3::BACKWARD, 100.0),
        ] {
            assert_eq!(
                raycast_level(&level, origin, dir, max_dist).map(|h| (h.t, h.point, h.normal)),
                raycast_level(&base, origin, dir, max_dist).map(|h| (h.t, h.point, h.normal)),
                "ray {origin:?} {dir:?} changed"
            );
        }
        for (feet, delta) in [
            (Vec3::new(0.0, 0.5, 0.0), Vec3::new(1.0, 0.0, 0.0)),
            (Vec3::new(4.0, 0.5, 0.0), Vec3::new(2.0, 0.0, 0.0)),
            (Vec3::new(0.0, 3.0, 0.0), Vec3::new(0.0, -5.0, 0.0)),
        ] {
            let mut got = Capsule::new(feet, 0.35, 1.8);
            let mut want = got;
            let a = move_capsule(&level, &mut got, delta);
            let b = move_capsule(&base, &mut want, delta);
            assert_eq!(got.feet, want.feet, "capsule {feet:?} moved differently");
            assert_eq!(
                (
                    a.hit_wall,
                    a.hit_ceiling,
                    a.grounded,
                    a.ground.map(f32::to_bits)
                ),
                (
                    b.hit_wall,
                    b.hit_ceiling,
                    b.grounded,
                    b.ground.map(f32::to_bits)
                )
            );
        }

        // The documented policy: the hostile boxes are filed under the edge
        // cells, never dropped. A probe at their own coordinate clamps to the
        // same edge cell and finds them; the hostile-free level finds nothing.
        for x in [3e38f32, -3e38] {
            let at = Vec3::new(x, 5.0, 0.0);
            assert_eq!(ground_below(&base, at, 10.0), None);
            assert_eq!(
                ground_below(&level, at, 10.0),
                Some(2.0),
                "collider at {x} lost"
            );
        }

        // Long rays from the normal side reach them too. The floor does not
        // block rays, so the hostile box is the only thing on the path.
        let far = test_level(vec![
            BoxCollider::floor(Vec3::new(0.0, 0.0, 0.0), Vec3::new(2.0, 0.5, 2.0)),
            BoxCollider::solid(Vec3::new(3e38, 1.0, 0.0), Vec3::splat(1.0)),
            BoxCollider::solid(Vec3::new(-3e38, 1.0, 0.0), Vec3::splat(1.0)),
        ]);
        for dir in [Vec3::RIGHT, Vec3::LEFT] {
            let hit = raycast_level(&far, Vec3::new(0.0, 1.0, 0.0), dir, f32::MAX)
                .unwrap_or_else(|| panic!("ray {dir:?} missed the clamped collider"));
            assert!(hit.t > 1.0e38, "ray {dir:?} stopped early at {}", hit.t);
        }
    }

    // -- capsule ------------------------------------------------------------

    #[test]
    fn capsule_resolution_matches_the_multi_pass_reference() {
        let mut rng = Rng::new(0xB0B0_CAFE);
        for _scene in 0..10 {
            let level = random_scene(&mut rng, 40, 10.0);
            for _ in 0..50 {
                let feet = Vec3::new(
                    rng.range(-10.0, 10.0),
                    rng.range(-1.0, 4.0),
                    rng.range(-10.0, 10.0),
                );
                let delta = Vec3::new(
                    rng.range(-0.8, 0.8),
                    rng.range(-0.8, 0.5),
                    rng.range(-0.8, 0.8),
                );
                let mut got_cap = Capsule::new(feet, 0.35, 1.8);
                let mut want_cap = got_cap;
                let got = move_capsule(&level, &mut got_cap, delta);
                let want = move_capsule_reference(&level, &mut want_cap, delta);

                assert_eq!(got.hit_wall, want.hit_wall, "hit_wall diverged");
                assert_eq!(got.hit_ceiling, want.hit_ceiling, "hit_ceiling diverged");
                assert_eq!(got.grounded, want.grounded, "grounded diverged");
                assert_eq!(got_cap.feet, want_cap.feet, "resolved feet diverged");
                assert_eq!(
                    got.ground,
                    ground_height_window_reference(
                        &level,
                        want_cap.feet + Vec3::new(0.0, 0.2, 0.0),
                        0.5,
                        0.5
                    ),
                    "reported ground height diverged"
                );
            }
        }
    }

    // -- ground -------------------------------------------------------------

    #[test]
    fn ground_height_matches_brute_force() {
        let mut rng = Rng::new(0x9A55_0001);
        for _scene in 0..10 {
            let level = random_scene(&mut rng, 40, 20.0);
            for _ in 0..50 {
                let from = Vec3::new(
                    rng.range(-22.0, 22.0),
                    rng.range(-1.0, 6.0),
                    rng.range(-22.0, 22.0),
                );
                let step = rng.range(0.05, 2.0);
                assert_eq!(
                    ground_below(&level, from, step),
                    ground_below_reference(&level, from, step)
                );
            }
        }
    }

    /// NaN collider geometry must not fake a floor under every XZ nor a ray hit.
    #[test]
    fn non_finite_collider_geometry_is_not_a_surface() {
        let level = test_level(vec![BoxCollider::solid(
            Vec3::new(f32::NAN, 1.0, 0.0),
            Vec3::splat(1.0),
        )]);
        assert_eq!(ground_below(&level, Vec3::new(0.0, 5.0, 0.0), 10.0), None);
        assert!(
            raycast_level(&level, Vec3::new(-5.0, 0.0, 0.0), Vec3::RIGHT, 10.0).is_none(),
            "NaN box produced a ray hit"
        );

        // A NaN probe coordinate is not ground either, even over a real box.
        let level = test_level(vec![BoxCollider::solid(Vec3::ZERO, Vec3::splat(1.0))]);
        assert_eq!(ground_below(&level, Vec3::new(f32::NAN, 5.0, 0.0), 10.0), None);
    }

    /// F11: the point probe is Y-filtered and sees colliders, while
    /// `terrain_height` is the terrain-only surface. They answer different
    /// questions, so they no longer share one overloaded name; this pins both
    /// semantics at the same XZ.
    #[test]
    fn ground_probe_and_terrain_height_answer_different_questions() {
        let mut level = test_level(vec![BoxCollider::solid(
            Vec3::new(0.0, 3.0, 0.0),
            Vec3::new(2.0, 0.5, 2.0),
        )]);
        level.set_terrain(Some(GroundField::new(Heightfield::flat(
            Vec3::new(-10.0, 0.0, -10.0),
            21,
            1.0,
            0.5,
        ))));

        let at = Vec3::new(0.0, 0.0, 0.0);
        // The point probe takes the highest collider-or-terrain surface in the
        // step window: the slab top (3.5) beats the terrain (0.5).
        assert_eq!(level.ground_height(at, 4.0), Some(3.5));
        // The terrain lookup ignores the collider entirely.
        assert_eq!(level.terrain_height(0.0, 0.0), Some(0.5));
        // ...and the point probe is Y-filtered: with a small step window from
        // below, neither surface is reachable.
        assert_eq!(level.ground_height(Vec3::new(0.0, -1.0, 0.0), 0.5), None);
    }

    // -- raycast ------------------------------------------------------------

    #[test]
    fn raycast_matches_brute_force() {
        let mut rng = Rng::new(0xDEAD_5EED);
        for _scene in 0..10 {
            let level = random_scene(&mut rng, 40, 20.0);
            for _ in 0..100 {
                let origin = Vec3::new(
                    rng.range(-30.0, 30.0),
                    rng.range(-2.0, 8.0),
                    rng.range(-30.0, 30.0),
                );
                let dir = match rng.next_u32() % 4 {
                    0 => Vec3::RIGHT,
                    1 => Vec3::DOWN,
                    2 => Vec3::BACKWARD,
                    _ => Vec3::new(
                        rng.range(-1.0, 1.0),
                        rng.range(-1.0, 1.0),
                        rng.range(-1.0, 1.0),
                    )
                    .normalize(),
                };
                let max_dist = rng.range(0.0, 60.0);
                let got = raycast_level(&level, origin, dir, max_dist);
                let want = raycast_level_reference(&level, origin, dir, max_dist);
                match (got, want) {
                    (None, None) => {}
                    (Some(g), Some(w)) => {
                        assert_eq!(g.t, w.t, "ray hit distance diverged");
                        assert_eq!(g.point, w.point, "ray hit point diverged");
                        assert_eq!(g.normal, w.normal, "ray hit normal diverged");
                    }
                    (g, w) => panic!(
                        "ray hit/miss diverged for origin {origin:?} dir {dir:?}: {g:?} vs {w:?}"
                    ),
                }
            }
        }
    }

    // -- terrain ------------------------------------------------------------

    /// A ramp rising 0.5 m per metre towards +X over [-10, 10]².
    fn ramp_level() -> Level {
        let res = 21usize;
        let origin = Vec3::new(-10.0, 0.0, -10.0);
        let mut heights = Vec::with_capacity(res * res);
        for _z in 0..res {
            for ix in 0..res {
                heights.push(ix as f32 * 0.5);
            }
        }
        let mut level = test_level(Vec::new());
        level.set_terrain(Some(GroundField::new(Heightfield::new(
            origin, res, 1.0, heights,
        ))));
        level
    }

    fn approx(a: f32, b: f32) {
        assert!((a - b).abs() < 1.0e-4, "{a} != {b}");
    }

    #[test]
    fn heightfield_matches_collider_floor_on_flat_ground() {
        let level = Level::procedural();
        assert!(level.terrain.is_some(), "procedural level has no terrain");
        // Collider-only reference: highest floor/solid top under the point.
        let collider_floor = |p: Vec3| -> Option<f32> {
            let mut best: Option<f32> = None;
            for c in &level.colliders {
                if !matches!(c.tag, ColliderTag::Floor | ColliderTag::Solid | ColliderTag::OpenDoor) {
                    continue;
                }
                let (cmin, cmax) = (c.min(), c.max());
                if p.x < cmin.x || p.x > cmax.x || p.z < cmin.z || p.z > cmax.z {
                    continue;
                }
                if cmax.y <= p.y + 1.0 {
                    best = Some(best.map_or(cmax.y, |b: f32| b.max(cmax.y)));
                }
            }
            best
        };
        for (x, z) in [
            (0.0, 6.0),
            (0.0, 20.0),
            (-4.0, 30.0),
            (0.0, -120.0),
            (10.0, -60.0),
            (-8.0, -300.0),
        ] {
            let p = Vec3::new(x, 0.0, z);
            let terrain = level.terrain_height(x, z).expect("terrain covers the level");
            let collider = collider_floor(p).expect("collider floor");
            approx(terrain, collider);
        }
    }

    #[test]
    fn slope_is_walkable_and_has_a_tilted_normal() {
        let level = ramp_level();
        // h(0, 0) = 5.0: sample 10 of the ramp.
        approx(level.terrain_height(0.0, 0.0).unwrap(), 5.0);
        approx(level.terrain_height(2.0, 0.0).unwrap(), 6.0);

        let n = level.ground_normal(0.0, 0.0).unwrap();
        approx(n.x, -0.5 / (1.25f32).sqrt());
        approx(n.y, 1.0 / (1.25f32).sqrt());
        approx(n.z, 0.0);
        assert!(n.y > 0.8, "slope normal should stay mostly up: {n:?}");

        // A capsule at the surface walking uphill rides the slope (it must
        // not stay embedded at the old height). The lift uses the leading edge
        // of the footprint, so it lands at the radius-ahead height.
        let mut cap = Capsule::new(Vec3::new(0.0, 5.0, 0.0), 0.35, 1.8);
        let res = move_capsule(&level, &mut cap, Vec3::new(0.5, -0.1, 0.0));
        assert!(res.grounded, "slope should count as ground");
        approx(res.ground.expect("ground reported"), 5.25);
        approx(cap.feet.y, 5.425);
    }

    #[test]
    fn terrain_carries_a_capsule_without_any_collider() {
        let mut level = test_level(Vec::new());
        level.set_terrain(Some(GroundField::new(Heightfield::flat(
            Vec3::ZERO,
            11,
            1.0,
            2.0,
        ))));

        // Dropping onto the field lands on its surface.
        let mut cap = Capsule::new(Vec3::new(1.0, 4.0, 1.0), 0.35, 1.8);
        let res = move_capsule(&level, &mut cap, Vec3::new(0.0, -3.0, 0.0));
        assert!(res.grounded, "terrain should ground the capsule");
        approx(cap.feet.y, 2.0);
        approx(res.ground.unwrap(), 2.0);
        approx(ground_below(&level, Vec3::new(1.0, 4.0, 1.0), 3.0).unwrap(), 2.0);
    }

    #[test]
    fn terrain_raycast_blocks_on_a_hill() {
        let res = 21usize;
        let origin = Vec3::new(-10.0, 0.0, -10.0);
        let mut heights = Vec::with_capacity(res * res);
        for _z in 0..res {
            for ix in 0..res {
                heights.push(if ix >= 10 { 3.0 } else { 0.0 });
            }
        }
        let mut level = test_level(Vec::new());
        level.set_terrain(Some(GroundField::new(Heightfield::new(
            origin, res, 1.0, heights,
        ))));

        let hit = raycast_level(&level, Vec3::new(-5.0, 1.0, 0.5), Vec3::RIGHT, 20.0)
            .expect("the hill should block the ray");
        assert!(hit.t > 3.5 && hit.t < 5.0, "hit at {}", hit.t);
        assert!(hit.normal.x < 0.0, "hill face should point back: {:?}", hit.normal);

        // Flattening the field clears the shot.
        level.set_terrain(Some(GroundField::new(Heightfield::flat(
            origin, res, 1.0, 0.0,
        ))));
        assert!(raycast_level(&level, Vec3::new(-5.0, 1.0, 0.5), Vec3::RIGHT, 20.0).is_none());
    }

    /// F8: exact traversal must agree with the `ow_physics` triangle
    /// raycast on adversarial (spiky) geometry, where marching heuristics
    /// miss thin ridges.
    #[test]
    fn terrain_raycast_matches_the_ow_physics_oracle() {
        use ow_physics::Ray;
        let res = 8usize;
        let mut lcg = 1234u32;
        let mut rand = |min: f32, max: f32| {
            lcg = lcg.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            min + (lcg as f32 / u32::MAX as f32) * (max - min)
        };
        let heights: Vec<f32> = (0..res * res).map(|_| rand(0.0, 3.0)).collect();
        let origin = Vec3::new(-2.0, 0.0, -2.0);
        let hf = Heightfield::new(origin, res, 1.0, heights);
        let mut level = test_level(Vec::new());
        level.set_terrain(Some(GroundField::new(hf.clone())));

        let mut compared = 0;
        for _ in 0..200 {
            let o = Vec3::new(rand(-3.0, 9.0), rand(-2.0, 8.0), rand(-3.0, 9.0));
            let d = Vec3::new(rand(-1.0, 1.0), rand(-1.0, 1.0), rand(-1.0, 1.0));
            if d.length() < 1.0e-3 {
                continue;
            }
            let max_dist = rand(0.0, 30.0);
            let want = hf.raycast(&Ray::new(o, d).with_max_distance(max_dist));
            let got = raycast_level(&level, o, d, max_dist);
            match (got, want) {
                (None, None) => {}
                (Some(g), Some(w)) => {
                    assert!(
                        (g.t - w.distance).abs() < 2.0e-3,
                        "distance {} vs {} for origin {o:?} dir {d:?}",
                        g.t,
                        w.distance
                    );
                }
                (g, w) => panic!(
                    "hit/miss diverged: {g:?} vs {w:?} (origin {o:?}, dir {d:?}, max {max_dist})"
                ),
            }
            compared += 1;
        }
        assert!(compared > 150, "only {compared} rays compared");
    }

    #[test]
    fn terrain_replacement_invalidates_the_index_revision() {
        let mut level = test_level(Vec::new());
        let before = level_collision_revision(&level);
        level.set_terrain(Some(GroundField::new(Heightfield::flat(
            Vec3::ZERO,
            4,
            2.0,
            1.0,
        ))));
        let after = level_collision_revision(&level);
        assert_ne!(before, after, "terrain change must bump the revision");
        approx(level.terrain_height(1.0, 1.0).unwrap(), 1.0);
    }

    #[test]
    fn vault_door_tag_flip_invalidates_the_index_revision() {
        let mut level = Level::procedural();
        let before = level_collision_revision(&level);
        let mut flipped = 0;
        for c in &mut level.colliders {
            if c.tag == ColliderTag::Door {
                c.tag = ColliderTag::OpenDoor;
                flipped += 1;
            }
        }
        assert!(flipped > 0, "procedural level has no door collider");
        let after = level_collision_revision(&level);
        assert_ne!(before, after, "door tag flip must invalidate the index");
    }

    /// One LOS-relevant mutation, checked from both sides of the memo contract
    /// that `actors::Cop::line_of_sight` implements: the key it stores (the
    /// collision revision) must change, **and** the answer must actually flip,
    /// so a cache that ignored the mutation would return the stale answer.
    ///
    /// The memo itself is private to `actors.rs`; this pins its two public
    /// halves, `level_collision_revision` and `weapons::has_los`, which is all
    /// the cache does: compare the key, then replay the pure query.
    fn assert_los_mutation(
        level: &mut Level,
        from: Vec3,
        to: Vec3,
        label: &str,
        mutate: impl FnOnce(&mut Level),
    ) {
        let before_revision = level_collision_revision(level);
        let before = crate::weapons::has_los(level, from, to);
        mutate(level);
        let after_revision = level_collision_revision(level);
        let after = crate::weapons::has_los(level, from, to);
        assert_ne!(
            before_revision, after_revision,
            "{label}: the LOS memo key did not change"
        );
        assert_ne!(
            before, after,
            "{label}: the mutation did not change the LOS answer"
        );
    }

    /// Every in-place collider mutation the memo can observe: geometry, tag
    /// (the vault door opens and closes) and list membership.
    #[test]
    fn los_memo_is_invalidated_by_every_collider_mutation() {
        let from = Vec3::new(0.0, 1.0, 0.0);
        let to = Vec3::new(0.0, 1.0, 10.0);
        let wall = || BoxCollider::solid(Vec3::new(0.0, 1.0, 5.0), Vec3::new(2.0, 1.0, 0.5));

        // A moving solid: translate out of the ray and back.
        let mut level = test_level(vec![wall()]);
        assert!(!crate::weapons::has_los(&level, from, to));
        assert_los_mutation(&mut level, from, to, "move a solid aside", |l| {
            l.colliders[0].center.x = 50.0;
        });
        assert_los_mutation(&mut level, from, to, "move the solid back", |l| {
            l.colliders[0].center.x = 0.0;
        });

        // Resizing in place (same centre) must invalidate as well.
        let mut level = test_level(vec![BoxCollider::solid(
            Vec3::new(0.0, 3.0, 5.0),
            Vec3::new(2.0, 1.0, 0.5),
        )]);
        assert!(crate::weapons::has_los(&level, from, to));
        assert_los_mutation(&mut level, from, to, "grow the solid onto the ray", |l| {
            l.colliders[0].half.y = 2.5;
        });
        assert_los_mutation(&mut level, from, to, "shrink it off the ray", |l| {
            l.colliders[0].half.y = 1.0;
        });

        // Door open/close retagging: the vault blast and a level reset.
        let mut level = test_level(vec![BoxCollider {
            tag: ColliderTag::Door,
            ..wall()
        }]);
        assert!(!crate::weapons::has_los(&level, from, to));
        assert_los_mutation(&mut level, from, to, "open the door", |l| {
            l.colliders[0].tag = ColliderTag::OpenDoor;
        });
        assert_los_mutation(&mut level, from, to, "close the door", |l| {
            l.colliders[0].tag = ColliderTag::Door;
        });

        // A non-cover tag flip: a wall turned into ground stops blocking sight.
        let mut level = test_level(vec![wall()]);
        assert_los_mutation(&mut level, from, to, "solid becomes a floor", |l| {
            l.colliders[0].tag = ColliderTag::Floor;
        });
        assert_los_mutation(&mut level, from, to, "floor becomes solid", |l| {
            l.colliders[0].tag = ColliderTag::Solid;
        });

        // List membership: add and remove.
        let mut level = test_level(Vec::new());
        assert!(crate::weapons::has_los(&level, from, to));
        assert_los_mutation(&mut level, from, to, "add a wall", |l| {
            l.colliders.push(wall());
        });
        assert_los_mutation(&mut level, from, to, "remove the wall", |l| {
            l.colliders.clear();
        });
    }

    /// Terrain edits change LOS, so they must change the memo key whether they
    /// go through `set_terrain` (the revision counter) or straight into the
    /// public field (the content signature).
    #[test]
    fn los_memo_is_invalidated_by_terrain_edits() {
        let from = Vec3::new(0.0, 3.0, 0.0);
        let to = Vec3::new(0.0, 1.0, 10.0);
        let flat = |h: f32| {
            GroundField::new(Heightfield::flat(
                Vec3::new(-10.0, 0.0, -10.0),
                21,
                1.0,
                h,
            ))
        };
        let mut level = test_level(Vec::new());
        level.set_terrain(Some(flat(0.0)));
        assert!(crate::weapons::has_los(&level, from, to));

        assert_los_mutation(&mut level, from, to, "raise terrain through the setter", |l| {
            l.set_terrain(Some(flat(2.0)));
        });

        // Direct field write: `terrain_revision` stays put, only the signature
        // can catch it. Assert that the counter really did not move, so this
        // case would fail if the fingerprint ever dropped the signature.
        let revision = level.terrain_revision;
        assert_los_mutation(&mut level, from, to, "lower terrain by direct write", |l| {
            l.terrain = Some(flat(0.0));
        });
        assert_eq!(
            level.terrain_revision, revision,
            "a direct field write must not bump the revision counter"
        );

        assert_los_mutation(&mut level, from, to, "raise terrain by direct write", |l| {
            l.terrain = Some(flat(2.0));
        });
        assert_los_mutation(&mut level, from, to, "clear terrain by direct write", |l| {
            l.terrain = None;
        });
    }

    /// Bounds clamp the terrain half of a ray, so they are collision state:
    /// moving a bound must invalidate the memo even when no collider or sample
    /// changed.
    #[test]
    fn los_memo_is_invalidated_by_bounds_changes() {
        let from = Vec3::new(0.0, 3.0, 0.0);
        let to = Vec3::new(0.0, 1.0, 10.0);
        let mut level = test_level(Vec::new());
        level.set_terrain(Some(GroundField::new(Heightfield::flat(
            Vec3::new(-10.0, 0.0, -10.0),
            21,
            1.0,
            2.0,
        ))));
        assert!(
            !crate::weapons::has_los(&level, from, to),
            "the terrain crosses the ray at z = 5"
        );
        assert_los_mutation(&mut level, from, to, "clip the bounds before the crossing", |l| {
            l.bounds_max.z = 2.0;
        });
        assert_los_mutation(&mut level, from, to, "restore the bounds", |l| {
            l.bounds_max.z = 200.0;
        });
    }

    /// F1: a capsule under an upper floor is not teleported onto it.
    #[test]
    fn stacked_floors_do_not_teleport_the_capsule() {
        let mut level = test_level(vec![
            BoxCollider::floor(Vec3::new(0.0, 0.0, 0.0), Vec3::new(10.0, 0.5, 10.0)),
            BoxCollider::floor(Vec3::new(0.0, 3.0, 0.0), Vec3::new(10.0, 0.1, 10.0)),
        ]);
        level.rebuild_terrain();
        // The single-valued field keeps the base ground; the deck stays a collider.
        approx(level.terrain_height(0.0, 0.0).unwrap(), 0.5);

        let mut cap = Capsule::new(Vec3::new(0.0, 0.5, 0.0), 0.35, 1.8);
        let res = move_capsule(&level, &mut cap, Vec3::ZERO);
        assert!(!res.hit_ceiling);
        approx(cap.feet.y, 0.5);
        assert!(!point_in_solid(&level, Vec3::new(0.0, 1.5, 0.0)));

        // A jump below the deck is not snapped up mid-air.
        let mut cap = Capsule::new(Vec3::new(0.0, 0.5, 0.0), 0.35, 1.8);
        move_capsule(&level, &mut cap, Vec3::new(0.0, 0.5, 0.0));
        assert!(cap.feet.y <= 1.0 + 1.0e-4, "jump snapped to {}", cap.feet.y);

        // Bridge over a void: the surface is high, but a capsule below it is
        // neither lifted nor "grounded" with zero delta.
        let mut level = test_level(vec![BoxCollider::floor(
            Vec3::new(0.0, 3.0, 0.0),
            Vec3::new(10.0, 0.1, 10.0),
        )]);
        level.rebuild_terrain();
        approx(level.terrain_height(0.0, 0.0).unwrap(), 3.1);
        let mut cap = Capsule::new(Vec3::new(0.0, 0.5, 0.0), 0.35, 1.8);
        let res = move_capsule(&level, &mut cap, Vec3::ZERO);
        approx(cap.feet.y, 0.5);
        assert!(!res.grounded, "underside of a bridge is not ground");
    }

    /// F1: the terrain lift must not undo a head bump.
    ///
    /// The capsule genuinely crosses into the ceiling this step (head
    /// 1.9 -> 2.4 against a bottom at 2.0), so the bump to feet 0.2 is the
    /// correct resolution. The terrain sits at 0.5, one walkable step above
    /// the bumped feet: without the `hit_ceiling` guard both terrain passes
    /// would lift the capsule back to 0.5, undoing the bump and leaving the
    /// head inside the ceiling.
    #[test]
    fn terrain_lift_does_not_undo_a_head_bump() {
        let mut level = test_level(vec![BoxCollider::solid(
            Vec3::new(0.0, 3.0, 0.0),
            Vec3::new(4.0, 1.0, 4.0),
        )]);
        level.set_terrain(Some(GroundField::new(Heightfield::flat(
            Vec3::ZERO,
            11,
            1.0,
            0.5,
        ))));

        let mut cap = Capsule::new(Vec3::new(2.0, 0.1, 2.0), 0.35, 1.8);
        let res = move_capsule(&level, &mut cap, Vec3::new(0.0, 0.5, 0.0));
        assert!(res.hit_ceiling, "ceiling should be hit");
        approx(cap.feet.y, 2.0 - 1.8);
    }

    /// F2: rays starting on/under the surface are not self-hits.
    #[test]
    fn terrain_raycast_does_not_self_hit() {
        let mut level = test_level(Vec::new());
        level.set_terrain(Some(GroundField::new(Heightfield::flat(
            Vec3::ZERO,
            11,
            1.0,
            2.0,
        ))));

        // Exactly on the surface, horizontal: grazing, no hit (ow-physics parity).
        assert!(raycast_level(&level, Vec3::new(5.0, 2.0, 5.0), Vec3::RIGHT, 20.0).is_none());
        // Below the surface, horizontal in both directions: no t=0 self-hit.
        assert!(raycast_level(&level, Vec3::new(5.0, 1.0, 5.0), Vec3::RIGHT, 20.0).is_none());
        assert!(raycast_level(&level, Vec3::new(5.0, 1.0, 5.0), Vec3::LEFT, 20.0).is_none());
        // Below, pointing up: the forward crossing is still reported.
        let hit = raycast_level(&level, Vec3::new(5.0, 1.0, 5.0), Vec3::UP, 20.0).unwrap();
        approx(hit.t, 1.0);
        approx(hit.point.y, 2.0);
    }

    /// F3: no phantom ground over voids or outside the level bounds.
    #[test]
    fn terrain_has_no_phantom_ground() {
        let mut level = test_level(vec![BoxCollider::floor(
            Vec3::new(0.0, 1.0, 0.0),
            Vec3::new(1.0, 0.1, 1.0),
        )]);
        level.rebuild_terrain();
        assert!(level.terrain_height(0.0, 0.0).is_some());
        assert_eq!(level.terrain_height(50.0, 50.0), None);
        assert_eq!(ground_below(&level, Vec3::new(50.0, 5.0, 50.0), 0.5), None);
        assert!(!point_in_solid(&level, Vec3::new(50.0, -1.0, 50.0)));

        // The square field overshoots the shorter bounds axis; queries must not.
        let procedural = Level::procedural();
        assert!(procedural.terrain_height(150.0, 0.0).is_some());
        assert_eq!(procedural.terrain_height(250.0, 0.0), None);
        // ...and past the floor's own edge there is no invented plane.
        assert_eq!(procedural.terrain_height(0.0, 57.0), None);
    }

    /// Terrain rays and terrain point queries must agree on where ground
    /// exists. The procedural snow slab paints heightfield coverage out to
    /// x = ±220; the level bounds follow that geometry (`fit_bounds_to_geometry`)
    /// and the terrain march clips to the same rectangle, so both answer out
    /// there and both refuse past it.
    #[test]
    fn terrain_rays_and_point_queries_agree_on_where_ground_exists() {
        let level = Level::procedural();
        for x in [150.0f32, 200.5, 210.0, 219.0] {
            let p = Vec3::new(x, 5.0, -100.0);
            let h = level
                .terrain_height(p.x, p.z)
                .unwrap_or_else(|| panic!("no terrain surface at x = {x}"));
            approx(h, 0.0);
            assert!(level.ground_normal(p.x, p.z).is_some(), "normal at x = {x}");
            let hit = raycast_level(&level, p, Vec3::DOWN, 20.0)
                .unwrap_or_else(|| panic!("terrain ray missed ground at x = {x}"));
            approx(hit.point.y, 0.0);
        }

        // Past the slab's own edge neither query invents a surface: the
        // heightfield footprint is a square that overshoots the bounds, so the
        // march must not walk the bare footprint.
        for x in [221.0f32, 240.0] {
            let p = Vec3::new(x, 5.0, -100.0);
            assert_eq!(level.terrain_height(p.x, p.z), None, "x = {x}");
            assert_eq!(level.ground_normal(p.x, p.z), None, "x = {x}");
            assert!(
                raycast_level(&level, p, Vec3::DOWN, 20.0).is_none(),
                "terrain ray hit ground at x = {x}"
            );
        }

        // A cropped bounds rectangle is one rule for both: the terrain march
        // follows the point query's gate instead of the footprint's coverage.
        let mut cropped = Level::procedural();
        cropped.bounds_max.x = 190.0;
        let terrain = cropped.terrain.as_ref().expect("terrain");
        let bounds = (cropped.bounds_min, cropped.bounds_max);
        assert!(
            raycast_terrain(
                terrain,
                bounds,
                Vec3::new(210.0, 5.0, -100.0),
                Vec3::DOWN,
                20.0
            )
            .is_none(),
            "the terrain march must clip to the level bounds"
        );
        assert!(
            raycast_terrain(
                terrain,
                bounds,
                Vec3::new(150.0, 5.0, -100.0),
                Vec3::DOWN,
                20.0
            )
            .is_some(),
            "inside the bounds the march still answers"
        );
    }

    /// F4: steep terrain blocks the move instead of embedding the capsule.
    #[test]
    fn steep_terrain_blocks_instead_of_embedding() {
        let res = 21usize;
        let origin = Vec3::new(0.0, 0.0, 0.0);
        let heights: Vec<f32> = (0..res * res)
            .map(|i| if i % res >= 5 { 3.0 } else { 0.0 })
            .collect();
        let mut level = test_level(Vec::new());
        level.set_terrain(Some(GroundField::new(Heightfield::new(
            origin, res, 1.0, heights,
        ))));

        let mut cap = Capsule::new(Vec3::new(3.0, 0.0, 2.0), 0.35, 1.8);
        let res = move_capsule(&level, &mut cap, Vec3::new(2.0, 0.0, 0.0));
        assert!(res.hit_wall, "a 3 m cliff must block the move");
        approx(cap.feet.x, 3.0);
        assert!(
            level.terrain_height(cap.feet.x, cap.feet.z).unwrap() <= cap.feet.y + 1.0e-3,
            "capsule embedded in the slope at {:?}",
            cap.feet
        );
    }

    /// F5: airborne capsules are not grounded and do not snap to distant floors.
    #[test]
    fn airborne_capsule_is_not_grounded() {
        let mut level = test_level(Vec::new());
        level.set_terrain(Some(GroundField::new(Heightfield::flat(
            Vec3::ZERO,
            11,
            1.0,
            0.0,
        ))));

        let mut cap = Capsule::new(Vec3::new(5.0, 9.9, 5.0), 0.35, 1.8);
        let res = move_capsule(&level, &mut cap, Vec3::new(0.0, -0.1, 0.0));
        assert!(!res.grounded, "airborne capsule reported grounded");
        assert!(res.ground.is_none(), "distant floor reported as ground: {:?}", res.ground);

        // The deliberately deep probe keeps its historical semantics.
        assert!(ground_below(&level, Vec3::new(5.0, 10.0, 5.0), 0.08).is_some());
    }

    /// F6: distances are world-space for any direction length.
    #[test]
    fn raycast_distances_are_world_space_for_any_direction() {
        let level = test_level(vec![BoxCollider::solid(
            Vec3::new(5.0, 1.0, 0.0),
            Vec3::new(1.0, 1.0, 1.0),
        )]);
        let unit = raycast_level(&level, Vec3::new(0.0, 0.5, 0.0), Vec3::RIGHT, 20.0).unwrap();
        let scaled =
            raycast_level(&level, Vec3::new(0.0, 0.5, 0.0), Vec3::new(10.0, 0.0, 0.0), 20.0)
                .unwrap();
        approx(unit.t, 4.0);
        approx(scaled.t, unit.t);
        approx(scaled.point.x, 4.0);
        let origin = Vec3::new(0.0, 0.5, 0.0);
        for scale in [f32::from_bits(1), 1.00005, f32::MAX] {
            let direction = Vec3::RIGHT * scale;
            assert!(raycast_level(&level, origin, direction, 3.9999).is_none());
            approx(raycast_level(&level, origin, direction, 4.0).unwrap().t, 4.0);
        }
        assert!(raycast_level(&level, origin, Vec3::ZERO, 20.0).is_none());
        let diagonal = test_level(vec![BoxCollider::solid(Vec3::splat(5.0), Vec3::ONE)]);
        let hit = raycast_level(&diagonal, Vec3::ZERO, Vec3::splat(f32::MAX), 10.0).unwrap();
        approx(hit.t, 4.0 * 3.0f32.sqrt());
    }

    /// A range that is negative (or NaN) is not a query: no t=0 hit even when
    /// the origin sits inside a collider.
    #[test]
    fn raycast_rejects_a_negative_or_non_finite_range() {
        let level = test_level(vec![BoxCollider::solid(
            Vec3::ZERO,
            Vec3::new(2.0, 2.0, 2.0),
        )]);
        for range in [-1.0f32, f32::NAN] {
            assert!(
                raycast_level(&level, Vec3::ZERO, Vec3::UP, range).is_none(),
                "range {range} produced a hit"
            );
        }
        assert!(raycast_level(&level, Vec3::ZERO, Vec3::UP, 5.0).is_some());
    }

    /// Non-finite origins must be rejected: NaN comparisons in the slab test
    /// silently drop an axis and can fabricate a t=0 hit.
    #[test]
    fn raycast_rejects_non_finite_origins() {
        let level = test_level(vec![BoxCollider::solid(
            Vec3::ZERO,
            Vec3::splat(2.0),
        )]);
        for origin in [
            Vec3::new(f32::NAN, 0.0, 0.0),
            Vec3::new(0.0, f32::INFINITY, 0.0),
            Vec3::new(0.0, 0.0, f32::NEG_INFINITY),
        ] {
            assert!(
                raycast_level(&level, origin, Vec3::UP, 10.0).is_none(),
                "origin {origin:?} produced a hit"
            );
        }
    }

    /// Non-finite directions are rejected like non-finite origins: `±∞`
    /// passes every `is_nan` check but its reciprocal is zero, which collapses
    /// every slab to `t = 0` and fabricates a hit at the origin.
    #[test]
    fn raycast_rejects_non_finite_directions() {
        let level = test_level(vec![BoxCollider::solid(Vec3::ZERO, Vec3::splat(2.0))]);
        for dir in [
            Vec3::new(f32::NAN, 0.0, 0.0),
            Vec3::new(0.0, f32::INFINITY, 0.0),
            Vec3::new(0.0, 0.0, f32::INFINITY),
            Vec3::new(0.0, 0.0, f32::NEG_INFINITY),
        ] {
            assert!(
                raycast_level(&level, Vec3::new(0.0, 0.0, -5.0), dir, 10.0).is_none(),
                "direction {dir:?} produced a hit"
            );
        }
    }

    /// A ray starting inside a cap sphere must report the exit, in parameter
    /// units for any direction length (only the near root used to be tried,
    /// so an inside origin missed).
    #[test]
    fn ray_capsule_reports_the_exit_when_starting_inside_a_cap() {
        let feet = Vec3::ZERO;
        let (radius, height) = (0.5f32, 2.0f32);

        let t = ray_capsule(Vec3::new(0.0, 1.5, 0.0), Vec3::UP, feet, radius, height, 10.0)
            .expect("ray from the top cap centre must exit the capsule");
        approx(t, 0.5);

        let t = ray_capsule(Vec3::new(0.0, 0.5, 0.0), Vec3::DOWN, feet, radius, height, 10.0)
            .expect("ray from the bottom cap centre must exit the capsule");
        approx(t, 0.5);

        // Scaled direction: 2t = 0.5, so t stays in direction-parameter units.
        let t = ray_capsule(
            Vec3::new(0.0, 1.5, 0.0),
            Vec3::new(0.0, 2.0, 0.0),
            feet,
            radius,
            height,
            10.0,
        )
        .expect("scaled direction must still exit the cap");
        approx(t, 0.25);
    }

    /// F7: replacing the public terrain field directly still invalidates caches.
    #[test]
    fn direct_terrain_field_replacement_is_still_detected() {
        let mut level = test_level(Vec::new());
        level.terrain = Some(GroundField::new(Heightfield::flat(Vec3::ZERO, 4, 2.0, 1.0)));
        let first = level_collision_revision(&level);

        // Identical content: no rebuild.
        level.terrain = Some(GroundField::new(Heightfield::flat(Vec3::ZERO, 4, 2.0, 1.0)));
        assert_eq!(first, level_collision_revision(&level));

        // One changed sample is enough (full-field signature).
        level.terrain = Some(GroundField::new(Heightfield::flat(Vec3::ZERO, 4, 2.0, 2.0)));
        assert_ne!(first, level_collision_revision(&level));

        // Coverage is part of the signature: identical heights, one hole.
        let mut coverage = vec![true; 16];
        coverage[3] = false;
        level.terrain = Some(GroundField::with_coverage(
            Heightfield::flat(Vec3::ZERO, 4, 2.0, 2.0),
            coverage,
        ));
        assert_ne!(first, level_collision_revision(&level));

        // Directly clearing the field is a change too.
        level.terrain = None;
        assert_ne!(first, level_collision_revision(&level));
    }

    /// Bounds clamp terrain queries, so changing them changes collision even
    /// when no collider or sample changed: the cached index must invalidate.
    #[test]
    fn bounds_changes_invalidate_the_index_revision() {
        let mut level = test_level(Vec::new());
        level.set_terrain(Some(GroundField::new(Heightfield::flat(
            Vec3::ZERO,
            11,
            1.0,
            0.5,
        ))));
        let before = level_collision_revision(&level);
        assert_eq!(level.terrain_height(5.0, 5.0), Some(0.5));

        level.bounds_max.x = 2.0;
        assert_eq!(level.terrain_height(5.0, 5.0), None);
        assert_ne!(
            before,
            level_collision_revision(&level),
            "bounds change must invalidate cached collision state"
        );
    }

    /// F9: huge ranges are clipped to the footprint and cannot stall the walk.
    #[test]
    fn terrain_raycast_terminates_for_huge_range() {
        let mut level = test_level(Vec::new());
        level.set_terrain(Some(GroundField::new(Heightfield::flat(
            Vec3::new(-10.0, 0.0, -10.0),
            21,
            1.0,
            0.0,
        ))));

        // Far outside, passing over the field: clipped, no hit.
        assert!(
            raycast_level(&level, Vec3::new(-1000.0, 1.0, 0.0), Vec3::RIGHT, 1.0e8).is_none()
        );
        // A vertical ray from far above still hits.
        let hit = raycast_level(&level, Vec3::new(0.0, 50.0, 0.0), Vec3::DOWN, 1.0e8).unwrap();
        approx(hit.point.y, 0.0);
    }

    /// F12: garbage bounds are rejected, huge spans clamp instead of panicking.
    #[test]
    fn rebuild_terrain_validates_bounds() {
        let mut level = test_level(vec![BoxCollider::floor(
            Vec3::ZERO,
            Vec3::new(1.0, 0.1, 1.0),
        )]);
        level.bounds_min.x = f32::NAN;
        level.rebuild_terrain();
        assert!(level.terrain.is_none(), "NaN bounds must disable terrain");

        level.bounds_min.x = -200.0;
        level.bounds_max.x = 1.0e20;
        level.rebuild_terrain(); // must not overflow/panic in debug
        let field = level.terrain.as_ref().expect("clamped terrain");
        assert!(field.heightfield().resolution <= 1025);
        assert!(field.heightfield().cell_size.is_finite());
    }

    /// F13: rectangle painting must match per-sample brute force (min height).
    #[test]
    fn rasterized_terrain_matches_brute_force_sampling() {
        let mut level = test_level(vec![
            BoxCollider::floor(Vec3::new(0.0, 1.0, 0.0), Vec3::new(3.0, 0.2, 2.0)),
            BoxCollider::floor(Vec3::new(1.5, 2.0, 0.5), Vec3::new(2.0, 0.2, 3.0)),
            BoxCollider::floor(Vec3::new(-4.0, 0.5, -3.0), Vec3::new(1.0, 0.1, 1.0)),
        ]);
        level.rebuild_terrain();
        let field = level.terrain.as_ref().unwrap();
        let hf = field.heightfield();
        for iz in 0..hf.resolution {
            for ix in 0..hf.resolution {
                let x = hf.origin.x + ix as f32 * hf.cell_size;
                let z = hf.origin.z + iz as f32 * hf.cell_size;
                let mut want: Option<f32> = None;
                for c in &level.colliders {
                    if c.tag != ColliderTag::Floor {
                        continue;
                    }
                    let (cmin, cmax) = (c.min(), c.max());
                    if x >= cmin.x && x <= cmax.x && z >= cmin.z && z <= cmax.z {
                        want = Some(want.map_or(cmax.y, |b: f32| b.min(cmax.y)));
                    }
                }
                assert_eq!(
                    field.sample_covered(ix, iz),
                    want.is_some(),
                    "coverage at ({ix}, {iz})"
                );
                if let Some(w) = want {
                    approx(hf.sample(ix, iz), w);
                }
            }
        }
    }

    /// A grid that bypassed `Heightfield::new`'s validation must not panic the
    /// terrain DDA (`resolution - 2` underflow, `i64` clamp inversion, unchecked
    /// sample indexing); it is a miss, like the matching hole queries.
    #[test]
    fn terrain_raycast_degrades_on_a_malformed_grid() {
        for (resolution, cell_size, height_count) in [
            (0usize, 1.0f32, 0usize),
            (1, 1.0, 1),
            (usize::MAX, 1.0, 0),
            (2, f32::NAN, 4),
            (2, f32::INFINITY, 4),
            (2, 0.0, 4),
            (2, -1.0, 4),
            (3, 1.0, 4),
        ] {
            let mut level = test_level(Vec::new());
            level.set_terrain(Some(GroundField::new(Heightfield {
                origin: Vec3::ZERO,
                resolution,
                cell_size,
                heights: vec![0.0; height_count],
            })));
            let label = format!("resolution {resolution}, cell size {cell_size}");
            assert!(
                raycast_level(&level, Vec3::new(0.5, 1.0, 0.5), Vec3::DOWN, 10.0).is_none(),
                "downward ray on {label}"
            );
            assert!(
                raycast_level(&level, Vec3::new(-5.0, 0.5, 0.0), Vec3::RIGHT, 10.0).is_none(),
                "horizontal ray on {label}"
            );
        }
    }

    /// F14: non-finite stored heights become holes instead of poisoning queries.
    #[test]
    fn non_finite_terrain_is_sanitized() {
        let mut hf = Heightfield::flat(Vec3::ZERO, 4, 2.0, 0.5);
        hf.heights[5] = f32::NAN;
        let field = GroundField::with_coverage(hf, vec![true; 16]);
        assert!(field.heightfield().heights.iter().all(|h| h.is_finite()));
        assert!(!field.sample_covered(1, 1));
        assert_eq!(field.height_at(2.0, 2.0), None);
        assert!(field.normal_at(2.0, 2.0).is_none());

        let mut level = test_level(Vec::new());
        level.set_terrain(Some(field));
        assert_eq!(level.terrain_height(2.0, 2.0), None);
        assert!(level.ground_normal(2.0, 2.0).is_none());
    }

    /// F8's documented repro: a **one-sample-wide ridge** (a single height
    /// column of 3.0 in an otherwise flat field) swept by a dense fan of
    /// diagonal rays.
    ///
    /// The pre-fix half-cell march (`step = cell * 0.5`) skipped crossings
    /// narrower than its step and missed ~15 % of exactly this fan. The walk
    /// here is a deterministic fan rather than random rays so the case the
    /// review used to prove the defect stays in the suite, and every ray is
    /// judged against the `ow_physics` triangle oracle instead of a second
    /// implementation.
    #[test]
    fn single_cell_ridge_rays_agree_with_the_triangle_oracle() {
        use ow_physics::Ray;
        let res = 12usize;
        let origin = Vec3::new(-6.0, 0.0, -6.0);
        let ridge_ix = 6usize;
        let mut heights = Vec::with_capacity(res * res);
        for _iz in 0..res {
            for ix in 0..res {
                heights.push(if ix == ridge_ix { 3.0 } else { 0.0 });
            }
        }
        let hf = Heightfield::new(origin, res, 1.0, heights);
        let mut level = test_level(Vec::new());
        level.set_terrain(Some(GroundField::new(hf.clone())));

        let mut compared = 0;
        let mut hits = 0;
        for i in 0..60 {
            // 0.05..3.00: every ray enters below the ridge crest.
            let y = 0.05 + i as f32 * 0.05;
            for dir in [
                Vec3::new(1.0, 0.0, 0.35),
                Vec3::new(1.0, 0.0, -0.6),
                Vec3::new(1.0, 0.02, 0.1),
            ] {
                let o = Vec3::new(-5.5, y, -5.5);
                let max_dist = 40.0;
                let want = hf.raycast(&Ray::new(o, dir).with_max_distance(max_dist));
                let got = raycast_level(&level, o, dir, max_dist);
                match (got, want) {
                    (None, None) => {}
                    (Some(g), Some(w)) => {
                        assert!(
                            (g.t - w.distance).abs() < 2.0e-3,
                            "ridge distance {} vs {} at y={y} dir={dir:?}",
                            g.t,
                            w.distance
                        );
                        hits += 1;
                    }
                    (g, w) => panic!("ridge hit/miss diverged: {g:?} vs {w:?} at y={y} dir={dir:?}"),
                }
                compared += 1;
            }
        }
        assert_eq!(compared, 180, "the whole fan must be compared");
        assert!(hits > 20, "the ridge should block much of the fan, hit {hits}");
    }

    /// F10: spawn resolution converges — the terrain lift runs **inside** the
    /// push-out loop, so a lift that lands inside a solid is pushed out again
    /// and the terrain under the *new* XZ is re-checked.
    ///
    /// The scene is built so the two halves of the fix are separately visible:
    /// `A` ejects the spawn point horizontally onto rising ground, that ground
    /// is higher than the bottom of `B`, and `B` straddles the landing spot.
    /// With the lift applied once after the loop (the pre-fix shape) the point
    /// ends up embedded in `B`.
    #[test]
    fn resolve_spawn_lands_clear_of_solids_and_terrain() {
        // Ground rising towards +x: 0.0 at x=-4, half a metre per sample.
        let res = 9usize;
        let origin = Vec3::new(-4.0, 0.0, -4.0);
        let mut heights = Vec::with_capacity(res * res);
        for _iz in 0..res {
            for ix in 0..res {
                heights.push(ix as f32 * 0.5);
            }
        }
        let mut level = test_level(vec![
            // Contains the requested spawn point.
            BoxCollider::solid(Vec3::new(1.0, 1.0, 0.0), Vec3::new(1.5, 1.0, 1.5)),
            // Sits over the ground on the side `A` pushes towards.
            BoxCollider::solid(Vec3::new(-1.0, 2.5, 0.0), Vec3::new(1.5, 1.0, 1.5)),
        ]);
        level.set_terrain(Some(GroundField::new(Heightfield::new(
            origin, res, 1.0, heights,
        ))));

        let p = resolve_spawn(&level, Vec3::new(1.0, 0.5, 0.0));
        assert!(p.x.is_finite() && p.y.is_finite() && p.z.is_finite(), "{p:?}");
        assert!(
            !point_in_solid(&level, p),
            "spawn resolved inside geometry: {p:?}"
        );
        let ground = level
            .terrain_height(p.x, p.z)
            .expect("the spawned point must stand on terrain");
        assert!(p.y >= ground, "spawn sank below ground: {p:?} < {ground}");

        // A point already clear of every solid stays where it is.
        let clear = Vec3::new(3.0, 4.0, 3.0);
        assert_eq!(resolve_spawn(&level, clear), clear);

        // A point under the terrain on open ground is lifted exactly onto it.
        let buried = Vec3::new(2.0, -5.0, 2.0);
        let lifted = resolve_spawn(&level, buried);
        assert!((lifted.y - level.terrain_height(2.0, 2.0).unwrap()).abs() < 1.0e-5);
        assert!((lifted.x - buried.x).abs() < 1.0e-6 && (lifted.z - buried.z).abs() < 1.0e-6);
    }

    /// A door top is not a stance surface while the door is closed: the point
    /// probe must report the floor under an actor, not the closed door standing
    /// over it.
    ///
    /// The pair is deliberate — same box, same position; only the tag differs.
    /// `Door` (closed) is not walkable-on, `OpenDoor` (what `open_vault` retags
    /// it to) is.
    #[test]
    fn a_door_top_is_not_ground() {
        let door = BoxCollider {
            tag: ColliderTag::Door,
            ..BoxCollider::solid(Vec3::new(0.0, 1.8, 0.0), Vec3::new(1.5, 1.5, 0.5))
        };
        let floor = BoxCollider::floor(Vec3::new(0.0, -0.1, 0.0), Vec3::new(4.0, 0.1, 4.0));
        let closed = test_level(vec![door.clone(), floor.clone()]);
        let at = Vec3::new(0.0, 3.0, 0.0);
        assert_eq!(
            closed.ground_height(at, 0.5),
            Some(0.0),
            "the closed door top must not be a stance surface"
        );

        // Once the script opens the door the collider is an `OpenDoor`, and its
        // top is a real surface again.
        let opened = test_level(vec![
            BoxCollider {
                tag: ColliderTag::OpenDoor,
                ..door
            },
            floor,
        ]);
        assert_eq!(opened.ground_height(at, 0.5), Some(3.3));
    }

    /// A tall wall is not a staircase: brushing it while falling must not
    /// teleport the capsule onto its top, and jumping beside it must not yank
    /// the capsule down below its bottom. A `Solid` may only move the capsule
    /// vertically when the capsule actually reached its face this step or the
    /// overlap is within one climbable step.
    #[test]
    fn a_tall_solid_wall_is_not_a_vertical_teleport() {
        let level = test_level(vec![BoxCollider::solid(
            Vec3::new(0.0, 2.0, 0.0),
            Vec3::new(0.5, 2.0, 5.0),
        )]);
        let wall = &level.colliders[0];
        let (cmin, cmax) = (wall.min(), wall.max());

        // Falling with the feet inside the wall's Y span: no lift to its top.
        let mut falling = Capsule::new(Vec3::new(-0.84, 1.5, 0.0), 0.35, 1.8);
        let res = move_capsule(&level, &mut falling, Vec3::new(0.0, -0.1, 0.0));
        approx(falling.feet.y, 1.4);
        assert!(!res.grounded, "the side of a wall is not ground");
        // ...and the horizontal passes still push the capsule out of it.
        assert!(res.hit_wall);
        assert!(falling.feet.x + falling.radius <= cmin.x + 1.0e-5);

        // Jumping beside it: no yank down to the wall bottom either.
        let mut jumping = Capsule::new(Vec3::new(-0.84, 0.0, 0.0), 0.35, 1.8);
        let res = move_capsule(&level, &mut jumping, Vec3::new(0.0, 0.5, 0.0));
        approx(jumping.feet.y, 0.5);
        assert!(!res.hit_ceiling, "a wall's side is not a ceiling");

        // A low solid whose box starts below the ground is still a step.
        let low = test_level(vec![BoxCollider::solid(
            Vec3::new(0.0, 0.1, 0.0),
            Vec3::new(5.0, 0.2, 5.0),
        )]);
        let mut stepping = Capsule::new(Vec3::new(0.0, 0.0, 0.0), 0.35, 1.8);
        let res = move_capsule(&low, &mut stepping, Vec3::new(0.0, -0.01, 0.0));
        approx(stepping.feet.y, 0.3);
        assert!(res.grounded);

        // Falling onto the wall top from above still lands: it was crossed.
        let mut drop = Capsule::new(Vec3::new(0.0, 4.2, 0.0), 0.35, 1.8);
        let res = move_capsule(&level, &mut drop, Vec3::new(0.0, -0.3, 0.0));
        approx(drop.feet.y, cmax.y);
        assert!(res.grounded);
    }

    /// A tiny but valid heightfield cell still produces a hit. Its triangle
    /// determinant is ~cell² (1e-40 at cell 1e-20), whose f32 reciprocal
    /// overflows even though the barycentric quotients are representable;
    /// dividing in f64 keeps the hit.
    #[test]
    fn terrain_raycast_hits_a_tiny_cell() {
        let mut level = test_level(Vec::new());
        level.set_terrain(Some(GroundField::new(Heightfield::flat(
            Vec3::ZERO,
            4,
            1.0e-20,
            0.0,
        ))));
        let hit = raycast_level(&level, Vec3::new(0.5e-20, 1.0, 0.5e-20), Vec3::DOWN, 10.0)
            .expect("a tiny cell is still a surface");
        approx(hit.t, 1.0);
        approx(hit.point.y, 0.0);
        assert_eq!(hit.normal, Vec3::UP);
    }

    /// A poisoned capsule or delta is rejected whole: the axis passes would
    /// otherwise write a half-updated pose (a finite Y next to a NaN X).
    #[test]
    fn move_capsule_rejects_non_finite_inputs() {
        let level = test_level(vec![BoxCollider::solid(Vec3::ZERO, Vec3::splat(1.0))]);
        let cases = [
            (
                Capsule::new(Vec3::new(f32::NAN, 1.0, 0.0), 0.35, 1.8),
                Vec3::new(0.1, -0.1, 0.0),
            ),
            (
                Capsule::new(Vec3::new(0.0, f32::INFINITY, 0.0), 0.35, 1.8),
                Vec3::ZERO,
            ),
            (
                Capsule::new(Vec3::ZERO, 0.35, 1.8),
                Vec3::new(f32::NAN, 0.0, 0.0),
            ),
            (Capsule::new(Vec3::ZERO, f32::NAN, 1.8), Vec3::ZERO),
        ];
        for (mut cap, delta) in cases {
            let before = cap.feet;
            let res = move_capsule(&level, &mut cap, delta);
            // Bit comparison: the poisoned component is NaN, and NaN != NaN.
            assert_eq!(
                (cap.feet.x.to_bits(), cap.feet.y.to_bits(), cap.feet.z.to_bits()),
                (before.x.to_bits(), before.y.to_bits(), before.z.to_bits()),
                "capsule moved by a poisoned input"
            );
            assert!(!res.grounded && !res.hit_wall && !res.hit_ceiling);
        }
    }

    /// The public slab test rejects non-finite rays instead of fabricating a
    /// `t = 0` hit: NaN comparisons in the min/max chain are silently dropped.
    #[test]
    fn ray_aabb_rejects_non_finite_inputs() {
        let (bmin, bmax) = (Vec3::splat(-1.0), Vec3::splat(1.0));
        assert!(ray_aabb(Vec3::new(f32::NAN, 0.0, 0.0), Vec3::RIGHT, bmin, bmax, 10.0).is_none());
        assert!(ray_aabb(Vec3::ZERO, Vec3::new(f32::NAN, 0.0, 0.0), bmin, bmax, 10.0).is_none());
        assert!(ray_aabb(Vec3::ZERO, Vec3::RIGHT, bmin, bmax, f32::NAN).is_none());
        assert!(ray_aabb(Vec3::ZERO, Vec3::RIGHT, bmin, bmax, -1.0).is_none());

        let (t, normal) = ray_aabb(Vec3::new(-5.0, 0.0, 0.0), Vec3::RIGHT, bmin, bmax, 10.0)
            .expect("a finite ray still hits");
        approx(t, 4.0);
        assert_eq!(normal, Vec3::new(-1.0, 0.0, 0.0));
    }

    /// `dist_xz` is a 2D helper but must not overflow: coordinates near the
    /// f32 range are still a finite distance apart.
    #[test]
    fn dist_xz_survives_huge_coordinates() {
        let d = dist_xz(Vec3::new(1.0e38, 0.0, 0.0), Vec3::new(-1.0e38, 0.0, 0.0));
        assert!(d.is_finite(), "huge distance overflowed to {d}");
        assert!((d / 2.0e38 - 1.0).abs() < 1.0e-3, "{d}");
        approx(dist_xz(Vec3::new(3.0, 9.0, 4.0), Vec3::ZERO), 5.0);
    }

    /// A finite delta that overflows the position sum inside the sweep keeps
    /// the last good pose instead of storing ∞.
    #[test]
    fn move_capsule_keeps_the_pose_when_the_sweep_overflows() {
        let level = test_level(vec![BoxCollider::solid(Vec3::ZERO, Vec3::splat(1.0))]);
        let mut cap = Capsule::new(Vec3::new(f32::MAX, 0.0, 0.0), 0.35, 1.8);
        let before = cap.feet;
        let res = move_capsule(&level, &mut cap, Vec3::new(f32::MAX, 0.0, 0.0));
        assert_eq!(cap.feet, before);
        assert!(!res.grounded && !res.hit_wall && !res.hit_ceiling);
    }

    /// Sight and fire agree with walkability: a closed door stops a ray, the
    /// same collider opened by the script (`OpenDoor`) does not, a wall always
    /// does, and a `Floor` (ground, not cover) never does.
    #[test]
    fn an_opened_door_does_not_block_sight_or_fire() {
        let mut level = test_level(vec![BoxCollider {
            tag: ColliderTag::Door,
            ..BoxCollider::solid(Vec3::new(0.0, 1.5, 5.0), Vec3::new(1.5, 1.5, 0.2))
        }]);
        let from = Vec3::new(0.0, 1.5, 0.0);
        let dir = Vec3::new(0.0, 0.0, 10.0);
        let hit = raycast_level(&level, from, dir, 20.0).expect("a closed door blocks the shot");
        assert!((hit.t - 4.8).abs() < 1.0e-4, "closed door hit at {}", hit.t);

        // `mission::open_vault` retags the door; the doorway is now walkable and
        // must also stop blocking shots through it.
        level.colliders[0].tag = ColliderTag::OpenDoor;
        assert!(
            raycast_level(&level, from, dir, 20.0).is_none(),
            "the opened door still blocks the shot"
        );

        // A `Floor` is ground, not cover: furniture-height floor colliders do not
        // stop sight or fire either. That is the accepted trade-off, pinned here
        // so it cannot drift back without this failing.
        level.colliders[0].tag = ColliderTag::Floor;
        assert!(
            raycast_level(&level, from, dir, 20.0).is_none(),
            "a floor collider must not stop a shot"
        );

        // The wall case is unchanged.
        level.colliders[0].tag = ColliderTag::Solid;
        assert!(raycast_level(&level, from, dir, 20.0).is_some());
    }

    // -- residency ----------------------------------------------------------

    /// Restores the unfiltered view when dropped (even on a panic), so a
    /// failing test cannot leak its resident set into later tests that happen
    /// to run on the same thread.
    struct ResidentGuard;

    impl ResidentGuard {
        fn new() -> Self {
            clear_resident();
            Self
        }
    }

    impl Drop for ResidentGuard {
        fn drop(&mut self) {
            clear_resident();
        }
    }

    fn all_ids(level: &Level) -> Vec<u32> {
        (0..level.colliders.len() as u32).collect()
    }

    /// One round of every query as raw bits, so restored answers are compared
    /// exactly instead of with a tolerance.
    fn probe_scene(level: &Level) -> Vec<u64> {
        let mut rng = Rng::new(0x0A11CE);
        let mut out = Vec::new();
        for _ in 0..8 {
            let at = Vec3::new(
                rng.range(-20.0, 20.0),
                rng.range(-1.0, 4.0),
                rng.range(-20.0, 20.0),
            );
            match ground_below(level, at + Vec3::new(0.0, 3.0, 0.0), 5.0) {
                Some(h) => {
                    out.push(1);
                    out.push(h.to_bits() as u64);
                }
                None => out.push(0),
            }
            match raycast_level(level, at, Vec3::new(1.0, 0.2, 0.3), 30.0) {
                Some(hit) => {
                    out.push(1);
                    for v in [
                        hit.t,
                        hit.point.x,
                        hit.point.y,
                        hit.point.z,
                        hit.normal.x,
                        hit.normal.y,
                        hit.normal.z,
                    ] {
                        out.push(v.to_bits() as u64);
                    }
                }
                None => out.push(0),
            }
            let mut cap = Capsule::new(at, 0.35, 1.8);
            let res = move_capsule(level, &mut cap, Vec3::new(0.1, -0.2, 0.15));
            for v in [cap.feet.x, cap.feet.y, cap.feet.z] {
                out.push(v.to_bits() as u64);
            }
            out.push(res.hit_wall as u64);
            out.push(res.hit_ceiling as u64);
            out.push(res.grounded as u64);
            match res.ground {
                Some(g) => {
                    out.push(1);
                    out.push(g.to_bits() as u64);
                }
                None => out.push(0),
            }
        }
        out
    }

    /// A collider in a non-resident sector is not swept into, not raycast and
    /// not probed; a resident one is, and re-installing it restores the answer.
    #[test]
    fn resident_filter_gates_capsule_raycast_and_ground() {
        let near = BoxCollider::solid(Vec3::new(0.0, 1.0, 0.0), Vec3::new(1.0, 1.0, 1.0));
        let far = BoxCollider::solid(Vec3::new(50.0, 1.0, 0.0), Vec3::new(1.0, 1.0, 1.0));
        let level = test_level(vec![near, far]);
        let _guard = ResidentGuard::new();

        let probe = |x: f32| ground_below(&level, Vec3::new(x, 5.0, 0.0), 10.0);
        let ray = || raycast_level(&level, Vec3::new(-10.0, 1.0, 0.0), Vec3::RIGHT, 100.0);
        let walk = |x: f32| {
            let mut cap = Capsule::new(Vec3::new(x, 0.0, 0.0), 0.35, 1.8);
            let res = move_capsule(&level, &mut cap, Vec3::new(4.5, 0.0, 0.0));
            (cap.feet.x, res.hit_wall)
        };

        install_colliders(&level, &[0, 1]);
        assert_eq!(probe(0.0), Some(2.0));
        assert_eq!(probe(50.0), Some(2.0));
        approx(ray().expect("near wall blocks").t, 9.0);
        let (x, hit) = walk(-5.0);
        approx(x, -1.35);
        assert!(hit);

        // Only the far collider resident: the near one disappears everywhere.
        install_colliders(&level, &[1]);
        assert_eq!(probe(0.0), None);
        assert_eq!(probe(50.0), Some(2.0));
        approx(ray().expect("far wall blocks").t, 59.0);
        let (x, hit) = walk(-5.0);
        approx(x, -0.5);
        assert!(!hit);

        // No collider resident: no collider answers at all.
        install_colliders(&level, &[]);
        assert_eq!(probe(50.0), None);
        assert!(ray().is_none());
        let (x, _) = walk(-5.0);
        approx(x, -0.5);

        // Re-installing the collider restores the original answers.
        install_colliders(&level, &[0, 1]);
        assert_eq!(probe(0.0), Some(2.0));
        approx(ray().expect("near wall blocks").t, 9.0);
        let (x, hit) = walk(-5.0);
        approx(x, -1.35);
        assert!(hit);
    }

    /// Several residency transitions on a random scene always restore the exact
    /// unfiltered answers (raw bits), and a full install matches the unfiltered
    /// index field for field.
    #[test]
    fn re_residency_restores_the_old_answers_exactly() {
        let mut rng = Rng::new(0x51DE5E7);
        let level = random_scene(&mut rng, 48, 20.0);
        let _guard = ResidentGuard::new();

        let baseline = probe_scene(&level);
        install_colliders(&level, &[0, 1, 2, 3]);
        probe_scene(&level);
        install_colliders(&level, &[0]);
        probe_scene(&level);
        install_colliders(&level, &all_ids(&level));
        assert_eq!(
            probe_scene(&level),
            baseline,
            "the full set must restore the unfiltered answers bit for bit"
        );

        let plain = ColliderGrid::build(&level, collider_fingerprint(&level));
        let all = all_ids(&level);
        let filtered =
            ColliderGrid::build_from(&level, Some(all.as_slice()), collider_fingerprint(&level));
        assert_eq!(plain.min_x.to_bits(), filtered.min_x.to_bits());
        assert_eq!(plain.min_z.to_bits(), filtered.min_z.to_bits());
        assert_eq!(plain.nx, filtered.nx);
        assert_eq!(plain.nz, filtered.nz);
        assert_eq!(plain.starts, filtered.starts);
        assert_eq!(plain.items, filtered.items);
        assert_eq!(plain.visible, filtered.visible);
    }

    /// Residency is part of the LOS memo key: hiding or restoring a collider
    /// changes `level_collision_revision`, even when the LOS answer happens to
    /// stay the same, so a memo can never serve an answer from before the
    /// sector change.
    #[test]
    fn residency_changes_invalidate_the_los_memo() {
        let from = Vec3::new(0.0, 1.0, 0.0);
        let to = Vec3::new(0.0, 1.0, 10.0);
        let wall = BoxCollider::solid(Vec3::new(0.0, 1.0, 5.0), Vec3::new(2.0, 1.0, 0.5));
        let floor = BoxCollider::floor(Vec3::new(0.0, 0.0, 0.0), Vec3::new(5.0, 0.1, 5.0));
        let level = test_level(vec![wall, floor]);
        let _guard = ResidentGuard::new();

        install_colliders(&level, &[0, 1]);
        let both = level_collision_revision(&level);
        assert!(!crate::weapons::has_los(&level, from, to));

        // Hiding the wall flips the answer and the key.
        install_colliders(&level, &[1]);
        let no_wall = level_collision_revision(&level);
        assert_ne!(both, no_wall, "hiding a collider must change the LOS key");
        assert!(crate::weapons::has_los(&level, from, to));

        // Restoring it restores both.
        install_colliders(&level, &[0, 1]);
        let restored = level_collision_revision(&level);
        assert_ne!(no_wall, restored);
        assert!(!crate::weapons::has_los(&level, from, to));

        // Hiding the floor keeps the answer but must still change the key.
        install_colliders(&level, &[0]);
        let no_floor = level_collision_revision(&level);
        assert_ne!(
            restored, no_floor,
            "a non-cover collider still changes residency"
        );
        assert!(!crate::weapons::has_los(&level, from, to));

        // `set_resident` advances the revision immediately, before any query.
        let before = collision_revision();
        set_resident(&[1]);
        assert_ne!(before, collision_revision());
    }

    /// Duplicate and out-of-range handles are harmless, an empty resident set
    /// hides every collider while terrain still answers, and clearing restores
    /// the level.
    #[test]
    fn resident_ids_are_sanitized_and_an_empty_set_still_answers_terrain() {
        let mut level = test_level(vec![
            BoxCollider::floor(Vec3::new(0.0, 1.0, 0.0), Vec3::new(1.0, 0.5, 1.0)),
            BoxCollider::floor(Vec3::new(5.0, 1.0, 0.0), Vec3::new(1.0, 0.5, 1.0)),
        ]);
        level.set_terrain(Some(GroundField::new(Heightfield::flat(
            Vec3::ZERO,
            11,
            1.0,
            0.25,
        ))));
        let _guard = ResidentGuard::new();

        // Duplicates and ids past the end are harmless.
        install_colliders(&level, &[0, 0, 99]);
        assert_eq!(ground_below(&level, Vec3::new(0.0, 5.0, 0.0), 10.0), Some(1.5));
        assert_eq!(ground_below(&level, Vec3::new(5.0, 5.0, 0.0), 10.0), Some(0.25));

        // An empty resident set hides every collider; terrain still answers.
        install_colliders(&level, &[]);
        assert_eq!(ground_below(&level, Vec3::new(0.0, 5.0, 0.0), 10.0), Some(0.25));
        let mut cap = Capsule::new(Vec3::new(8.0, 0.3, 8.0), 0.35, 1.8);
        let res = move_capsule(&level, &mut cap, Vec3::new(0.0, -0.1, 0.0));
        assert!(res.grounded, "terrain must still carry the capsule");
        approx(cap.feet.y, 0.25);

        // Clearing restores every collider.
        clear_resident();
        assert_eq!(ground_below(&level, Vec3::new(5.0, 5.0, 0.0), 10.0), Some(1.5));
    }

    /// The direct scans answer from the same resident set as the indexed
    /// queries.
    #[test]
    fn resident_filter_applies_to_direct_scans_too() {
        let level = test_level(vec![BoxCollider::solid(Vec3::ZERO, Vec3::splat(1.0))]);
        let _guard = ResidentGuard::new();
        let inside = Vec3::new(0.5, 0.0, 0.0);

        install_colliders(&level, &[0]);
        assert!(point_in_solid(&level, inside));
        assert_ne!(resolve_spawn(&level, inside), inside);

        install_colliders(&level, &[]);
        assert!(!point_in_solid(&level, inside));
        assert_eq!(resolve_spawn(&level, inside), inside);

        install_colliders(&level, &[0]);
        assert!(point_in_solid(&level, inside));
    }
}
