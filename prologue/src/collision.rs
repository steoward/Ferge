//! Capsule-vs-AABB collision, ground queries and level raycasts.
//!
//! The engine's `ow_physics` world is not used for the mission: it is a broad
//! framework without a solved narrowphase step. Everything here is direct
//! geometry so the 60 Hz loop stays flat.
//!
//! Level-wide queries ([`move_capsule`], [`ground_below`], [`raycast_level`])
//! go through a bucketed XZ index of the colliders. The index is cached per
//! thread and validated against a fingerprint of `Level::colliders`, so it
//! rebuilds automatically when the collider list changes (count, geometry or
//! tags, including the vault-door tag flip). When the index cannot be built
//! every query falls back to a linear scan.

use std::cell::{Cell, RefCell};

use ow_math::Vec3;
use ow_physics::Heightfield;

use crate::level::{BoxCollider, ColliderTag, Level};

/// Edge length of one spatial-index cell, in metres.
const GRID_CELL: f32 = 4.0;
/// Colliders are grown by this much when inserted so inclusive boundary tests
/// (such as `ground_below`'s point containment) still find them.
const GRID_PAD: f32 = 1e-3;
/// Upper bound on grid resolution. Real levels are a few hundred metres wide,
/// so this is only a guard against pathological data; queries stay correct
/// when it clamps, they just see more candidates per cell.
const MAX_GRID_CELLS_PER_AXIS: usize = 512;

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

/// Bucketed XZ index over `Level::colliders`, stored as a compressed grid:
/// `starts[cell]..starts[cell + 1]` slices `items` for that cell.
#[derive(Default)]
struct ColliderGrid {
    min_x: f32,
    min_z: f32,
    nx: usize,
    nz: usize,
    starts: Vec<u32>,
    items: Vec<u32>,
    collider_count: usize,
    /// Fingerprint of the collider list this grid was built from.
    fingerprint: u64,
}

impl ColliderGrid {
    /// An empty grid means "no acceleration available": every query falls
    /// back to iterating all colliders.
    fn is_empty(&self) -> bool {
        self.nx == 0 || self.nz == 0
    }

