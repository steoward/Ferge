//! Position-based (Verlet) cloth and rope simulation.
//!
//! RAGE ships dedicated cloth and rope stores (`fwClothStore`, rope world-state
//! packets). This module implements the same class of simulation in a compact
//! form: particles with implicit velocity, distance constraints solved
//! iteratively, pinning, wind/gravity, AABB collision and a one-dimensional
//! rope built from the same solver. It is deterministic for a fixed timestep
//! and has no external dependencies.

use ow_math::Vec3;

use crate::collider::AABB;

/// Maximum simulation substep, in seconds.
const MAX_SUBSTEP: f32 = 1.0 / 120.0;

/// Upper bound on substeps per update. The frame delta is clamped to
/// `MAX_SUBSTEP * MAX_SUBSTEPS` as well, so the cap never turns a huge delta
/// into a few oversized (unstable) substeps.
const MAX_SUBSTEPS: usize = 8;

/// Largest frame delta simulated by one update call, in seconds.
const MAX_FRAME_DT: f32 = MAX_SUBSTEP * MAX_SUBSTEPS as f32;

/// Colliders tested per vectorized lane group in the cloth collision scan.
/// Eight f32 lanes is two SSE registers (or one AVX register), so the
/// branchless containment test below vectorizes on every supported target.
const SCAN_LANES: usize = 8;

/// Collider count below which the scalar short-circuit scan beats a padded
/// lane group. Measured crossover on the reference host is around 32
/// colliders (`collider_scan_before_after`): the lane mask was up to ~1.35x
/// slower below 20 colliders and ~1.2-1.3x faster at 64.
const SCAN_MIN_COLLIDERS: usize = 32;

/// One lane group of expanded colliders in struct-of-arrays form. Every array
/// is a fixed-size lane vector, so the containment test indexes them with
/// constant bounds and no slice-bounds checks. Padding lanes hold an inverted
/// box (min +inf, max -inf) that can never contain a particle.
#[derive(Debug, Clone, Copy)]
struct ScanGroup {
    min_x: [f32; SCAN_LANES],
    min_y: [f32; SCAN_LANES],
    min_z: [f32; SCAN_LANES],
    max_x: [f32; SCAN_LANES],
    max_y: [f32; SCAN_LANES],
    max_z: [f32; SCAN_LANES],
}

impl ScanGroup {
    /// Empty group: every lane is padded with an inverted box.
    fn new() -> Self {
        Self {
            min_x: [f32::INFINITY; SCAN_LANES],
            min_y: [f32::INFINITY; SCAN_LANES],
            min_z: [f32::INFINITY; SCAN_LANES],
            max_x: [f32::NEG_INFINITY; SCAN_LANES],
            max_y: [f32::NEG_INFINITY; SCAN_LANES],
            max_z: [f32::NEG_INFINITY; SCAN_LANES],
        }
    }

    /// One bit per lane: set exactly when the particle is inside that lane's
    /// box, i.e. the same six comparisons as the scalar test, without
    /// short-circuit branches so the loop vectorizes.
    #[inline]
    fn mask(&self, position: Vec3) -> u32 {
        let mut mask = 0u32;
        for k in 0..SCAN_LANES {
            let inside = ((position.x >= self.min_x[k]) as u32)
                & ((position.x <= self.max_x[k]) as u32)
                & ((position.y >= self.min_y[k]) as u32)
                & ((position.y <= self.max_y[k]) as u32)
                & ((position.z >= self.min_z[k]) as u32)
                & ((position.z <= self.max_z[k]) as u32);
            mask |= inside << k;
        }
        mask
    }
}

/// Largest number of grid cells one collider may cover before the grid is
/// abandoned for that step. An oversized collider (a ground plane, a wall)
/// would otherwise register in millions of cells; the full lane scan is exact
/// and only costs what it cost before the index existed.
const GRID_MAX_CELLS_PER_COLLIDER: i128 = 1024;

/// Largest total number of cell entries (collider registrations) the grid may
/// hold. Beyond this the build and memory cost outweigh the scan it saves.
const GRID_MAX_ENTRIES: usize = 1 << 18;

/// Maps a world coordinate to a grid cell coordinate. Non-finite values map to
/// zero (NaN positions never match a collider anyway); extreme finite values
/// saturate instead of overflowing.
fn grid_axis(value: f32, inverse_cell_size: f32) -> i64 {
    if !value.is_finite() {
        return 0;
    }
    let scaled = value as f64 * inverse_cell_size as f64;
    if scaled <= i64::MIN as f64 {
        i64::MIN
    } else if scaled >= i64::MAX as f64 {
        i64::MAX
    } else {
        scaled.floor() as i64
    }
}

/// Number of cells in `[lo, hi]`, saturating. An inverted axis spans no cells.
fn cell_span(lo: (i64, i64, i64), hi: (i64, i64, i64)) -> i128 {
    let axis = |a: i64, b: i64| -> i128 { (b as i128 - a as i128 + 1).max(0) };
    axis(lo.0, hi.0)
        .saturating_mul(axis(lo.1, hi.1))
        .saturating_mul(axis(lo.2, hi.2))
}

/// Hash of a cell coordinate for the open-addressing table.
fn grid_hash(key: (i64, i64, i64), mask: usize) -> usize {
    let mut h = (key.0 as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15);
    h ^= (key.1 as u64).wrapping_mul(0xC2B2_AE3D_27D4_EB4F);
    h ^= (key.2 as u64).wrapping_mul(0x1656_67B1_9E37_79F9);
    h ^= h >> 29;
    h = h.wrapping_mul(0xBF58_476D_1CE4_E5B9);
    h ^= h >> 32;
    (h as usize) & mask
}

/// Allocation-free uniform hash grid over the expanded collider AABBs.
///
/// Each collider registers in every cell its expanded box overlaps, so a
/// particle is only ever tested against colliders registered in its own cell -
/// a superset of the colliders that can contain it. Cell entries keep the
/// original collider order and are packed into [`ScanGroup`]s per cell, so the
/// lane-mask kernel and the correction order are exactly the ones the full scan
/// uses. Every buffer is cleared, never freed, on rebuild: a steady-state
/// simulation does not allocate.
#[derive(Debug, Clone, Default)]
struct ColliderGrid {
    inverse_cell_size: f32,
    /// Coordinates of each occupied cell, indexed by cell id.
    keys: Vec<(i64, i64, i64)>,
    /// Open-addressing table holding cell id + 1; zero marks an empty slot.
    /// The length is a power of two and at most half full.
    table: Vec<u32>,
    /// Range of `entries` for each cell (len cells + 1).
    cell_start: Vec<u32>,
    /// Collider indices grouped by cell, sorted inside each cell.
    entries: Vec<u32>,
    /// Range of `groups` for each cell (len cells + 1).
    group_start: Vec<u32>,
    /// Lane groups packed from each cell's entries.
    groups: Vec<ScanGroup>,
    /// Scratch: per-cell counts during the build, then fill cursors.
    counts: Vec<u32>,
    /// Set when the collider set cannot be indexed cheaply this step.
    disabled: bool,
    /// Whether `rebuild` has run at least once.
    built: bool,
    /// Inputs the current index was built from, so it is only rebuilt when
    /// one of them actually changes.
    built_generation: u64,
    built_radius: f32,
    built_spacing_bits: u32,
}

impl ColliderGrid {
    fn cell_of(&self, position: Vec3) -> (i64, i64, i64) {
        (
            grid_axis(position.x, self.inverse_cell_size),
            grid_axis(position.y, self.inverse_cell_size),
            grid_axis(position.z, self.inverse_cell_size),
        )
    }

    /// Cell range covered by an AABB, or `None` when the box covers too many
    /// cells to enumerate.
    fn cell_range(&self, min: Vec3, max: Vec3) -> Option<((i64, i64, i64), (i64, i64, i64))> {
        let lo = self.cell_of(min);
        let hi = self.cell_of(max);
        if cell_span(lo, hi) > GRID_MAX_CELLS_PER_COLLIDER {
            None
        } else {
            Some((lo, hi))
        }
    }

    /// Grows and rehashes the table so `needed` entries stay at most half full.
    fn ensure_table(&mut self, needed: usize) {
        if self.table.len() >= needed.saturating_mul(2).max(16) {
            return;
        }
        let mut size = self.table.len().max(16);
        while size < needed.saturating_mul(2) {
            size *= 2;
        }
        self.table.clear();
        self.table.resize(size, 0);
        let mask = size - 1;
        for (id, &key) in self.keys.iter().enumerate() {
            let mut slot = grid_hash(key, mask);
            while self.table[slot] != 0 {
                slot = (slot + 1) & mask;
            }
            self.table[slot] = id as u32 + 1;
        }
    }

    /// Returns the id of `key`, creating it when absent. The caller must have
    /// reserved table space with [`Self::ensure_table`].
    fn intern(&mut self, key: (i64, i64, i64)) -> u32 {
        let mask = self.table.len() - 1;
        let mut slot = grid_hash(key, mask);
        loop {
            let entry = self.table[slot];
            if entry == 0 {
                let id = self.keys.len() as u32;
                self.keys.push(key);
                self.table[slot] = id + 1;
                return id;
            }
            if self.keys[(entry - 1) as usize] == key {
                return entry - 1;
            }
            slot = (slot + 1) & mask;
        }
    }

    fn find(&self, key: (i64, i64, i64)) -> Option<u32> {
        if self.table.is_empty() {
            return None;
        }
        let mask = self.table.len() - 1;
        let mut slot = grid_hash(key, mask);
        loop {
            let entry = self.table[slot];
            if entry == 0 {
                return None;
            }
            if self.keys[(entry - 1) as usize] == key {
                return Some(entry - 1);
            }
            slot = (slot + 1) & mask;
        }
    }

    /// Cell containing `position`, if any collider registered there.
    fn lookup(&self, position: Vec3) -> Option<u32> {
        self.find(self.cell_of(position))
    }

    /// Rebuilds the index from this step's expanded colliders.
    fn rebuild(&mut self, expanded: &[(Vec3, Vec3)], spacing: f32) {
        self.keys.clear();
        self.table.fill(0);
        self.cell_start.clear();
        self.entries.clear();
        self.group_start.clear();
        self.groups.clear();
        self.counts.clear();
        self.disabled = false;
        if expanded.is_empty() {
            return;
        }

        // Cell size: a typical collider should cover a handful of cells, and a
        // cell should never be smaller than the cloth spacing, or a tightly
        // packed sheet would touch every collider's cells.
        let mut extent_sum = 0.0f64;
        for &(min, max) in expanded {
            let d = max - min;
            let volume =
                (d.x.max(0.0) as f64) * (d.y.max(0.0) as f64) * (d.z.max(0.0) as f64);
            extent_sum += volume.cbrt();
        }
        let mean_extent = (extent_sum / expanded.len() as f64) as f32;
        let spacing = if spacing.is_finite() { spacing.abs() } else { 0.0 };
        let cell_size = mean_extent.max(spacing).max(1.0e-3);
        self.inverse_cell_size = 1.0 / cell_size;

        // Counting pass: intern every overlapped cell and count its entries.
        let mut total = 0usize;
        for &(min, max) in expanded {
            let Some((lo, hi)) = self.cell_range(min, max) else {
                self.disabled = true;
                break;
            };
            let span = cell_span(lo, hi) as usize;
            if total + span > GRID_MAX_ENTRIES {
                self.disabled = true;
                break;
            }
            total += span;
            self.ensure_table(self.keys.len() + span);
            for x in lo.0..=hi.0 {
                for y in lo.1..=hi.1 {
                    for z in lo.2..=hi.2 {
                        let cell = self.intern((x, y, z));
                        if cell as usize >= self.counts.len() {
                            self.counts.push(0);
                        }
                        self.counts[cell as usize] += 1;
                    }
                }
            }
        }
        if self.disabled {
            self.keys.clear();
            self.table.fill(0);
            self.counts.clear();
            return;
        }

        // Prefix sums; `counts` then becomes the per-cell fill cursor.
        let cells = self.keys.len();
        self.cell_start.reserve(cells + 1);
        let mut running = 0u32;
        for &count in &self.counts {
            self.cell_start.push(running);
            running += count;
        }
        self.cell_start.push(running);
        self.entries.resize(running as usize, 0);
        for (cursor, &start) in self.counts.iter_mut().zip(&self.cell_start) {
            *cursor = start;
        }

        // Fill pass in collider order: each cell's entries end up sorted.
        for (collider, &(min, max)) in expanded.iter().enumerate() {
            let (lo, hi) = self
                .cell_range(min, max)
                .expect("the counting pass accepted this collider");
            for x in lo.0..=hi.0 {
                for y in lo.1..=hi.1 {
                    for z in lo.2..=hi.2 {
                        let cell = self
                            .find((x, y, z))
                            .expect("the counting pass interned this cell");
                        let slot = self.counts[cell as usize] as usize;
                        self.entries[slot] = collider as u32;
                        self.counts[cell as usize] += 1;
                    }
                }
            }
        }

        // Pack each cell's entries into padded lane groups.
        let mut group_total = 0u32;
        self.group_start.reserve(cells + 1);
        for cell in 0..cells {
            self.group_start.push(group_total);
            let len = (self.cell_start[cell + 1] - self.cell_start[cell]) as usize;
            group_total += len.div_ceil(SCAN_LANES) as u32;
        }
        self.group_start.push(group_total);
        self.groups.reserve(group_total as usize);
        for cell in 0..cells {
            let start = self.cell_start[cell] as usize;
            let end = self.cell_start[cell + 1] as usize;
            let mut base = start;
            while base < end {
                let stop = (base + SCAN_LANES).min(end);
                let mut group = ScanGroup::new();
                for (lane, slot) in (base..stop).enumerate() {
                    let (min, max) = expanded[self.entries[slot] as usize];
                    group.min_x[lane] = min.x;
                    group.min_y[lane] = min.y;
                    group.min_z[lane] = min.z;
                    group.max_x[lane] = max.x;
                    group.max_y[lane] = max.y;
                    group.max_z[lane] = max.z;
                }
                self.groups.push(group);
                base = stop;
            }
        }
    }
}

fn vec3_is_finite(v: Vec3) -> bool {
    v.x.is_finite() && v.y.is_finite() && v.z.is_finite()
}

/// Non-finite force components carry no physical meaning; drop them instead of
/// letting one NaN poison every particle permanently.
fn finite_component(v: f32) -> f32 {
    if v.is_finite() {
        v
    } else {
        0.0
    }
}

#[derive(Debug, Clone, Copy)]
pub struct ClothParticle {
    pub position: Vec3,
    pub previous: Vec3,
    pub inv_mass: f32,
    pub pinned: bool,
}

impl ClothParticle {
    pub fn velocity(&self) -> Vec3 {
        self.position - self.previous
    }
}

#[derive(Debug, Clone, Copy)]
pub struct DistanceConstraint {
    pub a: usize,
    pub b: usize,
    pub rest: f32,
    pub stiffness: f32,
}

#[derive(Debug, Clone)]
pub struct ClothConfig {
    pub width: usize,
    pub height: usize,
    pub spacing: f32,
    /// Structural spring strength, `0..=1`.
    pub stiffness: f32,
    /// Velocity retention per substep, `0..=1`.
    pub damping: f32,
    pub gravity: Vec3,
    pub wind: Vec3,
    pub iterations: usize,
    /// Radius used when pushing particles out of colliders.
    pub collision_radius: f32,
}

impl Default for ClothConfig {
    fn default() -> Self {
        Self {
            width: 12,
            height: 12,
            spacing: 0.25,
            stiffness: 0.9,
            damping: 0.995,
            gravity: Vec3::new(0.0, -9.81, 0.0),
            wind: Vec3::ZERO,
            iterations: 6,
            collision_radius: 0.02,
        }
    }
}

/// Rectangular particle cloth. Row 0 is the top edge, laid out along +X and
/// hanging down -Y from `origin`.
#[derive(Debug, Clone)]
pub struct Cloth {
    config: ClothConfig,
    particles: Vec<ClothParticle>,
    constraints: Vec<DistanceConstraint>,
    colliders: Vec<AABB>,
    expanded_colliders: Vec<(Vec3, Vec3)>,
    /// Lane-blocked SoA copy of `expanded_colliders`, read by the per-particle
    /// scan. Rebuilt in place every `collide()` so it never reallocates once
    /// grown.
    scan_groups: Vec<ScanGroup>,
    /// Per-collider spatial index used to skip lane groups no collider near the
    /// particle could correct. Rebuilt only when the colliders, collision
    /// radius or spacing change.
    grid: ColliderGrid,
    /// Bumped whenever the collider list changes, so `grid` knows when it is
    /// stale.
    collider_generation: u64,
    width: usize,
    height: usize,
}

impl Cloth {
    pub fn new(origin: Vec3, config: ClothConfig) -> Self {
        let width = config.width.max(2);
        let height = config.height.max(2);
        // Store the dimensions actually simulated so `width()`/`height()` and
        // `config()` never disagree (and `config_mut()` edits start from the
        // effective values).
        let config = ClothConfig {
            width,
            height,
            ..config
        };
        let mut particles = Vec::with_capacity(width * height);
        for y in 0..height {
            for x in 0..width {
                let position = origin
                    + Vec3::new(x as f32 * config.spacing, -(y as f32) * config.spacing, 0.0);
                particles.push(ClothParticle {
                    position,
                    previous: position,
                    inv_mass: 1.0,
                    pinned: false,
                });
            }
        }

        let index = |x: usize, y: usize| y * width + x;
        let mut constraints = Vec::new();
        let link = |a: usize, b: usize, stiffness: f32, constraints: &mut Vec<DistanceConstraint>, particles: &[ClothParticle]| {
            constraints.push(DistanceConstraint {
                a,
                b,
                rest: (particles[a].position - particles[b].position).length(),
                stiffness,
            });
        };

        for y in 0..height {
            for x in 0..width {
                let i = index(x, y);
                if x + 1 < width {
                    link(i, index(x + 1, y), config.stiffness, &mut constraints, &particles);
                }
                if y + 1 < height {
                    link(i, index(x, y + 1), config.stiffness, &mut constraints, &particles);
                }
            }
        }
        // Shear and a weaker bend network keep the sheet from collapsing.
        for y in 0..height {
            for x in 0..width {
                let i = index(x, y);
                if x + 1 < width && y + 1 < height {
                    link(i, index(x + 1, y + 1), config.stiffness * 0.6, &mut constraints, &particles);
                }
                if x + 1 < width && y > 0 {
                    link(i, index(x + 1, y - 1), config.stiffness * 0.6, &mut constraints, &particles);
                }
                if x + 2 < width {
                    link(i, index(x + 2, y), config.stiffness * 0.3, &mut constraints, &particles);
                }
                if y + 2 < height {
                    link(i, index(x, y + 2), config.stiffness * 0.3, &mut constraints, &particles);
                }
            }
        }

        Self {
            config,
            particles,
            constraints,
            colliders: Vec::new(),
            expanded_colliders: Vec::new(),
            scan_groups: Vec::new(),
            grid: ColliderGrid::default(),
            collider_generation: 0,
            width,
            height,
        }
    }