    fn build(level: &Level, fingerprint: u64) -> Self {
        let count = level.colliders.len();
        let mut min_x = f32::INFINITY;
        let mut min_z = f32::INFINITY;
        let mut max_x = f32::NEG_INFINITY;
        let mut max_z = f32::NEG_INFINITY;
        for c in &level.colliders {
            let (cmin, cmax) = (c.min(), c.max());
            min_x = min_x.min(cmin.x);
            min_z = min_z.min(cmin.z);
            max_x = max_x.max(cmax.x);
            max_z = max_z.max(cmax.z);
        }
        if count == 0
            || !(min_x.is_finite() && min_z.is_finite() && max_x.is_finite() && max_z.is_finite())
        {
            return Self {
                collider_count: count,
                fingerprint,
                ..Self::default()
            };
        }

        min_x -= GRID_PAD;
        min_z -= GRID_PAD;
        max_x += GRID_PAD;
        max_z += GRID_PAD;
        let nx = (((max_x - min_x) / GRID_CELL).ceil() as usize + 1)
            .clamp(1, MAX_GRID_CELLS_PER_AXIS);
        let nz = (((max_z - min_z) / GRID_CELL).ceil() as usize + 1)
            .clamp(1, MAX_GRID_CELLS_PER_AXIS);
        let cells = nx * nz;

        // Count, prefix-sum, then fill: no per-cell Vec allocations.
        let mut counts = vec![0u32; cells];
        for c in &level.colliders {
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
        let mut total = 0u32;
        starts.push(0);
        for &count in &counts {
            total += count;
            starts.push(total);
        }
        let mut cursor = starts[..cells].to_vec();
        let mut items = vec![0u32; total as usize];
        for (index, c) in level.colliders.iter().enumerate() {
            let (cmin, cmax) = (c.min(), c.max());
            let (x0, x1) = cell_span(cmin.x - GRID_PAD, cmax.x + GRID_PAD, min_x, nx);
            let (z0, z1) = cell_span(cmin.z - GRID_PAD, cmax.z + GRID_PAD, min_z, nz);
            for z in z0..=z1 {
                for x in x0..=x1 {
                    let slot = &mut cursor[z * nx + x];
                    items[*slot as usize] = index as u32;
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
            collider_count: count,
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
                let start = self.starts[cell] as usize;
                let end = self.starts[cell + 1] as usize;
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

    /// Collects every collider in the grid.
    fn collect_all(&self, out: &mut Vec<u32>) {
        out.clear();
        out.extend(0..self.collider_count as u32);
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
            let from = self.starts[cell] as usize;
            let to = self.starts[cell + 1] as usize;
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

/// Cell range `[lo, hi]` covered by a coordinate span, clamped to the grid.
fn cell_span(lo: f32, hi: f32, origin: f32, cells: usize) -> (usize, usize) {
    let inv = 1.0 / GRID_CELL;
    let a = (((lo - origin) * inv).floor().max(0.0) as usize).min(cells - 1);
    let b = (((hi - origin) * inv).floor().max(0.0) as usize).min(cells - 1);
    (a.min(b), a.max(b))
}

thread_local! {
    /// One grid per thread; the mission runs all collision on one thread.
    static COLLIDER_CACHE: RefCell<Option<ColliderGrid>> = const { RefCell::new(None) };
    /// Bumped whenever the cached grid is rebuilt or explicitly dropped.
    static GRID_REVISION: Cell<u64> = const { Cell::new(0) };
    /// Reused candidate buffer so queries stay allocation-free after warm-up.
    static QUERY_SCRATCH: RefCell<Vec<u32>> = const { RefCell::new(Vec::new()) };
}

/// FNV-1a over everything that can affect collision: collider order, count,
/// geometry, tags and ids, plus the terrain revision and a cheap terrain
/// signature. Equal fingerprints guarantee an identical grid and identical
/// raycast/capsule/ground results.
fn collider_fingerprint(level: &Level) -> u64 {
    const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
    const FNV_PRIME: u64 = 0x0000_0100_0000_01b3;
    let mut hash = FNV_OFFSET;
    let mut mix = |value: u64| {
        hash ^= value;
        hash = hash.wrapping_mul(FNV_PRIME);
    };
    mix(level.colliders.len() as u64);
    for c in &level.colliders {
        for v in [c.center.x, c.center.y, c.center.z, c.half.x, c.half.y, c.half.z] {
            mix(v.to_bits() as u64);
        }
        mix(c.tag as u64);
        mix(c.id as u64);
    }
    // The heightfield feeds ground probes and raycasts, so it is part of the
    // collision state. `terrain_revision` changes whenever it is replaced
    // through the Level API; the shape/samples guard against a stale revision
    // after a direct field write.
    mix(level.terrain_revision);
    match &level.terrain {
        Some(t) => {
            mix(1);
            mix(t.origin.x.to_bits() as u64);
            mix(t.origin.z.to_bits() as u64);
            mix(t.resolution as u64);
            mix(t.cell_size.to_bits() as u64);
            if !t.heights.is_empty() {
                let last = t.heights.len() - 1;
                for i in [0, last / 2, last] {
                    mix(t.heights[i].to_bits() as u64);
                }
            }
        }
        None => mix(0),
    }
    hash
}

/// Runs `f` with the up-to-date spatial index for `level` and a scratch buffer.
///
/// The index is rebuilt only when the collider fingerprint changed, so the
/// expensive bucketing happens once per level version.
fn with_index<R>(level: &Level, f: impl FnOnce(&ColliderGrid, &mut Vec<u32>) -> R) -> R {
    let fingerprint = collider_fingerprint(level);
    COLLIDER_CACHE.with(|cache| {
        let stale = cache
            .borrow()
            .as_ref()
            .is_none_or(|grid| grid.fingerprint != fingerprint);
        if stale {
            *cache.borrow_mut() = Some(ColliderGrid::build(level, fingerprint));
            GRID_REVISION.with(|revision| revision.set(revision.get().wrapping_add(1)));
        }
        let cached = cache.borrow();
        let grid = cached.as_ref().expect("collision index was just built");
        QUERY_SCRATCH.with(|scratch| f(grid, &mut scratch.borrow_mut()))
    })
}

/// Monotonic revision of this thread's collision index.
///
/// Changes whenever the cached index is rebuilt because the collider set
/// changed, or when [`invalidate_collision_index`] is called. Actor AI uses it
/// to key line-of-sight caches without inspecting the level.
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
// Capsule movement
// ---------------------------------------------------------------------------

/// Moves `capsule` by `delta`, resolving penetration against solid colliders.
///
/// Resolution keeps the historical per-axis semantics in the order Y → X → Z,
/// which stays stable for wall sliding and avoids tunnelling at the mission's
/// speeds (max ~9 m/s at 60 Hz = 15 cm per step). The broad phase runs once
/// for the whole move; the three axis passes then share that candidate list.
pub fn move_capsule(level: &Level, capsule: &mut Capsule, delta: Vec3) -> MoveResult {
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

    // Short probe used to report "standing on something".
    if !res.grounded && delta.y <= 0.0 {
        res.grounded = ground_height(level, candidates, cap.feet, 0.08).is_some();
    }
    // Ground height used by Actor::integrate to stay on the floor.
    res.ground = ground_height(level, candidates, cap.feet + Vec3::new(0.0, 0.2, 0.0), 0.5);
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
    capsule.feet.y += delta.y;
    for &index in candidates {
        let c = &level.colliders[index as usize];
        if !matches!(c.tag, ColliderTag::Solid | ColliderTag::Floor) {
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
        if delta.y <= 0.0 {
            // Landing on top
            if cmin_y < cmax.y && cmin_y > cmin.y {
                capsule.feet.y = cmax.y;
                res.grounded = true;
            }
        } else {
            // Head bump
            if cmax_y > cmin.y && cmax_y < cmax.y + 0.5 {
                capsule.feet.y = cmin.y - capsule.height;
                res.hit_ceiling = true;
            }
        }
    }

    // --- Heightfield ---
    // The terrain is the ground surface; resolve the capsule up onto it like a
    // floor so slopes carry the actor instead of letting it sink in.
    if let Some(h) = level.terrain_height(capsule.feet.x, capsule.feet.z) {
        if capsule.feet.y < h {
            capsule.feet.y = h;
            if delta.y <= 0.0 {
                res.grounded = true;
            }
        }
    }

    // --- X ---
    capsule.feet.x += delta.x;
    span.observe(capsule);
    for &index in candidates {
        let c = &level.colliders[index as usize];
        if c.tag != ColliderTag::Solid {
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
        if c.tag != ColliderTag::Solid {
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
    let mut best: Option<f32> = None;
    for &index in candidates {
        let c = &level.colliders[index as usize];
        if !matches!(c.tag, ColliderTag::Solid | ColliderTag::Floor) {
            continue;
        }
        let (cmin, cmax) = (c.min(), c.max());
        if from.x < cmin.x || from.x > cmax.x || from.z < cmin.z || from.z > cmax.z {
            continue;
        }
        if cmax.y <= from.y + step {
            best = Some(best.map_or(cmax.y, |b: f32| b.max(cmax.y)));
        }
    }
    // The heightfield carries ground where no collider does (slopes, terrain
    // outside the collider set); it never hides a higher collider floor.
    if let Some(h) = level.terrain_height(from.x, from.z) {
        if h <= from.y + step {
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
pub fn raycast_level(level: &Level, origin: Vec3, dir: Vec3, max_dist: f32) -> Option<RayHit> {
    with_index(level, |grid, candidates| {
        grid.collect_ray(origin, dir, max_dist, candidates);
        let mut best = raycast_candidates(level, candidates, origin, dir, max_dist);
        if let Some(terrain) = &level.terrain {
            if let Some(hit) = raycast_terrain(terrain, origin, dir, max_dist) {
                if best.is_none_or(|b| hit.t < b.t) {
                    best = Some(hit);
                }
            }
        }
        best
    })
}

/// First terrain crossing along the ray, found by marching at half-cell steps
/// and bisecting the crossing.
///
/// This deliberately avoids [`Heightfield::raycast`]: that recomputes the
/// field's full AABB (a scan over every sample) per ray, which is too costly
/// for per-frame line-of-sight queries. Marching costs O(distance / step)
/// constant-time height lookups instead.
fn raycast_terrain(
    terrain: &Heightfield,
    origin: Vec3,
    dir: Vec3,
    max_dist: f32,
) -> Option<RayHit> {
    let len = dir.length();
    if !len.is_finite() || len < 1.0e-9 {
        return None;
    }
    let dir = dir / len;
    // Finite ranges are the norm (weapon range, camera distance, LOS span).
    // For an unbounded ray, clip to the field's AABB first; `bounds` is a full
    // scan, so it is only paid on that rare path.
    let limit = if max_dist.is_finite() {
        max_dist
    } else {
        let bounds = terrain.bounds();
        // `ray_aabb` reports entry + normal; the diagonal past entry is a safe
        // upper bound for leaving the field.
        ray_aabb(origin, dir, bounds.min, bounds.max, f32::MAX)?.0
            + (bounds.max - bounds.min).length()
    };
    let step = (terrain.cell_size * 0.5).clamp(0.1, 1.0);
    let inside = |p: Vec3| terrain.height_at(p.x, p.z).is_some_and(|h| p.y <= h);

    let mut prev = 0.0f32;
    let mut t = 0.0f32;
    while t <= limit {
        if inside(origin + dir * t) {
            let mut lo = prev;
            let mut hi = t;
            for _ in 0..12 {
                let mid = (lo + hi) * 0.5;
                if inside(origin + dir * mid) {
                    hi = mid;
                } else {
                    lo = mid;
                }
            }
            let point = origin + dir * hi;
            let mut normal = terrain.normal_at(point.x, point.z).unwrap_or(Vec3::UP);
            if normal.dot(&dir) > 0.0 {
                normal = -normal;
            }
            return Some(RayHit { t: hi, point, normal });
        }
        prev = t;
        t += step;
    }
    None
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
pub fn ray_aabb(origin: Vec3, dir: Vec3, bmin: Vec3, bmax: Vec3, max_dist: f32) -> Option<(f32, Vec3)> {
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

    // Spherical caps
    for center in [a, b] {
        let oc = origin - center;
        let bq = oc.dot(&dir);
        let cq = oc.dot(&oc) - radius * radius;
        let disc = bq * bq - cq;
        if disc < 0.0 {
            continue;
        }
        let t = -bq - disc.sqrt();
        if t >= 0.0 && t <= max_dist {
            best = Some(best.map_or(t, |bt: f32| bt.min(t)));
        }
    }

    best
}

/// True when `point` is inside any solid collider or below the terrain.
pub fn point_in_solid(level: &Level, point: Vec3) -> bool {
    level
        .colliders
        .iter()
        .any(|c| c.tag == ColliderTag::Solid && c.contains(point, 0.0))
        || level
            .terrain_height(point.x, point.z)
            .is_some_and(|h| point.y < h)
}

/// Pushes a point out of the nearest solid (or up out of the terrain).
/// Used for actor spawns.
pub fn resolve_spawn(level: &Level, mut p: Vec3) -> Vec3 {
    for _ in 0..4 {
        let mut moved = false;
        for c in level.colliders.iter().filter(|c| c.tag == ColliderTag::Solid) {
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
        if !moved {
            break;
        }
    }
    if let Some(h) = level.terrain_height(p.x, p.z) {
        if p.y < h {
            p.y = h;
        }
    }
    p
}

/// Simple 2D distance helper used by trigger volumes.
pub fn dist_xz(a: Vec3, b: Vec3) -> f32 {
    ((a.x - b.x) * (a.x - b.x) + (a.z - b.z) * (a.z - b.z)).sqrt()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::level::LevelSource;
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
        let tag = match rng.next_u32() % 3 {
            0 => ColliderTag::Solid,
            1 => ColliderTag::Floor,
            _ => ColliderTag::Door,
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

        capsule.feet.y += delta.y;
        for c in level
            .colliders
            .iter()
            .filter(|c| matches!(c.tag, ColliderTag::Solid | ColliderTag::Floor))
        {
            if !overlaps_xz(capsule, c) {
                continue;
            }
            let (cmin, cmax) = (c.min(), c.max());
            let (cmin_y, cmax_y) = (capsule.feet.y, capsule.feet.y + capsule.height);
            if cmax_y <= cmin.y || cmin_y >= cmax.y {
                continue;
            }
            if delta.y <= 0.0 {
                if cmin_y < cmax.y && cmin_y > cmin.y {
                    capsule.feet.y = cmax.y;
                    res.grounded = true;
                }
            } else if cmax_y > cmin.y && cmax_y < cmax.y + 0.5 {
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
            res.grounded = ground_below_reference(level, capsule.feet, 0.08).is_some();
        }
        res
    }

    fn ground_below_reference(level: &Level, from: Vec3, step: f32) -> Option<f32> {
        let mut best: Option<f32> = None;
        for c in level
            .colliders
            .iter()
            .filter(|c| matches!(c.tag, ColliderTag::Solid | ColliderTag::Floor))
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
                    ground_below_reference(&level, want_cap.feet + Vec3::new(0.0, 0.2, 0.0), 0.5),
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
        use ow_physics::Heightfield;
        let res = 21usize;
        let origin = Vec3::new(-10.0, 0.0, -10.0);
        let mut heights = Vec::with_capacity(res * res);
        for _z in 0..res {
            for ix in 0..res {
                heights.push(ix as f32 * 0.5);
            }
        }
        let mut level = test_level(Vec::new());
        level.set_terrain(Some(Heightfield::new(origin, res, 1.0, heights)));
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
                if !matches!(c.tag, ColliderTag::Floor | ColliderTag::Solid) {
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
        approx(level.ground_height(0.0f32, 0.0f32).unwrap(), 5.0);
        approx(level.terrain_height(2.0, 0.0).unwrap(), 6.0);

        let n = level.ground_normal(0.0, 0.0).unwrap();
        approx(n.x, -0.5 / (1.25f32).sqrt());
        approx(n.y, 1.0 / (1.25f32).sqrt());
        approx(n.z, 0.0);
        assert!(n.y > 0.8, "slope normal should stay mostly up: {n:?}");

        // A capsule at the surface walking uphill gets the next height back.
        let mut cap = Capsule::new(Vec3::new(0.0, 5.0, 0.0), 0.35, 1.8);
        let res = move_capsule(&level, &mut cap, Vec3::new(0.5, -0.1, 0.0));
        assert!(res.grounded, "slope should count as ground");
        approx(res.ground.expect("ground reported"), 5.25);
        approx(cap.feet.y, 5.0);
    }

    #[test]
    fn terrain_carries_a_capsule_without_any_collider() {
        use ow_physics::Heightfield;
        let mut level = test_level(Vec::new());
        level.set_terrain(Some(Heightfield::flat(Vec3::ZERO, 11, 1.0, 2.0)));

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
        use ow_physics::Heightfield;
        let res = 21usize;
        let origin = Vec3::new(-10.0, 0.0, -10.0);
        let mut heights = Vec::with_capacity(res * res);
        for _z in 0..res {
            for ix in 0..res {
                heights.push(if ix >= 10 { 3.0 } else { 0.0 });
            }
        }
        let mut level = test_level(Vec::new());
        level.set_terrain(Some(Heightfield::new(origin, res, 1.0, heights)));

        let hit = raycast_level(&level, Vec3::new(-5.0, 1.0, 0.5), Vec3::RIGHT, 20.0)
            .expect("the hill should block the ray");
        assert!(hit.t > 3.5 && hit.t < 5.0, "hit at {}", hit.t);
        assert!(hit.normal.x < 0.0, "hill face should point back: {:?}", hit.normal);

        // Flattening the field clears the shot.
        level.set_terrain(Some(Heightfield::flat(origin, res, 1.0, 0.0)));
        assert!(raycast_level(&level, Vec3::new(-5.0, 1.0, 0.5), Vec3::RIGHT, 20.0).is_none());
    }

    #[test]
    fn terrain_replacement_invalidates_the_index_revision() {
        use ow_physics::Heightfield;
        let mut level = test_level(Vec::new());
        let before = level_collision_revision(&level);
        level.set_terrain(Some(Heightfield::flat(Vec3::ZERO, 4, 2.0, 1.0)));
        let after = level_collision_revision(&level);
        assert_ne!(before, after, "terrain change must bump the revision");
        approx(level.ground_height(1.0f32, 1.0f32).unwrap(), 1.0);
    }

    #[test]
    fn vault_door_tag_flip_invalidates_the_index_revision() {
        let mut level = Level::procedural();
        let before = level_collision_revision(&level);
        let mut flipped = 0;
        for c in &mut level.colliders {
            if c.tag == ColliderTag::Door {
                c.tag = ColliderTag::Floor;
                flipped += 1;
            }
        }
        assert!(flipped > 0, "procedural level has no door collider");
        let after = level_collision_revision(&level);
        assert_ne!(before, after, "door tag flip must invalidate the index");
    }
}