    pub fn width(&self) -> usize {
        self.width
    }

    pub fn height(&self) -> usize {
        self.height
    }

    pub fn particle_count(&self) -> usize {
        self.particles.len()
    }

    pub fn constraint_count(&self) -> usize {
        self.constraints.len()
    }

    pub fn particle(&self, x: usize, y: usize) -> Option<&ClothParticle> {
        if x < self.width && y < self.height {
            Some(&self.particles[y * self.width + x])
        } else {
            None
        }
    }

    pub fn positions(&self) -> impl Iterator<Item = Vec3> + '_ {
        self.particles.iter().map(|p| p.position)
    }

    pub fn centroid(&self) -> Vec3 {
        if self.particles.is_empty() {
            return Vec3::ZERO;
        }
        let sum = self
            .particles
            .iter()
            .fold(Vec3::ZERO, |acc, p| acc + p.position);
        sum / self.particles.len() as f32
    }

    pub fn config(&self) -> &ClothConfig {
        &self.config
    }

    pub fn config_mut(&mut self) -> &mut ClothConfig {
        &mut self.config
    }

    pub fn set_wind(&mut self, wind: Vec3) {
        self.config.wind = wind;
    }

    pub fn pin(&mut self, x: usize, y: usize) {
        if x < self.width && y < self.height {
            let i = y * self.width + x;
            let particle = &mut self.particles[i];
            // A pinned particle never moves again, so its stored velocity must
            // not keep reporting the motion it had before being pinned.
            particle.previous = particle.position;
            particle.pinned = true;
            particle.inv_mass = 0.0;
        }
    }

    pub fn pin_row(&mut self, row: usize) {
        for x in 0..self.width {
            self.pin(x, row);
        }
    }

    pub fn pin_corners(&mut self) {
        self.pin(0, 0);
        self.pin(self.width - 1, 0);
    }

    pub fn add_collider(&mut self, aabb: AABB) {
        self.colliders.push(aabb);
        self.collider_generation = self.collider_generation.wrapping_add(1);
    }

    pub fn clear_colliders(&mut self) {
        self.colliders.clear();
        self.collider_generation = self.collider_generation.wrapping_add(1);
    }

    /// Advances the simulation, splitting large frame deltas into stable
    /// substeps.
    pub fn update(&mut self, dt: f32) {
        if dt <= 0.0 || !dt.is_finite() {
            return;
        }
        // Clamp the delta itself, not just the substep count: with only the
        // count capped, a huge finite dt becomes 8 oversized substeps and the
        // simulation explodes. Time beyond the cap is dropped (spiral-of-death
        // guard) instead of being simulated unstably.
        let dt = dt.min(MAX_FRAME_DT);
        let steps = ((dt / MAX_SUBSTEP).ceil() as usize).clamp(1, MAX_SUBSTEPS);
        let h = dt / steps as f32;
        for _ in 0..steps {
            self.step(h);
        }
    }

    fn step(&mut self, dt: f32) {
        let gravity = self.config.gravity;
        let wind = self.config.wind;
        let accel = Vec3::new(
            finite_component(gravity.x) + finite_component(wind.x),
            finite_component(gravity.y) + finite_component(wind.y),
            finite_component(gravity.z) + finite_component(wind.z),
        );
        // `f32::clamp` passes NaN through; treat it as no damping.
        let damping = if self.config.damping.is_finite() {
            self.config.damping.clamp(0.0, 1.0)
        } else {
            1.0
        };
        let dt2 = dt * dt;

        for p in &mut self.particles {
            if p.pinned {
                continue;
            }
            let velocity = (p.position - p.previous) * damping;
            p.previous = p.position;
            p.position += velocity + accel * dt2;
        }

        for _ in 0..self.config.iterations.max(1) {
            for c in &self.constraints {
                solve_distance(&mut self.particles, c);
            }
            self.collide();
        }
    }

    fn collide(&mut self) {
        let _ = self.collide_inner(true);
    }

    /// Runs one collision pass and returns the number of lane containment
    /// tests it performed. `use_index` switches the per-collider grid on; the
    /// unindexed path is the pre-index lane scan, kept so tests can compare
    /// the two on identical state.
    fn collide_inner(&mut self, use_index: bool) -> usize {
        // An infinite radius would push every particle to infinity.
        let radius = if self.config.collision_radius.is_finite() {
            self.config.collision_radius.max(0.0)
        } else {
            0.0
        };
        // Expand every finite collider once instead of once per particle, and
        // keep the union of the expanded bounds as a broadphase bound. A
        // particle outside that union cannot be inside any collider, so its
        // whole collider scan is skipped. Non-finite colliders are dropped
        // here; they were skipped per particle before and never moved
        // anything. Surviving colliders keep their original order, so the
        // correction sequence is exactly the same as the unoptimized loop.
        let expanded = &mut self.expanded_colliders;
        expanded.clear();
        expanded.reserve(self.colliders.len());
        let mut union_min = Vec3::splat(f32::INFINITY);
        let mut union_max = Vec3::splat(f32::NEG_INFINITY);
        for collider in &self.colliders {
            // Non-finite bounds cannot be resolved: skip the collider rather
            // than ejecting particles to infinity.
            if !vec3_is_finite(collider.min) || !vec3_is_finite(collider.max) {
                continue;
            }
            let min = collider.min - Vec3::splat(radius);
            let max = collider.max + Vec3::splat(radius);
            union_min = Vec3::new(
                union_min.x.min(min.x),
                union_min.y.min(min.y),
                union_min.z.min(min.z),
            );
            union_max = Vec3::new(
                union_max.x.max(max.x),
                union_max.y.max(max.y),
                union_max.z.max(max.z),
            );
            expanded.push((min, max));
        }
        if expanded.is_empty() {
            self.scan_groups.clear();
            return 0;
        }
        let collider_count = expanded.len();

        // Small collider sets: the scalar short-circuit scan is cheaper than a
        // padded lane group (measured crossover is around 32 colliders, see
        // `collider_scan_before_after`). The two paths apply the same
        // corrections in the same order; only the containment test differs.
        // They are separate functions so each hot loop is optimized on its own.
        if collider_count < SCAN_MIN_COLLIDERS {
            scan_colliders_scalar(&mut self.particles, expanded, union_min, union_max);
            return 0;
        }

        // Repack the surviving colliders into lane groups so the per-particle
        // scan is one branchless AABB test per lane (which vectorizes) instead
        // of a short-circuiting scalar comparison chain. Padding lanes in the
        // last group hold an inverted box that can never contain a particle,
        // so they can never apply a correction.
        let scan_groups = &mut self.scan_groups;
        scan_groups.clear();
        scan_groups.reserve(collider_count.div_ceil(SCAN_LANES));
        for chunk in expanded.chunks(SCAN_LANES) {
            let mut group = ScanGroup::new();
            for (lane, &(min, max)) in chunk.iter().enumerate() {
                group.min_x[lane] = min.x;
                group.min_y[lane] = min.y;
                group.min_z[lane] = min.z;
                group.max_x[lane] = max.x;
                group.max_y[lane] = max.y;
                group.max_z[lane] = max.z;
            }
            scan_groups.push(group);
        }

        if use_index {
            // The index depends only on the colliders, the collision radius and
            // the spacing, so it survives the many collision passes of a step
            // and is rebuilt only when one of them changes. A collider set the
            // grid cannot cover cheaply falls back to the full lane scan, which
            // is exact by construction.
            let spacing = self.config.spacing;
            let stale = !self.grid.built
                || self.grid.built_generation != self.collider_generation
                || self.grid.built_radius != radius
                || self.grid.built_spacing_bits != spacing.to_bits();
            if stale {
                self.grid.rebuild(&self.expanded_colliders, spacing);
                self.grid.built = true;
                self.grid.built_generation = self.collider_generation;
                self.grid.built_radius = radius;
                self.grid.built_spacing_bits = spacing.to_bits();
            }
            if !self.grid.disabled {
                return scan_colliders_indexed(
                    &mut self.particles,
                    &self.grid,
                    union_min,
                    union_max,
                );
            }
        }
        scan_colliders_lanes(
            &mut self.particles,
            &self.scan_groups,
            collider_count,
            union_min,
            union_max,
        )
    }

    /// Longest structural spring error, useful for tests and diagnostics.
    pub fn max_constraint_error(&self) -> f32 {
        self.constraints
            .iter()
            .map(|c| {
                let d = (self.particles[c.a].position - self.particles[c.b].position).length();
                (d - c.rest).abs()
            })
            // `f32::max` discards a NaN operand, which would hide a poisoned
            // particle and report zero error; propagate it instead.
            .fold(0.0, |acc, error| {
                if acc.is_nan() || error.is_nan() {
                    f32::NAN
                } else {
                    acc.max(error)
                }
            })
    }
}

/// True when `position` lies outside `[min, max]`. NaN fails every
/// comparison, so a NaN position is reported as inside (it then reaches the
/// per-collider test, which never moves it) - the long-standing behavior of
/// the broadphase.
#[inline]
fn outside_union(position: Vec3, min: Vec3, max: Vec3) -> bool {
    position.x < min.x
        || position.x > max.x
        || position.y < min.y
        || position.y > max.y
        || position.z < min.z
        || position.z > max.z
}

/// Pushes `p` out of `[min, max]` along the axis of least penetration and
/// cancels the velocity into the surface. This is exactly the arithmetic the
/// original per-collider loop performed; every scan path calls it so they
/// cannot drift apart.
#[inline]
fn resolve_collision(p: &mut ClothParticle, min: Vec3, max: Vec3) {
    // Push out along the axis of least penetration.
    let candidates = [
        (p.position.x - min.x, Vec3::new(-(p.position.x - min.x), 0.0, 0.0)),
        (max.x - p.position.x, Vec3::new(max.x - p.position.x, 0.0, 0.0)),
        (p.position.y - min.y, Vec3::new(0.0, -(p.position.y - min.y), 0.0)),
        (max.y - p.position.y, Vec3::new(0.0, max.y - p.position.y, 0.0)),
        (p.position.z - min.z, Vec3::new(0.0, 0.0, -(p.position.z - min.z))),
        (max.z - p.position.z, Vec3::new(0.0, 0.0, max.z - p.position.z)),
    ];
    let (_, correction) = candidates
        .into_iter()
        .min_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal))
        .unwrap();
    if !vec3_is_finite(correction) {
        return;
    }
    p.position += correction;
    // Cancel the velocity into the surface. Shifting `previous` by the
    // correction alone leaves the velocity unchanged, so a particle resting on
    // a collider would keep accumulating speed and pop off the moment it
    // leaves the surface.
    let normal = correction.normalize();
    if normal.length_squared() > 0.0 {
        let velocity = p.position - p.previous;
        let into_surface = velocity.dot(&normal);
        if into_surface < 0.0 {
            p.previous += normal * into_surface;
        }
    }
}

/// Scalar collider scan for small collider sets: every collider is tested in
/// order with a short-circuiting containment test.
fn scan_colliders_scalar(
    particles: &mut [ClothParticle],
    expanded: &[(Vec3, Vec3)],
    union_min: Vec3,
    union_max: Vec3,
) {
    for p in particles {
        if p.pinned {
            continue;
        }
        if outside_union(p.position, union_min, union_max) {
            continue;
        }
        for &(min, max) in expanded {
            let inside = p.position.x >= min.x
                && p.position.x <= max.x
                && p.position.y >= min.y
                && p.position.y <= max.y
                && p.position.z >= min.z
                && p.position.z <= max.z;
            if inside {
                resolve_collision(p, min, max);
            }
        }
    }
}

/// Lane-mask collider scan for large collider sets. Each group is tested
/// branchlessly, producing one bit per lane; only the lowest set bit is
/// applied, then the group is retested from the next lane because the
/// correction moved the particle. This applies exactly the same corrections in
/// exactly the same order as testing every collider one by one: a clear bit
/// proves that lane was outside at that point in the sequence, so skipping it
/// changes nothing.
///
/// Returns the number of lane containment tests performed, so tests can pin
/// how much work the scan does without timing it.
fn scan_colliders_lanes(
    particles: &mut [ClothParticle],
    scan_groups: &[ScanGroup],
    collider_count: usize,
    union_min: Vec3,
    union_max: Vec3,
) -> usize {
    let mut lane_tests = 0usize;
    for p in particles {
        if p.pinned {
            continue;
        }
        // Broadphase: one union-AABB test rejects every collider at once.
        // NaN positions fail every comparison, so they still fall through to
        // the exact per-collider test (which never moves them), exactly like
        // the unoptimized loop.
        if outside_union(p.position, union_min, union_max) {
            continue;
        }
        let mut index = 0;
        while index < collider_count {
            let group_index = index / SCAN_LANES;
            let lane = index % SCAN_LANES;
            let group = &scan_groups[group_index];
            let mut mask = group.mask(p.position);
            lane_tests += SCAN_LANES;
            // Lanes before `index` were already handled; ignore them.
            mask &= !((1u32 << lane) - 1);
            if mask == 0 {
                index = (group_index + 1) * SCAN_LANES;
                continue;
            }
            let k = mask.trailing_zeros() as usize;
            index = group_index * SCAN_LANES + k;
            let min = Vec3::new(group.min_x[k], group.min_y[k], group.min_z[k]);
            let max = Vec3::new(group.max_x[k], group.max_y[k], group.max_z[k]);
            resolve_collision(p, min, max);
            index += 1;
        }
    }
    lane_tests
}

/// Lane-mask collider scan restricted to the colliders registered in the
/// particle's grid cell.
///
/// Exactness argument: the cell list is sorted by collider index and contains
/// every collider whose expanded box overlaps the cell, which includes every
/// collider that can contain the particle at its current position. Groups are
/// processed in index order and, inside a group, only the lowest containing
/// lane is applied before the particle is re-queried - a correction can move
/// it into another collider, so the candidate set is recomputed from the new
/// position and the scan resumes after the collider just applied. That is the
/// same sequence of corrections, in the same order, as
/// [`scan_colliders_lanes`] and the brute-force loop.
fn scan_colliders_indexed(
    particles: &mut [ClothParticle],
    grid: &ColliderGrid,
    union_min: Vec3,
    union_max: Vec3,
) -> usize {
    let mut lane_tests = 0usize;
    for p in particles {
        if p.pinned {
            continue;
        }
        if outside_union(p.position, union_min, union_max) {
            continue;
        }
        let mut min_index = 0usize;
        loop {
            let Some(cell) = grid.lookup(p.position) else {
                break;
            };
            let cell = cell as usize;
            let entry_start = grid.cell_start[cell] as usize;
            let entry_end = grid.cell_start[cell + 1] as usize;
            if entry_start == entry_end {
                break;
            }
            let group_start = grid.group_start[cell] as usize;
            let group_end = grid.group_start[cell + 1] as usize;
            let mut corrected = false;
            for group_index in group_start..group_end {
                let base = entry_start + (group_index - group_start) * SCAN_LANES;
                // Colliders before `min_index` were already applied, in order.
                let mut first = 0usize;
                while base + first < entry_end
                    && (grid.entries[base + first] as usize) < min_index
                {
                    first += 1;
                }
                if base + first >= entry_end {
                    continue;
                }
                let group = &grid.groups[group_index];
                let mut mask = group.mask(p.position);
                lane_tests += SCAN_LANES;
                mask &= !((1u32 << first) - 1);
                if mask == 0 {
                    continue;
                }
                let k = mask.trailing_zeros() as usize;
                let collider = grid.entries[base + k] as usize;
                let min = Vec3::new(group.min_x[k], group.min_y[k], group.min_z[k]);
                let max = Vec3::new(group.max_x[k], group.max_y[k], group.max_z[k]);
                resolve_collision(p, min, max);
                min_index = collider + 1;
                corrected = true;
                break;
            }
            if !corrected {
                break;
            }
        }
    }
    lane_tests
}

fn solve_distance(particles: &mut [ClothParticle], c: &DistanceConstraint) {
    let delta = particles[c.b].position - particles[c.a].position;
    let distance = delta.length();
    // Only a degenerate (zero or NaN) distance has no direction to solve
    // along. An absolute epsilon here silently disabled the solver for cloth
    // whose spacing is below that epsilon.
    if distance.is_nan() || distance <= 0.0 {
        return;
    }
    let error = (distance - c.rest) / distance * c.stiffness.clamp(0.0, 1.0);
    let w_sum = particles[c.a].inv_mass + particles[c.b].inv_mass;
    if w_sum <= 0.0 {
        return;
    }
    let correction = delta * error;
    particles[c.a].position += correction * (particles[c.a].inv_mass / w_sum);
    particles[c.b].position -= correction * (particles[c.b].inv_mass / w_sum);
}

/// One-dimensional rope: a pinned anchor followed by a chain of segments.
#[derive(Debug, Clone)]
pub struct Rope {
    particles: Vec<ClothParticle>,
    constraints: Vec<DistanceConstraint>,
    segment_length: f32,
    damping: f32,
    gravity: Vec3,
    iterations: usize,
}

impl Rope {
    pub fn new(anchor: Vec3, length: f32, segments: usize) -> Self {
        let segments = segments.max(1);
        let segment_length = (length.max(1.0e-3)) / segments as f32;
        let mut particles = Vec::with_capacity(segments + 1);
        for i in 0..=segments {
            let position = anchor - Vec3::new(0.0, i as f32 * segment_length, 0.0);
            particles.push(ClothParticle {
                position,
                previous: position,
                inv_mass: if i == 0 { 0.0 } else { 1.0 },
                pinned: i == 0,
            });
        }
        let constraints = (0..segments)
            .map(|i| DistanceConstraint {
                a: i,
                b: i + 1,
                rest: segment_length,
                stiffness: 1.0,
            })
            .collect();
        Self {
            particles,
            constraints,
            segment_length,
            damping: 0.995,
            gravity: Vec3::new(0.0, -9.81, 0.0),
            iterations: 8,
        }
    }

    pub fn segment_count(&self) -> usize {
        self.constraints.len()
    }

    pub fn segment_length(&self) -> f32 {
        self.segment_length
    }

    pub fn anchor(&self) -> Vec3 {
        self.particles[0].position
    }

    pub fn end(&self) -> Vec3 {
        self.particles.last().unwrap().position
    }

    pub fn positions(&self) -> impl Iterator<Item = Vec3> + '_ {
        self.particles.iter().map(|p| p.position)
    }

    pub fn total_length(&self) -> f32 {
        self.particles
            .windows(2)
            .map(|w| (w[1].position - w[0].position).length())
            .sum()
    }

    /// Moves the pinned anchor (for example the hand holding the rope).
    ///
    /// Non-finite positions are ignored: accepting one would poison the whole
    /// rope permanently.
    pub fn set_anchor(&mut self, anchor: Vec3) {
        if !vec3_is_finite(anchor) {
            return;
        }
        self.particles[0].position = anchor;
        self.particles[0].previous = anchor;
    }

    /// Pulls the free end toward `target` by `strength` before the solver runs.
    ///
    /// Non-finite targets are ignored and a NaN strength is treated as zero,
    /// so the rope is never poisoned by them.
    pub fn pull_end(&mut self, target: Vec3, strength: f32) {
        if !vec3_is_finite(target) {
            return;
        }
        if let Some(end) = self.particles.last_mut() {
            let k = strength.clamp(0.0, 1.0);
            if !k.is_finite() {
                return;
            }
            end.position = end.position.lerp(&target, k);
        }
    }

    pub fn update(&mut self, dt: f32) {
        if dt <= 0.0 || !dt.is_finite() {
            return;
        }
        // Same spiral-of-death guard as `Cloth::update`: keep every substep at
        // or below MAX_SUBSTEP instead of splitting a huge delta into 8
        // oversized ones.
        let dt = dt.min(MAX_FRAME_DT);
        let steps = ((dt / MAX_SUBSTEP).ceil() as usize).clamp(1, MAX_SUBSTEPS);
        let h = dt / steps as f32;
        for _ in 0..steps {
            let dt2 = h * h;
            for p in &mut self.particles {
                if p.pinned {
                    continue;
                }
                let velocity = (p.position - p.previous) * self.damping;
                p.previous = p.position;
                p.position += velocity + self.gravity * dt2;
            }
            for _ in 0..self.iterations {
                for c in &self.constraints {
                    solve_distance(&mut self.particles, c);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::alloc::{GlobalAlloc, Layout, System};
    use std::cell::Cell;

    use super::*;

    fn cloth() -> Cloth {
        let mut c = Cloth::new(Vec3::new(-1.0, 2.0, 0.0), ClothConfig {
            width: 9,
            height: 9,
            spacing: 0.25,
            ..ClothConfig::default()
        });
        c.pin_row(0);
        c
    }

    /// Wide, sparse collider field used by the index pins: a sheet spanning
    /// 40x40 units and 81 small boxes on a 5-unit lattice in its plane, so a
    /// particle is far from almost every collider while the union AABB (and
    /// therefore the old broadphase) still covers them all.
    fn wide_sparse_cloth() -> Cloth {
        let mut c = Cloth::new(Vec3::new(-20.0, 20.0, 0.0), ClothConfig {
            width: 41,
            height: 41,
            spacing: 1.0,
            ..ClothConfig::default()
        });
        c.pin_row(0);
        for ix in 0..9 {
            for iy in 0..9 {
                let center = Vec3::new(-20.0 + ix as f32 * 5.0, 20.0 - iy as f32 * 5.0, 0.0);
                c.add_collider(AABB::new(
                    center - Vec3::splat(0.2),
                    center + Vec3::splat(0.2),
                ));
            }
        }
        c
    }

    #[test]
    fn pinned_row_never_moves() {
        let mut c = cloth();
        let pinned: Vec<Vec3> = (0..c.width()).map(|x| c.particle(x, 0).unwrap().position).collect();
        for _ in 0..240 {
            c.update(1.0 / 60.0);
        }
        for (x, before) in pinned.into_iter().enumerate() {
            let after = c.particle(x, 0).unwrap().position;
            assert!((after - before).length() < 1.0e-5);
        }
    }

    #[test]
    fn gravity_pulls_the_sheet_down() {
        // Unpinned, so gravity is free to accelerate the whole sheet.
        let mut c = Cloth::new(Vec3::new(-1.0, 2.0, 0.0), ClothConfig {
            width: 9,
            height: 9,
            spacing: 0.25,
            ..ClothConfig::default()
        });
        let y0 = c.particle(4, 8).unwrap().position.y;
        for _ in 0..120 {
            c.update(1.0 / 60.0);
        }
        assert!(c.particle(4, 8).unwrap().position.y < y0 - 1.0);
    }

    #[test]
    fn wind_pushes_the_sheet() {
        let mut still = cloth();
        still.config_mut().gravity = Vec3::ZERO;
        let mut windy = cloth();
        windy.config_mut().gravity = Vec3::ZERO;
        windy.set_wind(Vec3::new(50.0, 0.0, 0.0));
        for _ in 0..120 {
            still.update(1.0 / 60.0);
            windy.update(1.0 / 60.0);
        }
        assert!(windy.centroid().x > still.centroid().x + 0.02);
    }

    #[test]
    fn constraints_stay_near_their_rest_lengths() {
        let mut c = cloth();
        for _ in 0..600 {
            c.update(1.0 / 60.0);
        }
        assert!(c.max_constraint_error() < 0.05, "error {}", c.max_constraint_error());
    }

    #[test]
    fn collider_keeps_particles_outside() {
        let mut c = cloth();
        let box_aabb = AABB::new(Vec3::new(-2.0, -1.0, -0.2), Vec3::new(2.0, 0.5, 0.2));
        c.add_collider(box_aabb);
        for _ in 0..240 {
            c.update(1.0 / 60.0);
        }
        for p in c.positions() {
            let inside = p.x > box_aabb.min.x + 0.01
                && p.x < box_aabb.max.x - 0.01
                && p.y > box_aabb.min.y + 0.01
                && p.y < box_aabb.max.y - 0.01
                && p.z > box_aabb.min.z + 0.01
                && p.z < box_aabb.max.z - 0.01;
            assert!(!inside, "particle {p:?} is inside the collider");
        }
    }

    #[test]
    fn simulation_stays_finite() {
        let mut c = cloth();
        for _ in 0..2_000 {
            c.update(1.0 / 30.0);
        }
        for p in c.positions() {
            assert!(p.x.is_finite() && p.y.is_finite() && p.z.is_finite());
        }
    }

    #[test]
    fn rope_preserves_its_length() {
        let mut rope = Rope::new(Vec3::new(0.0, 8.0, 0.0), 6.0, 16);
        for _ in 0..240 {
            rope.update(1.0 / 60.0);
        }
        assert!((rope.total_length() - 6.0).abs() < 0.15, "{}", rope.total_length());
    }

    #[test]
    fn rope_hangs_below_its_anchor() {
        let mut rope = Rope::new(Vec3::new(0.0, 10.0, 0.0), 4.0, 10);
        for _ in 0..180 {
            rope.update(1.0 / 60.0);
        }
        assert!(rope.end().y < rope.anchor().y - 3.0);
    }

    #[test]
    fn moving_anchor_drags_the_rope() {
        let mut rope = Rope::new(Vec3::ZERO, 4.0, 10);
        for _ in 0..120 {
            rope.update(1.0 / 60.0);
        }
        let before = rope.end().x;
        rope.set_anchor(Vec3::new(5.0, 0.0, 0.0));
        for _ in 0..240 {
            rope.update(1.0 / 60.0);
        }
        assert!(rope.end().x > before + 1.0);
    }

    fn finite(p: Vec3) -> bool {
        p.x.is_finite() && p.y.is_finite() && p.z.is_finite()
    }

    #[test]
    fn non_finite_dt_is_ignored() {
        let mut c = cloth();
        let before: Vec<Vec3> = c.positions().collect();
        for dt in [f32::NAN, f32::INFINITY, -1.0, 0.0] {
            c.update(dt);
        }
        let after: Vec<Vec3> = c.positions().collect();
        assert_eq!(before, after);
    }

    #[test]
    fn distance_solver_solves_tiny_constraints() {
        // Regression: an absolute 1e-6 epsilon used to skip every constraint
        // whose particles were closer than that, freezing tiny cloth/rope.
        let mut particles = [
            ClothParticle {
                position: Vec3::new(-5.0e-9, 0.0, 0.0),
                previous: Vec3::new(-5.0e-9, 0.0, 0.0),
                inv_mass: 1.0,
                pinned: false,
            },
            ClothParticle {
                position: Vec3::new(5.0e-9, 0.0, 0.0),
                previous: Vec3::new(5.0e-9, 0.0, 0.0),
                inv_mass: 1.0,
                pinned: false,
            },
        ];
        let constraint = DistanceConstraint {
            a: 0,
            b: 1,
            rest: 2.0e-8,
            stiffness: 1.0,
        };
        solve_distance(&mut particles, &constraint);
        let distance = (particles[1].position - particles[0].position).length();
        assert!((distance - 2.0e-8).abs() < 1.0e-10, "distance {distance}");
    }

    #[test]
    fn huge_frame_delta_is_clamped_for_cloth() {
        // Regression: a huge finite dt was split into 8 oversized substeps.
        // It must behave exactly like the largest supported frame delta.
        let mut huge = cloth();
        let mut capped = cloth();
        for _ in 0..40 {
            huge.update(3_600.0);
            capped.update(MAX_FRAME_DT);
        }
        for (a, b) in huge.positions().zip(capped.positions()) {
            assert!((a - b).length() < 1.0e-5, "{a:?} vs {b:?}");
        }
        for p in huge.positions() {
            assert!(finite(p), "{p:?}");
        }
    }

    #[test]
    fn huge_frame_delta_is_clamped_for_rope() {
        let anchor = Vec3::new(0.0, 8.0, 0.0);
        let mut huge = Rope::new(anchor, 6.0, 16);
        let mut capped = Rope::new(anchor, 6.0, 16);
        for _ in 0..40 {
            huge.update(3_600.0);
            capped.update(MAX_FRAME_DT);
        }
        for (a, b) in huge.positions().zip(capped.positions()) {
            assert!((a - b).length() < 1.0e-5, "{a:?} vs {b:?}");
        }
        for p in huge.positions() {
            assert!(finite(p), "{p:?}");
        }
    }

    #[test]
    fn collider_removes_velocity_into_the_surface() {
        // Regression: the collision used to shift `previous` by the correction,
        // which leaves the velocity untouched, so a resting particle kept
        // accumulating speed into the collider.
        let mut c = Cloth::new(
            Vec3::ZERO,
            ClothConfig {
                width: 3,
                height: 3,
                spacing: 1.0,
                ..ClothConfig::default()
            },
        );
        c.add_collider(AABB::new(Vec3::splat(-1.0), Vec3::splat(1.0)));
        let particle = &mut c.particles[4];
        particle.position = Vec3::new(0.0, 0.9, 0.0);
        particle.previous = Vec3::new(0.3, 1.1, 0.0);

        c.collide();

        let particle = &c.particles[4];
        let radius = c.config().collision_radius;
        assert!(
            (particle.position.y - (1.0 + radius)).abs() < 1.0e-5,
            "not pushed out: {:?}",
            particle.position
        );
        assert!(
            particle.velocity().y.abs() < 1.0e-6,
            "normal velocity kept: {:?}",
            particle.velocity()
        );
        assert!(
            (particle.velocity().x + 0.3).abs() < 1.0e-6,
            "tangential velocity lost: {:?}",
            particle.velocity()
        );
    }

    #[test]
    fn non_finite_collider_bounds_are_skipped() {
        let mut c = cloth();
        c.add_collider(AABB::new(
            Vec3::splat(f32::NEG_INFINITY),
            Vec3::splat(f32::INFINITY),
        ));
        for _ in 0..30 {
            c.update(1.0 / 60.0);
        }
        for p in c.positions() {
            assert!(finite(p), "poisoned by an infinite collider: {p:?}");
        }
    }

    #[test]
    fn non_finite_collision_radius_is_treated_as_zero() {
        let mut c = cloth();
        c.config_mut().collision_radius = f32::INFINITY;
        c.add_collider(AABB::new(Vec3::splat(-1.0), Vec3::splat(1.0)));
        for _ in 0..30 {
            c.update(1.0 / 60.0);
        }
        for p in c.positions() {
            assert!(finite(p), "poisoned by an infinite radius: {p:?}");
        }
    }

    /// The pre-broadphase collision loop, kept verbatim in the test so the
    /// optimized path can be compared bit for bit against it.
    fn brute_force_collide(c: &mut Cloth) {
        let radius = if c.config.collision_radius.is_finite() {
            c.config.collision_radius.max(0.0)
        } else {
            0.0
        };
        for p in &mut c.particles {
            if p.pinned {
                continue;
            }
            for collider in &c.colliders {
                if !vec3_is_finite(collider.min) || !vec3_is_finite(collider.max) {
                    continue;
                }
                let min = collider.min - Vec3::splat(radius);
                let max = collider.max + Vec3::splat(radius);
                let inside = p.position.x >= min.x
                    && p.position.x <= max.x
                    && p.position.y >= min.y
                    && p.position.y <= max.y
                    && p.position.z >= min.z
                    && p.position.z <= max.z;
                if !inside {
                    continue;
                }
                let candidates = [
                    (p.position.x - min.x, Vec3::new(-(p.position.x - min.x), 0.0, 0.0)),
                    (max.x - p.position.x, Vec3::new(max.x - p.position.x, 0.0, 0.0)),
                    (p.position.y - min.y, Vec3::new(0.0, -(p.position.y - min.y), 0.0)),
                    (max.y - p.position.y, Vec3::new(0.0, max.y - p.position.y, 0.0)),
                    (p.position.z - min.z, Vec3::new(0.0, 0.0, -(p.position.z - min.z))),
                    (max.z - p.position.z, Vec3::new(0.0, 0.0, max.z - p.position.z)),
                ];
                let (_, correction) = candidates
                    .into_iter()
                    .min_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal))
                    .unwrap();
                if !vec3_is_finite(correction) {
                    continue;
                }
                p.position += correction;
                let normal = correction.normalize();
                if normal.length_squared() > 0.0 {
                    let velocity = p.position - p.previous;
                    let into_surface = velocity.dot(&normal);
                    if into_surface < 0.0 {
                        p.previous += normal * into_surface;
                    }
                }
            }
        }
    }

    /// The collision loop as it was before the lane-mask scan: union
    /// broadphase plus a scalar per-collider test. Kept verbatim so the
    /// vectorized path can be timed against it and compared bit for bit.
    fn linear_scan_collide(c: &mut Cloth, expanded: &mut Vec<(Vec3, Vec3)>) {
        let radius = if c.config.collision_radius.is_finite() {
            c.config.collision_radius.max(0.0)
        } else {
            0.0
        };
        expanded.clear();
        expanded.reserve(c.colliders.len());
        let mut union_min = Vec3::splat(f32::INFINITY);
        let mut union_max = Vec3::splat(f32::NEG_INFINITY);
        for collider in &c.colliders {
            if !vec3_is_finite(collider.min) || !vec3_is_finite(collider.max) {
                continue;
            }
            let min = collider.min - Vec3::splat(radius);
            let max = collider.max + Vec3::splat(radius);
            union_min = Vec3::new(
                union_min.x.min(min.x),
                union_min.y.min(min.y),
                union_min.z.min(min.z),
            );
            union_max = Vec3::new(
                union_max.x.max(max.x),
                union_max.y.max(max.y),
                union_max.z.max(max.z),
            );
            expanded.push((min, max));
        }
        if expanded.is_empty() {
            return;
        }
        for p in &mut c.particles {
            if p.pinned {
                continue;
            }
            let position = p.position;
            if position.x < union_min.x
                || position.x > union_max.x
                || position.y < union_min.y
                || position.y > union_max.y
                || position.z < union_min.z
                || position.z > union_max.z
            {
                continue;
            }
            for &(min, max) in expanded.iter() {
                let inside = p.position.x >= min.x
                    && p.position.x <= max.x
                    && p.position.y >= min.y
                    && p.position.y <= max.y
                    && p.position.z >= min.z
                    && p.position.z <= max.z;
                if !inside {
                    continue;
                }
                let candidates = [
                    (p.position.x - min.x, Vec3::new(-(p.position.x - min.x), 0.0, 0.0)),
                    (max.x - p.position.x, Vec3::new(max.x - p.position.x, 0.0, 0.0)),
                    (p.position.y - min.y, Vec3::new(0.0, -(p.position.y - min.y), 0.0)),
                    (max.y - p.position.y, Vec3::new(0.0, max.y - p.position.y, 0.0)),
                    (p.position.z - min.z, Vec3::new(0.0, 0.0, -(p.position.z - min.z))),
                    (max.z - p.position.z, Vec3::new(0.0, 0.0, max.z - p.position.z)),
                ];
                let (_, correction) = candidates
                    .into_iter()
                    .min_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal))
                    .unwrap();
                if !vec3_is_finite(correction) {
                    continue;
                }
                p.position += correction;
                let normal = correction.normalize();
                if normal.length_squared() > 0.0 {
                    let velocity = p.position - p.previous;
                    let into_surface = velocity.dot(&normal);
                    if into_surface < 0.0 {
                        p.previous += normal * into_surface;
                    }
                }
            }
        }
    }

    /// Drives the simulation through [`linear_scan_collide`]; a copy of
    /// `Cloth::update`/`step` that only differs in which collision scan runs.
    fn linear_update(c: &mut Cloth, dt: f32, expanded: &mut Vec<(Vec3, Vec3)>) {
        if dt <= 0.0 || !dt.is_finite() {
            return;
        }
        let dt = dt.min(MAX_FRAME_DT);
        let steps = ((dt / MAX_SUBSTEP).ceil() as usize).clamp(1, MAX_SUBSTEPS);
        let h = dt / steps as f32;
        for _ in 0..steps {
            let gravity = c.config.gravity;
            let wind = c.config.wind;
            let accel = Vec3::new(
                finite_component(gravity.x) + finite_component(wind.x),
                finite_component(gravity.y) + finite_component(wind.y),
                finite_component(gravity.z) + finite_component(wind.z),
            );
            let damping = if c.config.damping.is_finite() {
                c.config.damping.clamp(0.0, 1.0)
            } else {
                1.0
            };
            let dt2 = h * h;
            for p in &mut c.particles {
                if p.pinned {
                    continue;
                }
                let velocity = (p.position - p.previous) * damping;
                p.previous = p.position;
                p.position += velocity + accel * dt2;
            }
            for _ in 0..c.config.iterations.max(1) {
                for constraint in &c.constraints {
                    solve_distance(&mut c.particles, constraint);
                }
                linear_scan_collide(c, expanded);
            }
        }
    }

    fn median3(mut samples: Vec<f64>) -> f64 {
        samples.sort_by(f64::total_cmp);
        samples[1]
    }

    /// Times the lane-mask scan against the pre-change linear scan on a
    /// settled cloth. Returns `[update baseline, update lane-mask, collide
    /// baseline, collide lane-mask]` in nanoseconds (medians of three
    /// alternating runs).
    fn measure_scan(collider_count: usize) -> [f64; 4] {
        use std::time::Instant;

        let mut optimized = Cloth::new(
            Vec3::new(-4.0, 4.0, 0.0),
            ClothConfig {
                width: 32,
                height: 32,
                spacing: 0.25,
                ..ClothConfig::default()
            },
        );
        optimized.pin_row(0);
        for i in 0..collider_count {
            let a = i as f32 * 0.7;
            let center = Vec3::new(a.sin() * 4.0, a.cos() * 4.0, ((i % 5) as f32 - 2.0) * 0.3);
            let half = 0.25 + (i % 3) as f32 * 0.15;
            optimized.add_collider(AABB::new(center - Vec3::splat(half), center + Vec3::splat(half)));
        }
        let mut baseline = optimized.clone();
        let mut expanded = Vec::new();

        const WARMUP: usize = 30;
        const REPS: usize = 120;
        for _ in 0..WARMUP {
            optimized.update(1.0 / 60.0);
            linear_update(&mut baseline, 1.0 / 60.0, &mut expanded);
        }

        // Diagnostic: how many particles are actually inside (or resting on)
        // a collider after settling - each of those pays the correction path
        // on every collide() call.
        let radius = optimized.config().collision_radius;
        let touching = optimized
            .particles
            .iter()
            .filter(|p| {
                !p.pinned
                    && optimized.colliders.iter().any(|c| {
                        let min = c.min - Vec3::splat(radius);
                        let max = c.max + Vec3::splat(radius);
                        p.position.x >= min.x
                            && p.position.x <= max.x
                            && p.position.y >= min.y
                            && p.position.y <= max.y
                            && p.position.z >= min.z
                            && p.position.z <= max.z
                    })
            })
            .count();
        println!(
            "  ({collider_count} colliders: {touching}/{} particles touching a collider)",
            optimized.particles.len()
        );

        // Alternate the runs so drifting host load hits both sides.
        let mut update_baseline = Vec::new();
        let mut update_optimized = Vec::new();
        for _ in 0..3 {
            let start = Instant::now();
            for _ in 0..REPS {
                optimized.update(1.0 / 60.0);
            }
            update_optimized.push(start.elapsed().as_nanos() as f64 / REPS as f64);

            let start = Instant::now();
            for _ in 0..REPS {
                linear_update(&mut baseline, 1.0 / 60.0, &mut expanded);
            }
            update_baseline.push(start.elapsed().as_nanos() as f64 / REPS as f64);
        }

        // The scan in isolation: repeated collide() calls on the settled
        // state. This is what the optimization changes; the update number is
        // diluted by the distance solver.
        const SCAN_REPS: usize = 2_000;
        let mut collide_baseline = Vec::new();
        let mut collide_optimized = Vec::new();
        for _ in 0..3 {
            let start = Instant::now();
            for _ in 0..SCAN_REPS {
                optimized.collide();
            }
            collide_optimized.push(start.elapsed().as_nanos() as f64 / SCAN_REPS as f64);

            let start = Instant::now();
            for _ in 0..SCAN_REPS {
                linear_scan_collide(&mut baseline, &mut expanded);
            }
            collide_baseline.push(start.elapsed().as_nanos() as f64 / SCAN_REPS as f64);
        }

        // Both sides ran the same calls, so an exact implementation must have
        // converged to the same state bit for bit.
        for (a, b) in optimized.positions().zip(baseline.positions()) {
            assert_eq!(a, b, "the timed runs diverged");
        }

        [
            median3(update_baseline),
            median3(update_optimized),
            median3(collide_baseline),
            median3(collide_optimized),
        ]
    }

    /// Before/after timing of the collision scan. Run in release with:
    /// `cargo test -p ow-physics --release -j 2 collider_scan_before_after -- --ignored --nocapture`
    /// It asserts nothing about time (shared hosts are noisy); the state
    /// equality inside `measure_scan` also makes it a randomized equivalence
    /// pin over the whole simulation.
    #[test]
    #[ignore = "timing measurement: run with --release -- --ignored --nocapture"]
    fn collider_scan_before_after() {
        for collider_count in [8, 64] {
            let [update_baseline, update_optimized, collide_baseline, collide_optimized] =
                measure_scan(collider_count);
            println!(
                "cloth ({collider_count} colliders): update {update_baseline:.0} -> \
                 {update_optimized:.0} ns ({:.2}x); collide {collide_baseline:.0} -> \
                 {collide_optimized:.0} ns ({:.2}x)",
                update_baseline / update_optimized,
                collide_baseline / collide_optimized,
            );
        }
    }

    /// Times the grid-indexed scan against the same lane scan without the
    /// index on the wide sparse set. Run in release with:
    /// `cargo test -p ow-physics --release -j 2 collider_index_before_after -- --ignored --nocapture`
    /// It asserts nothing about time (shared hosts are noisy).
    #[test]
    #[ignore = "timing measurement: run with --release -- --ignored --nocapture"]
    fn collider_index_before_after() {
        use std::time::Instant;

        let c = wide_sparse_cloth();
        let mut indexed = c.clone();
        let mut unindexed = c.clone();
        // Settle both sides identically before timing.
        for _ in 0..200 {
            indexed.collide_inner(true);
            unindexed.collide_inner(false);
        }

        const REPS: usize = 2_000;
        let mut indexed_samples = Vec::new();
        let mut unindexed_samples = Vec::new();
        for _ in 0..3 {
            let start = Instant::now();
            for _ in 0..REPS {
                indexed.collide_inner(true);
            }
            indexed_samples.push(start.elapsed().as_nanos() as f64 / REPS as f64);

            let start = Instant::now();
            for _ in 0..REPS {
                unindexed.collide_inner(false);
            }
            unindexed_samples.push(start.elapsed().as_nanos() as f64 / REPS as f64);
        }
        let indexed_ns = median3(indexed_samples);
        let unindexed_ns = median3(unindexed_samples);
        println!(
            "collider index: {unindexed_ns:.0} -> {indexed_ns:.0} ns per collide ({:.2}x)",
            unindexed_ns / indexed_ns,
        );
    }

    #[test]
    fn lane_mask_scan_preserves_the_exact_collision_result() {
        // Same bit-exact comparison as the broadphase pin, but with enough
        // colliders (>= SCAN_MIN_COLLIDERS) to run the lane-mask scan, and
        // with overlapping boxes so corrections chain across groups.
        let mut c = cloth();
        for i in 0..40 {
            let a = i as f32 * 0.37;
            let center = Vec3::new(
                -1.0 + a.sin() * 1.5,
                2.0 + a.cos() * 1.5,
                ((i % 4) as f32 - 1.5) * 0.2,
            );
            let half = 0.2 + (i % 3) as f32 * 0.1;
            c.add_collider(AABB::new(center - Vec3::splat(half), center + Vec3::splat(half)));
        }
        c.add_collider(AABB::new(Vec3::splat(500.0), Vec3::splat(501.0)));
        c.add_collider(AABB::new(
            Vec3::splat(f32::NEG_INFINITY),
            Vec3::splat(f32::INFINITY),
        ));
        assert!(c.colliders.len() >= SCAN_MIN_COLLIDERS);

        for _ in 0..30 {
            c.update(1.0 / 60.0);
            let mut reference = c.clone();
            c.collide();
            brute_force_collide(&mut reference);
            for (optimized, expected) in c.particles.iter().zip(&reference.particles) {
                assert_eq!(optimized.position, expected.position);
                assert_eq!(optimized.previous, expected.previous);
            }
        }
    }

    #[test]
    fn collider_index_reduces_candidate_tests_on_a_wide_sparse_set() {
        let c = wide_sparse_cloth();
        let mut indexed = c.clone();
        let mut unindexed = c.clone();
        let indexed_tests = indexed.collide_inner(true);
        let unindexed_tests = unindexed.collide_inner(false);

        // The index must not change a single bit of the result.
        for (a, b) in indexed.positions().zip(unindexed.positions()) {
            assert_eq!(a, b, "the indexed scan changed the result");
        }
        assert!(!indexed.grid.disabled, "the pin must exercise the grid");
        assert!(indexed_tests > 0, "the index tested nothing at all");
        // Non-vacuity: without the index every particle in the union pays for
        // every collider (the union covers the whole sheet here).
        assert!(
            unindexed_tests >= indexed.particles.len() * indexed.colliders.len(),
            "the unindexed baseline did not test every collider per particle: \
             {unindexed_tests}"
        );
        assert!(
            indexed_tests * 8 < unindexed_tests,
            "the index only reduced {unindexed_tests} lane tests to {indexed_tests}"
        );
    }

    #[test]
    fn broadphase_reuses_storage_without_retaining_stale_bounds() {
        let mut c = cloth();
        for i in 0..8 {
            c.add_collider(AABB::new(Vec3::splat(50.0 + i as f32), Vec3::splat(60.0)));
        }
        c.collide();
        let storage = c.expanded_colliders.as_ptr();
        assert_eq!(c.expanded_colliders.len(), 8);
        c.clear_colliders();
        c.add_collider(AABB::new(Vec3::splat(f32::NAN), Vec3::ONE));
        c.collide();
        assert!(c.expanded_colliders.is_empty());
        c.add_collider(AABB::new(Vec3::splat(80.0), Vec3::splat(81.0)));
        c.collide();
        assert_eq!(c.expanded_colliders.len(), 1);
        assert_eq!(c.expanded_colliders.as_ptr(), storage);
    }

    // -----------------------------------------------------------------------
    // Allocation probe
    // -----------------------------------------------------------------------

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
    static ALLOCATOR: CountingAllocator = CountingAllocator;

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

    /// Steady state: once the scratch has grown to the collider count, repeated
    /// `collide()` calls must not allocate. The pin counts real heap
    /// allocations instead of inferring them from a stable pointer: a fresh
    /// `Vec` of the same size class can be served the same address by the
    /// allocator, so pointer and capacity stability alone prove nothing.
    /// The test above covers shrink/regrow; this one covers the hot path a
    /// running simulation actually executes.
    #[test]
    fn broadphase_steady_state_does_not_reallocate() {
        let mut c = cloth();
        // One collider overlapping the sheet and seven far away: both the
        // correction loop and the broadphase rejection run every call.
        c.add_collider(AABB::new(Vec3::new(-2.0, -1.0, -0.2), Vec3::new(2.0, 0.5, 0.2)));
        for i in 0..7 {
            c.add_collider(AABB::new(Vec3::splat(50.0 + i as f32), Vec3::splat(60.0)));
        }
        let before: Vec<Vec3> = c.positions().collect();

        // The first call is allowed to grow the scratch to the collider count.
        let ((), warmup) = measure_allocations(|| c.collide());
        assert!(warmup > 0, "the first collide() must grow the scratch");
        assert_eq!(c.expanded_colliders.len(), 8);
        // The overlapping collider is live: it corrected particles on the way.
        assert!(
            c.positions().zip(&before).any(|(after, before)| after != *before),
            "the near collider must actually correct particles"
        );

        // Non-vacuity: the probe observes the expansion path itself. Emptying
        // the scratch forces the next call to grow it again, exactly like the
        // first one did; a probe that missed that would also miss a
        // re-introduced per-call allocation.
        c.expanded_colliders = Vec::new();
        let ((), regrown) = measure_allocations(|| c.collide());
        assert!(regrown > 0, "the probe failed to observe the expansion path allocating");

        // Steady state: 240 calls with nothing left to grow.
        let ((), steady) = measure_allocations(|| {
            for _ in 0..240 {
                c.collide();
            }
        });
        assert_eq!(steady, 0, "steady-state collide() allocated {steady} times");
        assert_eq!(c.expanded_colliders.len(), 8);
    }

    /// The lane-mask path has its own scratch (`scan_groups`), so its steady
    /// state gets the same no-allocation probe as the expansion scratch above.
    #[test]
    fn lane_mask_steady_state_does_not_reallocate() {
        let mut c = cloth();
        // Enough colliders for the lane-mask path, spread over the sheet.
        for i in 0..40 {
            let a = i as f32 * 0.37;
            let center = Vec3::new(-1.0 + a.sin() * 1.5, 2.0 + a.cos() * 1.5, 0.0);
            c.add_collider(AABB::new(center - Vec3::splat(0.3), center + Vec3::splat(0.3)));
        }
        let ((), warmup) = measure_allocations(|| c.collide());
        assert!(warmup > 0, "the first collide() must grow the lane scratch");
        assert_eq!(c.scan_groups.len(), 40usize.div_ceil(SCAN_LANES));

        let ((), steady) = measure_allocations(|| {
            for _ in 0..240 {
                c.collide();
            }
        });
        assert_eq!(steady, 0, "steady-state collide() allocated {steady} times");
    }

    #[test]
    fn broadphase_preserves_the_exact_collision_result() {
        // Overlapping colliders around and through the sheet, a collider
        // behind it, a far one and a non-finite one: every branch of the
        // collider loop is exercised while the broadphase can prune some.
        let mut c = cloth();
        c.add_collider(AABB::new(Vec3::new(-2.0, -1.0, -0.2), Vec3::new(2.0, 0.5, 0.2)));
        c.add_collider(AABB::new(Vec3::new(-0.5, 0.5, -0.5), Vec3::new(0.5, 1.5, 0.5)));
        c.add_collider(AABB::new(Vec3::new(-3.0, -4.0, 0.1), Vec3::new(3.0, -2.0, 0.4)));
        c.add_collider(AABB::new(Vec3::splat(500.0), Vec3::splat(501.0)));
        c.add_collider(AABB::new(
            Vec3::splat(f32::NEG_INFINITY),
            Vec3::splat(f32::INFINITY),
        ));

        for _ in 0..30 {
            c.update(1.0 / 60.0);
            let mut reference = c.clone();
            c.collide();
            brute_force_collide(&mut reference);
            for (optimized, expected) in c.particles.iter().zip(&reference.particles) {
                assert_eq!(optimized.position, expected.position);
                assert_eq!(optimized.previous, expected.previous);
            }
        }
    }

    #[test]
    fn far_away_collider_is_rejected_by_the_broadphase() {
        // A collider far outside the sheet must not change a single bit of the
        // simulation: its particles never enter the expanded union AABB.
        let mut reference = cloth();
        let mut with_far = cloth();
        with_far.add_collider(AABB::new(Vec3::splat(1000.0), Vec3::splat(1001.0)));
        for _ in 0..120 {
            reference.update(1.0 / 60.0);
            with_far.update(1.0 / 60.0);
            for (a, b) in reference.positions().zip(with_far.positions()) {
                assert_eq!(a, b);
            }
        }
    }

    #[test]
    fn non_finite_forces_and_damping_do_not_poison() {
        let mut c = cloth();
        c.set_wind(Vec3::new(f32::NAN, f32::INFINITY, 0.0));
        c.config_mut().gravity = Vec3::new(0.0, f32::NAN, 0.0);
        c.config_mut().damping = f32::NAN;
        for _ in 0..30 {
            c.update(1.0 / 60.0);
        }
        for p in c.positions() {
            assert!(finite(p), "poisoned by non-finite forces: {p:?}");
        }
    }

    #[test]
    fn pinning_clears_stored_velocity() {
        let mut c = Cloth::new(
            Vec3::new(-1.0, 2.0, 0.0),
            ClothConfig {
                width: 5,
                height: 5,
                spacing: 0.25,
                ..ClothConfig::default()
            },
        );
        for _ in 0..30 {
            c.update(1.0 / 60.0);
        }
        let (x, y) = (2, 4);
        let i = y * c.width() + x;
        assert!(
            c.particles[i].velocity().length() > 1.0e-4,
            "particle should be moving before it is pinned"
        );
        let position = c.particles[i].position;
        c.pin(x, y);
        assert_eq!(c.particles[i].position, position);
        assert_eq!(c.particles[i].velocity(), Vec3::ZERO);
    }

    #[test]
    fn rope_pull_end_ignores_non_finite_input() {
        let mut rope = Rope::new(Vec3::ZERO, 4.0, 10);
        rope.update(1.0 / 60.0);
        let before = rope.end();
        rope.pull_end(Vec3::new(1.0, 0.0, 0.0), f32::NAN);
        assert_eq!(rope.end(), before);
        rope.pull_end(Vec3::new(f32::NAN, 0.0, 0.0), 0.5);
        assert_eq!(rope.end(), before);
        rope.update(1.0 / 60.0);
        assert!(finite(rope.end()), "{:?}", rope.end());
    }

    #[test]
    fn rope_anchor_rejects_non_finite_positions() {
        let mut rope = Rope::new(Vec3::new(1.0, 2.0, 3.0), 4.0, 8);
        rope.set_anchor(Vec3::new(f32::NAN, 0.0, 0.0));
        assert_eq!(rope.anchor(), Vec3::new(1.0, 2.0, 3.0));
        rope.update(1.0 / 60.0);
        assert!(finite(rope.end()), "{:?}", rope.end());
    }

    #[test]
    fn construction_reports_the_simulated_dimensions() {
        let c = Cloth::new(
            Vec3::ZERO,
            ClothConfig {
                width: 0,
                height: 1,
                ..ClothConfig::default()
            },
        );
        assert_eq!((c.width(), c.height()), (2, 2));
        assert_eq!((c.config().width, c.config().height), (2, 2));
        assert_eq!(c.particle_count(), 4);
    }

    #[test]
    fn max_constraint_error_propagates_nan() {
        let mut c = cloth();
        c.particles[20].position = Vec3::new(f32::NAN, 0.0, 0.0);
        assert!(c.max_constraint_error().is_nan());
    }
}
