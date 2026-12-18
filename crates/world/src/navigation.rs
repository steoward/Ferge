//! Grid navigation, A* pathfinding and path smoothing.
//!
//! RAGE-style open worlds navigate pedestrians, police and traffic on baked
//! navigation meshes. The engine keeps a compact walkable grid (a poor man's
//! navmesh cell layer), runs A* with octile distance, forbids diagonal corner
//! cutting, supports per-cell traversal cost, and pulls the resulting cell
//! corridor into a short list of line-of-sight waypoints.
//!
//! Beyond the basics the module supports:
//!
//! * **Bounded smoothing** - string pulling stops after a fixed number of
//!   line-of-sight probes per anchor, which bounds the probe count per anchor.
//!   Each probe still walks the line between the two cells, so plain grid-step
//!   corridors stay linear in the corridor length while portal-heavy corridors
//!   can cost more. Corridors whose uncapped reach fits in the cap smooth
//!   exactly as before.
//! * **Off-mesh links** - [`NavGrid::add_portal`] connects walkable cells that
//!   are separated by walls (doors, stairs, lifts) with an explicit traversal
//!   cost that A* consumes like any other edge.
//! * **Hierarchical search** - on large grids a coarse 8x8-cell cluster graph is
//!   built (and cached in [`NavScratch`]) to supply an admissible, consistent
//!   lower-bound heuristic. A* remains exact; small grids and grids with
//!   portals use the plain heuristic.
//! * **Reusable scratch** - the convenience wrappers ([`NavGrid::find_path`],
//!   [`NavGrid::find_path_cells`]) share a thread-local [`NavScratch`], so
//!   repeated queries do not reallocate the full-grid arrays.
//! * **Baking from level geometry** - [`NavBaker`] rasterises axis-aligned
//!   collider boxes and a heightfield into a walkable grid (agent radius,
//!   height clearance, slope limits) and incrementally re-bakes only the cells
//!   a door or collider change touches.
//!
//! Coordinates are XZ-plane cells; `Vec3::y` is carried through from the grid
//! origin so callers can attach a ground height.

use std::cell::RefCell;
use std::cmp::Ordering;
use std::collections::{BinaryHeap, HashMap};
use std::sync::atomic::{AtomicU64, Ordering as AtomicOrdering};

use ow_math::Vec3;
use ow_physics::{Heightfield, AABB};

const SQRT2: f32 = std::f32::consts::SQRT_2;
const DIAGONAL_COST: f32 = SQRT2;

/// Maximum number of line-of-sight probes per smoothing anchor. Bounding this
/// caps the probe count per anchor; a probe itself costs O(line length), so the
/// bound is linear for grid-step corridors. A corridor whose uncapped reach is
/// within the cap smooths exactly like an unbounded pass.
const SMOOTH_PROBE_CAP: usize = 64;

/// Side length (in cells) of a hierarchy cluster.
const CLUSTER_SIZE: usize = 8;

/// Grids at least this large use the hierarchical heuristic.
const HIERARCHY_MIN_CELLS: usize = 64 * 64;

/// Eight-connected neighbour offsets, orthogonals first for determinism.
const NEIGHBOURS: [(isize, isize, bool); 8] = [
    (1, 0, false),
    (-1, 0, false),
    (0, 1, false),
    (0, -1, false),
    (1, 1, true),
    (1, -1, true),
    (-1, 1, true),
    (-1, -1, true),
];

/// Saturates an `f64` coordinate into the finite `f32` range (NaN becomes 0).
fn saturate_f32(value: f64) -> f32 {
    if value.is_nan() {
        0.0
    } else {
        value.clamp(f64::from(f32::MIN), f64::from(f32::MAX)) as f32
    }
}

/// Monotonic stamp so cached cluster graphs in a [`NavScratch`] can be keyed to
/// an exact grid state, even across clones and reused scratch objects.
static NEXT_GRID_VERSION: AtomicU64 = AtomicU64::new(1);

thread_local! {
    /// Shared scratch for the convenience wrappers. One per thread keeps
    /// repeated queries allocation-free without forcing callers to pass state.
    ///
    /// The borrow is held for the whole query, so a nested query on the same
    /// thread cannot reuse it. Both wrappers therefore ask for the scratch with
    /// `try_borrow_mut` and fall back to a freshly allocated [`NavScratch`] when
    /// the borrow fails (see `find_path`/`find_path_cells`): a re-entrant call
    /// costs an allocation and returns a correct path, it never panics. The
    /// fallback cannot recurse because it does not touch this thread-local
    /// again.
    static NAV_SCRATCH: RefCell<NavScratch> = RefCell::new(NavScratch::default());
}

/// A walkable-cell grid with traversal costs and off-mesh links.
#[derive(Clone, Debug)]
pub struct NavGrid {
    width: usize,
    height: usize,
    cell_size: f32,
    origin: Vec3,
    blocked: Vec<bool>,
    cost: Vec<f32>,
    /// Directed off-mesh links keyed by source cell index.
    portals: HashMap<usize, Vec<PortalLink>>,
    /// Changes whenever anything that affects pathfinding changes.
    version: u64,
}

/// A directed off-mesh link.
#[derive(Clone, Copy, Debug)]
struct PortalLink {
    to: usize,
    cost: f32,
}

impl NavGrid {
    /// Fully walkable grid; `origin` is the corner of cell `(0, 0)`.
    ///
    /// Keep-out and degenerate inputs are repaired rather than rejected: `width`
    /// and `height` are raised to at least 1, a non-finite or non-positive
    /// `cell_size` becomes `1.0`, and a non-finite `origin` becomes
    /// [`Vec3::ZERO`]. Cell coordinates are therefore always interpolable.
    ///
    /// # Panics
    ///
    /// Panics if `width * height` overflows `usize`. The grid is dense (one
    /// entry per cell), so such a request could not be allocated anyway;
    /// callers must validate their dimensions instead of relying on a silent
    /// wrap, which would build a short grid indexing past its arrays.
    pub fn new(width: usize, height: usize, cell_size: f32, origin: Vec3) -> Self {
        let width = width.max(1);
        let height = height.max(1);
        let cell_size = if cell_size.is_finite() && cell_size > 0.0 {
            cell_size
        } else {
            1.0
        };
        let origin = if origin.x.is_finite() && origin.y.is_finite() && origin.z.is_finite() {
            origin
        } else {
            Vec3::ZERO
        };
        let count = width
            .checked_mul(height)
            .expect("NavGrid cell count overflow");
        Self {
            width,
            height,
            cell_size,
            origin,
            blocked: vec![false; count],
            cost: vec![1.0; count],
            portals: HashMap::new(),
            version: NEXT_GRID_VERSION.fetch_add(1, AtomicOrdering::Relaxed),
        }
    }

    /// Builds a grid where every listed `(x, z)` cell is blocked.
    pub fn with_blocked(
        width: usize,
        height: usize,
        cell_size: f32,
        origin: Vec3,
        blocked: &[(usize, usize)],
    ) -> Self {
        let mut grid = Self::new(width, height, cell_size, origin);
        for &(x, z) in blocked {
            grid.set_blocked(x, z, true);
        }
        grid
    }

    pub fn width(&self) -> usize {
        self.width
    }

    pub fn height(&self) -> usize {
        self.height
    }

    pub fn cell_size(&self) -> f32 {
        self.cell_size
    }

    pub fn origin(&self) -> Vec3 {
        self.origin
    }

    pub fn cell_count(&self) -> usize {
        self.width * self.height
    }

    fn index(&self, x: usize, z: usize) -> usize {
        z * self.width + x
    }

    fn touch(&mut self) {
        self.version = NEXT_GRID_VERSION.fetch_add(1, AtomicOrdering::Relaxed);
    }

    pub fn in_bounds(&self, x: usize, z: usize) -> bool {
        x < self.width && z < self.height
    }

    pub fn is_blocked(&self, x: usize, z: usize) -> bool {
        !self.in_bounds(x, z) || self.blocked[self.index(x, z)]
    }

    pub fn is_walkable(&self, x: usize, z: usize) -> bool {
        self.in_bounds(x, z) && !self.blocked[self.index(x, z)]
    }

    pub fn set_blocked(&mut self, x: usize, z: usize, blocked: bool) {
        if self.in_bounds(x, z) {
            let i = self.index(x, z);
            if self.blocked[i] != blocked {
                self.blocked[i] = blocked;
                self.touch();
            }
        }
    }

    /// Extra traversal multiplier (clamped to `1..=8`). Roads can be cheaper
    /// than deep snow, for example.
    pub fn set_cost(&mut self, x: usize, z: usize, cost: f32) {
        if self.in_bounds(x, z) {
            let i = self.index(x, z);
            let cost = if cost.is_finite() {
                cost.clamp(1.0, 8.0)
            } else {
                1.0
            };
            if self.cost[i] != cost {
                self.cost[i] = cost;
                self.touch();
            }
        }
    }

    pub fn cost(&self, x: usize, z: usize) -> f32 {
        if self.in_bounds(x, z) {
            self.cost[self.index(x, z)]
        } else {
            f32::INFINITY
        }
    }

    pub fn cell_at(&self, world: Vec3) -> Option<(usize, usize)> {
        if !self.cell_size.is_finite() || self.cell_size <= 0.0 {
            return None;
        }
        let fx = (world.x - self.origin.x) / self.cell_size;
        let fz = (world.z - self.origin.z) / self.cell_size;
        // NaN compares false against everything and would floor-cast to cell
        // 0; reject non-finite coordinates explicitly.
        if !fx.is_finite() || !fz.is_finite() || fx < 0.0 || fz < 0.0 {
            return None;
        }
        let x = fx.floor() as usize;
        let z = fz.floor() as usize;
        self.in_bounds(x, z).then_some((x, z))
    }

    /// Centre of a cell in world space.
    pub fn world_of(&self, x: usize, z: usize) -> Vec3 {
        // Compute in f64 and saturate: `(x + 0.5) * cell_size` overflows f32
        // for a huge (but finite, and public) cell size, which then makes
        // path lengths NaN through `inf - inf`.
        let px = f64::from(self.origin.x) + (x as f64 + 0.5) * f64::from(self.cell_size);
        let pz = f64::from(self.origin.z) + (z as f64 + 0.5) * f64::from(self.cell_size);
        let py = if self.origin.y.is_finite() {
            self.origin.y
        } else {
            0.0
        };
        Vec3::new(saturate_f32(px), py, saturate_f32(pz))
    }

    /// Nearest walkable cell on expanding rings, used to tolerate endpoints
    /// that sit inside a wall or on the edge of the walkable area.
    pub fn nearest_walkable(
        &self,
        cell: (usize, usize),
        max_radius: usize,
    ) -> Option<(usize, usize)> {
        if self.is_walkable(cell.0, cell.1) {
            return Some(cell);
        }
        // Saturate instead of wrapping: a huge radius must not become a
        // negative `isize` (empty range) and the scan is intrinsically
        // quadratic, so it never needs to exceed the grid extent.
        let limit = self.width.max(self.height).saturating_sub(1);
        let max_radius = max_radius.min(limit);
        let max_radius = isize::try_from(max_radius).unwrap_or(isize::MAX);
        for radius in 1..=max_radius {
            for dz in -radius..=radius {
                for dx in -radius..=radius {
                    if dx.abs() != radius && dz.abs() != radius {
                        continue;
                    }
                    let Some(x) = cell.0.checked_add_signed(dx) else {
                        continue;
                    };
                    let Some(z) = cell.1.checked_add_signed(dz) else {
                        continue;
                    };
                    if self.is_walkable(x, z) {
                        return Some((x, z));
                    }
                }
            }
        }
        None
    }

    // ---------------------------------------------------------------------
    // Off-mesh links (portals)
    // ---------------------------------------------------------------------

    /// Adds a bidirectional off-mesh link between two walkable cells, for
    /// example the two sides of a door or the bottom and top of a staircase.
    ///
    /// `cost` is the traversal cost in world units. It is clamped to at least
    /// the octile distance between the cells so A*'s heuristic stays
    /// consistent and the search stays optimal. Invalid endpoints (out of
    /// bounds, blocked, or identical) are ignored, as are non-finite or
    /// non-positive costs.
    pub fn add_portal(&mut self, from: (usize, usize), to: (usize, usize), cost: f32) {
        let Some(cost) = self.portal_cost(from, to, cost) else {
            return;
        };
        self.insert_portal(from, to, cost);
        self.insert_portal(to, from, cost);
        self.touch();
    }

    /// Adds a single-direction off-mesh link (a drop-down ledge, for example).
    pub fn add_portal_one_way(&mut self, from: (usize, usize), to: (usize, usize), cost: f32) {
        let Some(cost) = self.portal_cost(from, to, cost) else {
            return;
        };
        self.insert_portal(from, to, cost);
        self.touch();
    }

    /// Removes every off-mesh link.
    pub fn clear_portals(&mut self) {
        if !self.portals.is_empty() {
            self.portals.clear();
            self.touch();
        }
    }

    /// Number of directed off-mesh links currently registered.
    pub fn portal_count(&self) -> usize {
        self.portals.values().map(Vec::len).sum()
    }

    fn portal_cost(&self, from: (usize, usize), to: (usize, usize), cost: f32) -> Option<f32> {
        if from == to
            || !self.is_walkable(from.0, from.1)
            || !self.is_walkable(to.0, to.1)
        {
            return None;
        }
        // Reject non-finite and non-positive requests instead of silently
        // turning them into the cheapest admissible link: a caller asking for
        // an impassable (or nonsense) link must not get a short cut. Finite
        // costs are still raised to the octile floor so the heuristic stays
        // consistent.
        if !cost.is_finite() || cost <= 0.0 {
            return None;
        }
        let min_cost = self.heuristic(from.0, from.1, to.0, to.1);
        Some(cost.max(min_cost))
    }

    fn insert_portal(&mut self, from: (usize, usize), to: (usize, usize), cost: f32) {
        let from_i = self.index(from.0, from.1);
        let to_i = self.index(to.0, to.1);
        let links = self.portals.entry(from_i).or_default();
        if let Some(link) = links.iter_mut().find(|link| link.to == to_i) {
            link.cost = link.cost.min(cost);
        } else {
            links.push(PortalLink { to: to_i, cost });
            links.sort_by_key(|link| link.to);
        }
    }

    // ---------------------------------------------------------------------
    // Pathfinding entry points
    // ---------------------------------------------------------------------

    /// Plans a path between two world positions. Blocked endpoints are
    /// snapped up to four cells away. Uses the thread-local scratch.
    pub fn find_path(&self, start: Vec3, goal: Vec3) -> Option<NavPath> {
        NAV_SCRATCH
            .try_with(|scratch| match scratch.try_borrow_mut() {
                Ok(mut scratch) => self.find_path_with(start, goal, &mut scratch),
                // Re-entrant call on the same thread (a future hook calling back
                // into the query path): degrade to a fresh scratch instead of
                // panicking on the double mutable borrow.
                Err(_) => self.find_path_with(start, goal, &mut NavScratch::default()),
            })
            // The thread-local is already destroyed during thread teardown
            // (`with` would panic there): answer with a fresh scratch.
            .unwrap_or_else(|_| self.find_path_with(start, goal, &mut NavScratch::default()))
    }

    /// [`Self::find_path`] reusing caller-owned scratch buffers, so repeated
    /// queries allocate nothing after the first call.
    pub fn find_path_with(
        &self,
        start: Vec3,
        goal: Vec3,
        scratch: &mut NavScratch,
    ) -> Option<NavPath> {
        let start_cell = self.cell_at(start)?;
        let goal_cell = self.cell_at(goal)?;
        let start_cell = self.nearest_walkable(start_cell, 4)?;
        let goal_cell = self.nearest_walkable(goal_cell, 4)?;
        let mut path = self.find_path_cells_with(start_cell, goal_cell, scratch)?;
        // Keep the start/goal cell centre as a waypoint before substituting the
        // caller's exact position. Smoothing validates segments between cell
        // centres, so the shifted first/last segment was never validated and
        // could cut through a blocked neighbour. The exact point and the centre
        // live in the same walkable cell, so that short segment is always safe.
        let surface_y = if self.origin.y.is_finite() {
            self.origin.y
        } else {
            0.0
        };
        if self.cell_at(start) == Some(start_cell) {
            let exact = Vec3::new(start.x, surface_y, start.z);
            match path.points.first().copied() {
                Some(first) if first != exact => path.points.insert(0, exact),
                None => path.points.push(exact),
                _ => {}
            }
        }
        if self.cell_at(goal) == Some(goal_cell) {
            let exact = Vec3::new(goal.x, surface_y, goal.z);
            match path.points.last().copied() {
                Some(last) if last != exact => path.points.push(exact),
                None => path.points.push(exact),
                _ => {}
            }
        }
        path.length = saturate_f32(
            path.points
                .windows(2)
                .map(|w| f64::from((w[1] - w[0]).length()))
                .fold(0.0f64, |total, segment| total + segment),
        );
        Some(path)
    }

    /// A* over cells, returning the smoothed corridor. Uses the thread-local
    /// scratch.
    pub fn find_path_cells(
        &self,
        start: (usize, usize),
        goal: (usize, usize),
    ) -> Option<NavPath> {
        NAV_SCRATCH
            .try_with(|scratch| match scratch.try_borrow_mut() {
                Ok(mut scratch) => self.find_path_cells_with(start, goal, &mut scratch),
                Err(_) => self.find_path_cells_with(start, goal, &mut NavScratch::default()),
            })
            .unwrap_or_else(|_| {
                self.find_path_cells_with(start, goal, &mut NavScratch::default())
            })
    }

    /// A* over cells with reusable scratch storage.
    pub fn find_path_cells_with(
        &self,
        start: (usize, usize),
        goal: (usize, usize),
        scratch: &mut NavScratch,
    ) -> Option<NavPath> {
        self.find_path_cells_impl(start, goal, scratch, self.use_hierarchy())
    }

    /// Large grids without portals use the cluster heuristic. Portals bypass
    /// the hierarchy because the coarse graph does not model them.
    fn use_hierarchy(&self) -> bool {
        self.portals.is_empty() && self.cell_count() >= HIERARCHY_MIN_CELLS
    }

    fn find_path_cells_impl(
        &self,
        start: (usize, usize),
        goal: (usize, usize),
        scratch: &mut NavScratch,
        hierarchical: bool,
    ) -> Option<NavPath> {
        if !self.is_walkable(start.0, start.1) || !self.is_walkable(goal.0, goal.1) {
            return None;
        }
        let start_i = self.index(start.0, start.1);
        let goal_i = self.index(goal.0, goal.1);
        let generation = scratch.begin(self.cell_count());

        // Portals are not modelled by the coarse graph, so a portal grid must
        // never use the cluster heuristic even if a caller asks for it: across
        // a portal edge the coarse distance can exceed the true remaining cost
        // (inadmissible). The public entry point already picks `false` for
        // portal grids; enforcing it here keeps the invariant local.
        let mut hierarchical = hierarchical && self.portals.is_empty();
        if hierarchical {
            self.prepare_cluster_heuristic(goal, scratch);
            // If the coarse graph cannot see the start cluster, fall back
            // instead of trusting an infinite heuristic.
            if !scratch.cluster_dist[self.cluster_index(start.0, start.1)].is_finite() {
                hierarchical = false;
            }
        }

        let NavScratch {
            g,
            came,
            seen,
            closed,
            heap,
            cluster_dist,
            ..
        } = scratch;
        let cluster_h: Option<&[f32]> = if hierarchical {
            Some(cluster_dist.as_slice())
        } else {
            None
        };

        g[start_i] = 0.0;
        seen[start_i] = generation;
        heap.push(Open {
            f: self.heuristic_with(start.0, start.1, goal.0, goal.1, cluster_h),
            index: start_i,
        });

        while let Some(Open { index, .. }) = heap.pop() {
            if closed[index] == generation {
                continue;
            }
            if index == goal_i {
                let cost = g[index];
                let cells = self.reconstruct(came, start_i, goal_i);
                return Some(self.build_path(&cells, cost));
            }
            closed[index] = generation;
            let current_g = g[index];
            let (x, z) = (index % self.width, index / self.width);
            for (dx, dz, diagonal) in NEIGHBOURS {
                let nx = x as isize + dx;
                let nz = z as isize + dz;
                if nx < 0 || nz < 0 {
                    continue;
                }
                let (nx, nz) = (nx as usize, nz as usize);
                if self.is_blocked(nx, nz) {
                    continue;
                }
                if diagonal {
                    // Both orthogonal cells must be open, otherwise the agent
                    // would clip through a wall corner.
                    let sx = (x as isize + dx) as usize;
                    let sz = z;
                    let tx = x;
                    let tz = (z as isize + dz) as usize;
                    if self.is_blocked(sx, sz) || self.is_blocked(tx, tz) {
                        continue;
                    }
                }
                let ni = self.index(nx, nz);
                let step = if diagonal { DIAGONAL_COST } else { 1.0 }
                    * self.cost[ni]
                    * self.cell_size;
                let tentative = current_g + step;
                let known = seen[ni] == generation;
                if !known || tentative < g[ni] {
                    g[ni] = tentative;
                    came[ni] = index;
                    seen[ni] = generation;
                    // Re-open a closed node when a strictly better cost is
                    // found; otherwise its successors would never benefit.
                    if closed[ni] == generation {
                        closed[ni] = generation.wrapping_sub(1);
                    }
                    let f = tentative + self.heuristic_with(nx, nz, goal.0, goal.1, cluster_h);
                    heap.push(Open { f, index: ni });
                }
            }

            // Off-mesh links are regular A* edges with an explicit cost.
            if let Some(links) = self.portals.get(&index) {
                for link in links {
                    let (px, pz) = (link.to % self.width, link.to / self.width);
                    if self.is_blocked(px, pz) {
                        continue;
                    }
                    let tentative = current_g + link.cost;
                    let known = seen[link.to] == generation;
                    if !known || tentative < g[link.to] {
                        g[link.to] = tentative;
                        came[link.to] = index;
                        seen[link.to] = generation;
                        if closed[link.to] == generation {
                            closed[link.to] = generation.wrapping_sub(1);
                        }
                        let f = tentative
                            + self.heuristic_with(px, pz, goal.0, goal.1, cluster_h);
                        heap.push(Open {
                            f,
                            index: link.to,
                        });
                    }
                }
            }
        }
        None
    }

    fn heuristic(&self, x: usize, z: usize, gx: usize, gz: usize) -> f32 {
        let dx = (x as isize - gx as isize).unsigned_abs() as f32;
        let dz = (z as isize - gz as isize).unsigned_abs() as f32;
        let (max, min) = (dx.max(dz), dx.min(dz));
        (max + (SQRT2 - 1.0) * min) * self.cell_size
    }

    /// Octile heuristic, optionally raised by the admissible cluster-graph
    /// distance. Taking the maximum of two consistent heuristics stays
    /// consistent, so A* remains optimal.
    fn heuristic_with(
        &self,
        x: usize,
        z: usize,
        gx: usize,
        gz: usize,
        cluster_h: Option<&[f32]>,
    ) -> f32 {
        let base = self.heuristic(x, z, gx, gz);
        match cluster_h {
            Some(h) => {
                let d = h[self.cluster_index(x, z)];
                if d.is_finite() {
                    base.max(d)
                } else {
                    base
                }
            }
            None => base,
        }
    }

    fn reconstruct(&self, came: &[usize], start: usize, goal: usize) -> Vec<(usize, usize)> {
        let mut cells = Vec::new();
        let mut current = goal;
        cells.push((current % self.width, current / self.width));
        while current != start {
            current = came[current];
            if current == usize::MAX {
                return Vec::new();
            }
            cells.push((current % self.width, current / self.width));
        }
        cells.reverse();
        cells
    }

    // ---------------------------------------------------------------------
    // Hierarchical (cluster) graph
    // ---------------------------------------------------------------------

    fn cluster_dims(&self) -> (usize, usize) {
        (
            self.width.div_ceil(CLUSTER_SIZE),
            self.height.div_ceil(CLUSTER_SIZE),
        )
    }

    fn cluster_index(&self, x: usize, z: usize) -> usize {
        let (cw, _) = self.cluster_dims();
        (z / CLUSTER_SIZE) * cw + x / CLUSTER_SIZE
    }

    /// Builds (or reuses) the coarse graph and runs Dijkstra from the goal
    /// cluster. The resulting distances are a lower bound on remaining cost.
    fn prepare_cluster_heuristic(&self, goal: (usize, usize), scratch: &mut NavScratch) {
        let (cw, ch) = self.cluster_dims();
        let count = cw * ch;
        let key = (self.version, self.width, self.height);
        if scratch.cluster_key != Some(key) {
            self.rebuild_cluster_graph(scratch, count);
            scratch.cluster_key = Some(key);
        }

        let NavScratch {
            cluster_dist,
            cluster_heap,
            cluster_edges,
            ..
        } = scratch;

        cluster_dist.clear();
        cluster_dist.resize(count, f32::INFINITY);
        cluster_heap.clear();

        let goal_cluster = self.cluster_index(goal.0, goal.1);
        cluster_dist[goal_cluster] = 0.0;
        cluster_heap.push(Open {
            f: 0.0,
            index: goal_cluster,
        });

        while let Some(Open { f, index }) = cluster_heap.pop() {
            if f > cluster_dist[index] {
                continue;
            }
            for &(to, weight) in &cluster_edges[index] {
                let to = to as usize;
                let next = f + weight;
                if next < cluster_dist[to] {
                    cluster_dist[to] = next;
                    cluster_heap.push(Open {
                        f: next,
                        index: to,
                    });
                }
            }
        }
    }

    fn rebuild_cluster_graph(&self, scratch: &mut NavScratch, count: usize) {
        for edges in &mut scratch.cluster_edges {
            edges.clear();
        }
        scratch.cluster_edges.resize_with(count, Vec::new);

        let mut push_edge = |from: usize, to: usize, cost: f32| {
            let list = &mut scratch.cluster_edges[from];
            if let Some(edge) = list.iter_mut().find(|(target, _)| *target == to as u32) {
                edge.1 = edge.1.min(cost);
            } else {
                list.push((to as u32, cost));
            }
        };

        for z in 0..self.height {
            for x in 0..self.width {
                if self.is_blocked(x, z) {
                    continue;
                }
                let from = self.cluster_index(x, z);
                for (dx, dz, diagonal) in NEIGHBOURS {
                    let nx = x as isize + dx;
                    let nz = z as isize + dz;
                    if nx < 0 || nz < 0 {
                        continue;
                    }
                    let (nx, nz) = (nx as usize, nz as usize);
                    if self.is_blocked(nx, nz) {
                        continue;
                    }
                    if diagonal {
                        let sx = (x as isize + dx) as usize;
                        let sz = z;
                        let tx = x;
                        let tz = (z as isize + dz) as usize;
                        if self.is_blocked(sx, sz) || self.is_blocked(tx, tz) {
                            continue;
                        }
                    }
                    let to = self.cluster_index(nx, nz);
                    if to == from {
                        continue;
                    }
                    let step = if diagonal { DIAGONAL_COST } else { 1.0 }
                        * self.cost[self.index(nx, nz)]
                        * self.cell_size;
                    // Symmetric minimum: the cheapest crossing in either
                    // direction is still a lower bound for both directions.
                    push_edge(from, to, step);
                    push_edge(to, from, step);
                }
            }
        }

        for edges in &mut scratch.cluster_edges {
            edges.sort_by_key(|&(target, _)| target);
        }
    }

    // ---------------------------------------------------------------------
    // Smoothing
    // ---------------------------------------------------------------------

    fn build_path(&self, cells: &[(usize, usize)], cost: f32) -> NavPath {
        if cells.is_empty() {
            return NavPath {
                points: Vec::new(),
                cells: Vec::new(),
                length: 0.0,
                cost,
            };
        }
        let keep = self.smooth_indices(cells, SMOOTH_PROBE_CAP);
        let points: Vec<Vec3> = keep.iter().map(|&i| self.world_of(cells[i].0, cells[i].1)).collect();
        let length = points.windows(2).map(|w| (w[1] - w[0]).length()).sum();
        NavPath {
            points,
            cells: cells.to_vec(),
            length,
            cost,
        }
    }

    /// Greedy string pulling. Each anchor performs at most `probe_cap`
    /// line-of-sight probes. A probe itself walks the line between the two
    /// cells, so the probe count is bounded but the total work is linear only
    /// for grid-step corridors; portal-heavy corridors can cost more. A cap of
    /// [`usize::MAX`] is the original unbounded behaviour.
    fn smooth_indices(&self, cells: &[(usize, usize)], probe_cap: usize) -> Vec<usize> {
        if cells.is_empty() {
            return Vec::new();
        }
        let mut keep = vec![0usize];
        let mut anchor = 0usize;
        while anchor + 1 < cells.len() {
            let mut reach = anchor + 1;
            let mut probe = anchor + 2;
            let mut probes = 0usize;
            while probe < cells.len() && probes < probe_cap {
                probes += 1;
                if self.line_walkable(cells[anchor], cells[probe]) {
                    reach = probe;
                    probe += 1;
                } else {
                    break;
                }
            }
            keep.push(reach);
            anchor = reach;
        }
        keep
    }

    /// Supercover walk between two cell centres; a diagonal step also requires
    /// both side cells to be open so smoothing cannot cut corners.
    pub fn line_walkable(&self, a: (usize, usize), b: (usize, usize)) -> bool {
        // The Bresenham arithmetic below is isize-sized: coordinates beyond
        // the grid can exceed it and overflow (debug panic / wrapped release
        // walk). Out-of-bounds endpoints are rejected by the walk itself, so
        // refusing them up front is behaviour-preserving.
        if !self.in_bounds(a.0, a.1) || !self.in_bounds(b.0, b.1) {
            return false;
        }
        let (mut x, mut z) = (a.0 as isize, a.1 as isize);
        let (x1, z1) = (b.0 as isize, b.1 as isize);
        let dx = (x1 - x).abs();
        let dz = (z1 - z).abs();
        let sx = if x1 > x { 1 } else { -1 };
        let sz = if z1 > z { 1 } else { -1 };
        let mut err = dx - dz;

        loop {
            if x < 0 || z < 0 || !self.is_walkable(x as usize, z as usize) {
                return false;
            }
            if x == x1 && z == z1 {
                return true;
            }
            let e2 = 2 * err;
            let step_x = e2 > -dz;
            let step_z = e2 < dx;
            if step_x
                && step_z
                && (!self.is_walkable((x + sx) as usize, z as usize)
                    || !self.is_walkable(x as usize, (z + sz) as usize))
            {
                return false;
            }
            if step_x {
                err -= dz;
                x += sx;
            }
            if step_z {
                err += dx;
                z += sz;
            }
        }
    }
}

/// Result of a navigation query.
#[derive(Clone, Debug, Default)]
pub struct NavPath {
    /// Smoothed world-space waypoints, start first.
    pub points: Vec<Vec3>,
    /// Raw cell corridor before smoothing.
    pub cells: Vec<(usize, usize)>,
    /// Total length of the smoothed polyline.
    pub length: f32,
    /// Traversal cost accumulated by A*, including cell costs, diagonals and
    /// off-mesh links.
    pub cost: f32,
}

impl NavPath {
    pub fn is_empty(&self) -> bool {
        self.points.is_empty()
    }

    pub fn destination(&self) -> Option<Vec3> {
        self.points.last().copied()
    }
}

/// Reusable A* storage. One `NavScratch` per pathfinding agent or thread
/// removes the per-query allocation of the cost/visited arrays and caches the
/// coarse cluster graph between queries on an unchanged grid.
#[derive(Default)]
pub struct NavScratch {
    g: Vec<f32>,
    came: Vec<usize>,
    seen: Vec<u32>,
    closed: Vec<u32>,
    generation: u32,
    heap: BinaryHeap<Open>,
    /// Grid state the cached cluster graph was built for.
    cluster_key: Option<(u64, usize, usize)>,
    cluster_edges: Vec<Vec<(u32, f32)>>,
    cluster_dist: Vec<f32>,
    cluster_heap: BinaryHeap<Open>,
}

impl NavScratch {
    /// Starts a new generation, growing the arrays once for the largest grid.
    fn begin(&mut self, cells: usize) -> u32 {
        if self.g.len() < cells {
            self.g.resize(cells, 0.0);
            self.came.resize(cells, usize::MAX);
            self.seen.resize(cells, 0);
            self.closed.resize(cells, 0);
            // Do NOT reset the generation here. The freshly resized prefix
            // keeps stamps from earlier queries, and resetting would make the
            // next generation collide with them (stale cells treated as
            // seen/closed). Incrementing below keeps every old stamp distinct;
            // the wrap-to-zero branch re-zeroes when the counter wraps.
        }
        self.heap.clear();
        self.generation = self.generation.wrapping_add(1);
        if self.generation == 0 {
            self.seen.fill(0);
            self.closed.fill(0);
            self.generation = 1;
        }
        self.generation
    }
}

#[derive(Clone, Copy)]
struct Open {
    f: f32,
    index: usize,
}

impl PartialEq for Open {
    fn eq(&self, other: &Self) -> bool {
        self.f == other.f && self.index == other.index
    }
}

impl Eq for Open {}

impl Ord for Open {
    fn cmp(&self, other: &Self) -> Ordering {
        // Reverse the float comparison so BinaryHeap is a min-heap; ties break
        // on the cell index to keep runs deterministic.
        other
            .f
            .partial_cmp(&self.f)
            .unwrap_or(Ordering::Equal)
            .then_with(|| other.index.cmp(&self.index))
    }
}

impl PartialOrd for Open {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

// ---------------------------------------------------------------------------
// Baking: colliders + heightfield -> NavGrid
// ---------------------------------------------------------------------------

/// Default cap on the number of cells a bake may allocate.
///
/// At roughly 14 bytes of baker state per cell this is about 56 MiB, far more
/// than a district-sized level needs at a 1 m grid.
const DEFAULT_MAX_BAKE_CELLS: usize = 4_194_304;

/// Tuning for [`NavBaker`].
///
/// Hostile values are repaired by [`NavBakeConfig::sanitized`], which the
/// baker applies on entry; see [`NavBaker`] for the full input policy.
#[derive(Clone, Copy, Debug)]
pub struct NavBakeConfig {
    /// World units per grid cell.
    pub cell_size: f32,
    /// Agent radius in world units. Obstacles are expanded by it, so a gap
    /// narrower than twice the radius is not walkable. Zero is valid.
    pub agent_radius: f32,
    /// Agent height in world units. An obstacle only blocks a cell when it
    /// overlaps the agent's vertical span above the ground.
    pub agent_height: f32,
    /// Height the agent can step over. Obstacles whose top is at most this
    /// far above the ground do not block.
    pub max_step: f32,
    /// Maximum walkable slope, as rise over run. Steeper cells are blocked.
    pub max_slope: f32,
    /// Extra traversal cost per unit of slope (flat ground stays at 1).
    pub slope_cost: f32,
    /// Largest grid the bake may allocate; exceeding it panics.
    pub max_cells: usize,
}

impl Default for NavBakeConfig {
    fn default() -> Self {
        Self {
            cell_size: 1.0,
            agent_radius: 0.5,
            agent_height: 1.8,
            max_step: 0.3,
            max_slope: 0.75,
            slope_cost: 2.0,
            max_cells: DEFAULT_MAX_BAKE_CELLS,
        }
    }
}

impl NavBakeConfig {
    /// Repairs hostile configuration values.
    ///
    /// A non-finite or non-positive `cell_size` becomes the default; every
    /// other non-finite scalar falls back to its [`Default`] value. Finite
    /// sizes, slopes and costs are clamped to at least zero, `max_step` is
    /// clamped to `agent_height` (so the clearance interval never inverts)
    /// and `max_cells` is at least one.
    pub fn sanitized(self) -> Self {
        let defaults = Self::default();
        let non_negative = |value: f32, fallback: f32| {
            if value.is_finite() {
                value.max(0.0)
            } else {
                fallback
            }
        };
        let agent_height = non_negative(self.agent_height, defaults.agent_height);
        Self {
            cell_size: if self.cell_size.is_finite() && self.cell_size > 0.0 {
                self.cell_size
            } else {
                defaults.cell_size
            },
            agent_radius: non_negative(self.agent_radius, defaults.agent_radius),
            agent_height,
            max_step: non_negative(self.max_step, defaults.max_step).min(agent_height),
            max_slope: non_negative(self.max_slope, defaults.max_slope),
            slope_cost: non_negative(self.slope_cost, defaults.slope_cost),
            max_cells: self.max_cells.max(1),
        }
    }
}

/// Stable handle for an obstacle registered with a [`NavBaker`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct NavObstacleId(u32);

impl NavObstacleId {
    /// Raw handle value.
    pub fn value(self) -> u32 {
        self.0
    }
}

#[derive(Clone, Copy, Debug)]
struct NavObstacleRecord {
    /// Normalised box; non-finite spans were widened to the whole axis.
    rect: AABB,
    enabled: bool,
}

/// Bakes and incrementally maintains a walkable [`NavGrid`] from level
/// geometry.
///
/// A bake rasterises axis-aligned collider boxes and a [`Heightfield`] onto a
/// grid:
///
/// * a cell is walkable only when the heightfield has a finite height and a
///   walkable normal there (cells outside its footprint are blocked);
/// * a slope above [`NavBakeConfig::max_slope`] blocks a cell, and walkable
///   slope raises its traversal cost;
/// * an obstacle blocks a cell when it covers the cell centre after being
///   expanded by the agent radius in XZ, and its vertical span overlaps
///   `(ground + max_step, ground + agent_height)`. Obstacles below the step
///   height (kerbs) and above the agent's head (bridges) therefore do not
///   block.
///
/// Obstacles are registered after the bake and can be moved, disabled (an
/// opened door) or removed; each change re-evaluates only the cells the
/// obstacle covers, which [`Self::last_updated_cells`] reports. Overlapping
/// obstacles are counted per cell, so removing one keeps cells covered by
/// another blocked.
///
/// # Hostile input
///
/// The bake repairs what has an obvious meaning and blocks what it cannot
/// trust; it never invents walkable space:
///
/// * Bounds and obstacle boxes are normalised per axis, so an inverted
///   rectangle behaves exactly like its sorted equivalent.
/// * A non-finite bounds coordinate becomes `0` (a degenerate extent bakes a
///   single cell).
/// * A non-finite obstacle coordinate widens that obstacle to the whole grid
///   on the affected axis, so it blocks instead of silently disappearing.
/// * Non-finite heightfield samples, cells outside the heightfield footprint
///   and cells under an unusable heightfield (fewer than two samples, or a
///   non-finite/non-positive cell size) are blocked.
/// * Overlapping obstacles are counted, not merged.
/// * Configuration values are repaired by [`NavBakeConfig::sanitized`].
/// * A grid larger than [`NavBakeConfig::max_cells`], or whose cell count
///   would overflow `usize`, is rejected with a panic rather than silently
///   truncated; clamp the bounds or raise `max_cells` deliberately.
///
/// # Panics
///
/// [`Self::bake`] panics when the requested grid exceeds
/// [`NavBakeConfig::max_cells`] or overflows `usize`.
pub struct NavBaker {
    grid: NavGrid,
    config: NavBakeConfig,
    /// Ground height per cell (finite; 0 where there is no ground).
    ground: Vec<f32>,
    /// Cells blocked by the heightfield alone.
    base_blocked: Vec<bool>,
    /// Cost contributed by the heightfield alone.
    base_cost: Vec<f32>,
    /// Number of enabled obstacles covering each cell.
    obstacle_hits: Vec<u32>,
    /// Normalised obstacle boxes keyed by handle.
    obstacles: HashMap<u32, NavObstacleRecord>,
    next_handle: u32,
    last_updated_cells: usize,
}

/// A coordinate that is not finite has no usable value for bounds; collapse
/// it to zero so the grid stays at the origin.
fn finite_or_zero(value: f32) -> f32 {
    if value.is_finite() {
        value
    } else {
        0.0
    }
}

/// Sorts a span and treats a NaN endpoint as unbounded, so hostile geometry
/// blocks rather than vanishes.
fn conservative_span(a: f32, b: f32) -> (f32, f32) {
    if a.is_nan() || b.is_nan() {
        (f32::NEG_INFINITY, f32::INFINITY)
    } else {
        (a.min(b), a.max(b))
    }
}

fn normalise_rect(rect: AABB) -> AABB {
    let (min_x, max_x) = conservative_span(rect.min.x, rect.max.x);
    let (min_y, max_y) = conservative_span(rect.min.y, rect.max.y);
    let (min_z, max_z) = conservative_span(rect.min.z, rect.max.z);
    AABB::new(
        Vec3::new(min_x, min_y, min_z),
        Vec3::new(max_x, max_y, max_z),
    )
}

/// Number of cells for one axis, saturating instead of wrapping.
fn axis_cells(extent: f64) -> usize {
    if !extent.is_finite() {
        return usize::MAX;
    }
    extent.ceil().max(1.0).min(usize::MAX as f64) as usize
}

/// Inclusive cell range whose centres lie in `[lo, hi]`.
///
/// `origin` and `cell_size` are always finite and positive here (the grid
/// sanitises them), so the only non-finite inputs are hostile `lo`/`hi`,
/// which the f64 arithmetic turns into a clamped or empty range.
fn cell_span(lo: f32, hi: f32, origin: f32, cell_size: f32, len: usize) -> Option<(usize, usize)> {
    if len == 0 {
        return None;
    }
    let inverse = 1.0f64 / f64::from(cell_size);
    // Cell i has centre origin + (i + 0.5) * cell_size.
    let lo = (f64::from(lo) - f64::from(origin)) * inverse - 0.5;
    let hi = (f64::from(hi) - f64::from(origin)) * inverse - 0.5;
    let first = lo.ceil().max(0.0).min(len as f64);
    let last = hi.floor().max(-1.0).min((len - 1) as f64);
    if first > last {
        None
    } else {
        Some((first as usize, last as usize))
    }
}

/// Whether an obstacle overlaps the agent's vertical span at `ground`.
fn blocks_vertically(rect: &AABB, ground: f32, max_step: f32, agent_height: f32) -> bool {
    // f64 keeps `ground + agent_height` exact even at the f32 extremes.
    let low = f64::from(ground) + f64::from(max_step);
    let high = f64::from(ground) + f64::from(agent_height);
    f64::from(rect.max.y) > low && f64::from(rect.min.y) < high
}

impl NavBaker {
    /// Bakes `bounds` against `heightfield`.
    ///
    /// `bounds` is the world-space area covered by the grid; only its X and Z
    /// components are used, and the grid origin is `(min.x, 0, min.z)`.
    pub fn bake(bounds: AABB, config: NavBakeConfig, heightfield: &Heightfield) -> Self {
        let config = config.sanitized();
        let ax = finite_or_zero(bounds.min.x);
        let bx = finite_or_zero(bounds.max.x);
        let az = finite_or_zero(bounds.min.z);
        let bz = finite_or_zero(bounds.max.z);
        let (min_x, max_x) = (ax.min(bx), ax.max(bx));
        let (min_z, max_z) = (az.min(bz), az.max(bz));

        let width = axis_cells((f64::from(max_x) - f64::from(min_x)) / f64::from(config.cell_size));
        let height =
            axis_cells((f64::from(max_z) - f64::from(min_z)) / f64::from(config.cell_size));
        let cells = width
            .checked_mul(height)
            .filter(|&count| count <= config.max_cells)
            .unwrap_or_else(|| {
                panic!(
                    "NavBaker grid exceeds the cell budget ({width} x {height} cells, max {})",
                    config.max_cells
                )
            });

        let grid = NavGrid::new(
            width,
            height,
            config.cell_size,
            Vec3::new(min_x, 0.0, min_z),
        );
        let mut baker = Self {
            grid,
            config,
            ground: vec![0.0; cells],
            base_blocked: vec![false; cells],
            base_cost: vec![1.0; cells],
            obstacle_hits: vec![0; cells],
            obstacles: HashMap::new(),
            next_handle: 0,
            last_updated_cells: 0,
        };
        baker.resample(heightfield);
        baker
    }

    /// The baked grid.
    pub fn grid(&self) -> &NavGrid {
        &self.grid
    }

    /// Consumes the baker and returns the baked grid.
    pub fn into_grid(self) -> NavGrid {
        self.grid
    }

    /// The sanitised configuration in use.
    pub fn config(&self) -> NavBakeConfig {
        self.config
    }

    /// Number of registered obstacles (enabled or not).
    pub fn obstacle_count(&self) -> usize {
        self.obstacles.len()
    }

    /// Number of cells whose obstacle coverage changed during the last
    /// obstacle edit or [`Self::rebake`].
    ///
    /// Every edit reports only cells that crossed between covered and
    /// uncovered: the shared part of a moved footprint is not counted, and a
    /// cell that stays covered by another obstacle is not counted either.
    /// Hit counts are still maintained internally, so removing or disabling
    /// one of two overlapping obstacles keeps the cell blocked.
    pub fn last_updated_cells(&self) -> usize {
        self.last_updated_cells
    }

    /// Registers an obstacle and blocks the cells it now covers.
    ///
    /// The box is normalised (see [`NavBaker`]); it is only consulted for
    /// cells whose centre it covers after the agent-radius expansion, and
    /// only where it overlaps the agent's vertical span.
    pub fn add_obstacle(&mut self, rect: AABB) -> NavObstacleId {
        // Handles are never reused while an obstacle is alive; the wrap
        // branch only skips ids that are still registered.
        let handle = loop {
            let candidate = self.next_handle;
            self.next_handle = self.next_handle.wrapping_add(1);
            if !self.obstacles.contains_key(&candidate) {
                break candidate;
            }
        };
        let rect = normalise_rect(rect);
        self.obstacles
            .insert(handle, NavObstacleRecord { rect, enabled: true });
        self.last_updated_cells = self.apply_rect(rect, 1);
        NavObstacleId(handle)
    }

    /// Removes an obstacle, unblocking cells no other obstacle covers.
    ///
    /// Returns `false` for an unknown handle.
    pub fn remove_obstacle(&mut self, id: NavObstacleId) -> bool {
        let Some(record) = self.obstacles.remove(&id.0) else {
            return false;
        };
        self.last_updated_cells = if record.enabled {
            self.apply_rect(record.rect, -1)
        } else {
            0
        };
        true
    }

    /// Moves or resizes an obstacle, re-evaluating only the old and new
    /// footprints. Returns `false` for an unknown handle.
    pub fn set_obstacle(&mut self, id: NavObstacleId, rect: AABB) -> bool {
        let rect = normalise_rect(rect);
        let Some(record) = self.obstacles.get_mut(&id.0) else {
            return false;
        };
        let old = record.rect;
        let enabled = record.enabled;
        record.rect = rect;
        self.last_updated_cells = if enabled { self.move_rect(old, rect) } else { 0 };
        true
    }

    /// Enables or disables an obstacle (a door opening or closing) while
    /// keeping its handle and box. Returns `false` for an unknown handle.
    pub fn set_obstacle_enabled(&mut self, id: NavObstacleId, enabled: bool) -> bool {
        let Some(record) = self.obstacles.get_mut(&id.0) else {
            return false;
        };
        if record.enabled == enabled {
            self.last_updated_cells = 0;
            return true;
        }
        record.enabled = enabled;
        let rect = record.rect;
        self.last_updated_cells = self.apply_rect(rect, if enabled { 1 } else { -1 });
        true
    }

    /// Re-samples the heightfield and re-applies every registered obstacle.
    ///
    /// Use this after the terrain itself changes; obstacle edits do not need
    /// it.
    pub fn rebake(&mut self, heightfield: &Heightfield) {
        self.resample(heightfield);
        let mut handles: Vec<u32> = self
            .obstacles
            .iter()
            .filter(|(_, record)| record.enabled)
            .map(|(&handle, _)| handle)
            .collect();
        handles.sort_unstable();
        let mut touched = 0;
        for handle in handles {
            if let Some(record) = self.obstacles.get(&handle) {
                touched += self.apply_rect(record.rect, 1);
            }
        }
        self.last_updated_cells = touched;
    }

    /// Recomputes the heightfield-derived base layer and resets the obstacle
    /// coverage counters.
    fn resample(&mut self, heightfield: &Heightfield) {
        let usable = heightfield.resolution >= 2
            && heightfield.cell_size.is_finite()
            && heightfield.cell_size > 0.0;
        let (max_slope, slope_cost) = (self.config.max_slope, self.config.slope_cost);
        for z in 0..self.grid.height {
            for x in 0..self.grid.width {
                let i = z * self.grid.width + x;
                let centre = self.grid.world_of(x, z);
                let mut ground = 0.0;
                let mut blocked = true;
                let mut cost = 1.0;
                if usable {
                    if let Some(h) = heightfield.height_at(centre.x, centre.z) {
                        if let Some(n) = heightfield.normal_at(centre.x, centre.z) {
                            // A non-finite normal or a downward/vertical
                            // surface has no walkable ground.
                            if n.x.is_finite()
                                && n.y.is_finite()
                                && n.z.is_finite()
                                && n.y > 1.0e-6
                            {
                                let slope = (n.x * n.x + n.z * n.z).sqrt() / n.y;
                                if slope <= max_slope {
                                    blocked = false;
                                    ground = h;
                                    cost = (1.0 + slope * slope_cost).clamp(1.0, 8.0);
                                }
                            }
                        }
                    }
                }
                self.ground[i] = ground;
                self.base_blocked[i] = blocked;
                self.base_cost[i] = cost;
                self.obstacle_hits[i] = 0;
                self.apply_cell(i);
            }
        }
    }

    /// Pushes one cell's combined state into the grid.
    fn apply_cell(&mut self, i: usize) {
        let (x, z) = (i % self.grid.width, i / self.grid.width);
        let blocked = self.base_blocked[i] || self.obstacle_hits[i] > 0;
        self.grid.set_blocked(x, z, blocked);
        self.grid.set_cost(x, z, if blocked { 1.0 } else { self.base_cost[i] });
    }

    /// Adds (`delta = 1`) or removes (`delta = -1`) one obstacle's coverage
    /// and returns how many cells crossed between covered and uncovered.
    ///
    /// The hit count is updated on every visited cell, but a cell that stays
    /// blocked (another obstacle still covers it) is not reported: its
    /// walkability did not change.
    fn apply_rect(&mut self, rect: AABB, delta: i32) -> usize {
        let radius = self.config.agent_radius;
        let Some((x0, x1)) = cell_span(
            rect.min.x - radius,
            rect.max.x + radius,
            self.grid.origin.x,
            self.grid.cell_size,
            self.grid.width,
        ) else {
            return 0;
        };
        let Some((z0, z1)) = cell_span(
            rect.min.z - radius,
            rect.max.z + radius,
            self.grid.origin.z,
            self.grid.cell_size,
            self.grid.height,
        ) else {
            return 0;
        };
        let (max_step, agent_height) = (self.config.max_step, self.config.agent_height);
        let width = self.grid.width;
        let mut updated = 0;
        for z in z0..=z1 {
            for x in x0..=x1 {
                let i = z * width + x;
                if !blocks_vertically(&rect, self.ground[i], max_step, agent_height) {
                    continue;
                }
                let hits = self.obstacle_hits[i];
                let next = if delta > 0 {
                    hits.saturating_add(1)
                } else {
                    hits.saturating_sub(1)
                };
                if next == hits {
                    continue;
                }
                self.obstacle_hits[i] = next;
                // Only a cell crossing between covered and uncovered changes
                // the walkable grid; 2 -> 1 stays blocked.
                if (hits > 0) != (next > 0) {
                    self.apply_cell(i);
                    updated += 1;
                }
            }
        }
        updated
    }

    /// Re-evaluates a moved obstacle and returns the number of cells whose
    /// coverage actually changed.
    ///
    /// Only the symmetric difference of the two footprints is touched: a cell
    /// covered by both rectangles keeps its hit count and its grid state, so
    /// an overlapping move cannot count it twice (or at all).
    fn move_rect(&mut self, old: AABB, new: AABB) -> usize {
        self.apply_rect_except(old, &new, -1) + self.apply_rect_except(new, &old, 1)
    }

    /// Adds (`delta = 1`) or removes (`delta = -1`) `rect`'s coverage on the
    /// cells `other` does not cover too, and returns how many cells crossed
    /// between covered and uncovered.
    ///
    /// The hit count is updated on every visited cell, but a cell that stays
    /// covered (by `other` or by anything else) is not reported: its
    /// walkability did not change.
    fn apply_rect_except(&mut self, rect: AABB, other: &AABB, delta: i32) -> usize {
        let radius = self.config.agent_radius;
        let Some((x0, x1)) = cell_span(
            rect.min.x - radius,
            rect.max.x + radius,
            self.grid.origin.x,
            self.grid.cell_size,
            self.grid.width,
        ) else {
            return 0;
        };
        let Some((z0, z1)) = cell_span(
            rect.min.z - radius,
            rect.max.z + radius,
            self.grid.origin.z,
            self.grid.cell_size,
            self.grid.height,
        ) else {
            return 0;
        };
        let other_span = cell_span(
            other.min.x - radius,
            other.max.x + radius,
            self.grid.origin.x,
            self.grid.cell_size,
            self.grid.width,
        )
        .zip(cell_span(
            other.min.z - radius,
            other.max.z + radius,
            self.grid.origin.z,
            self.grid.cell_size,
            self.grid.height,
        ));
        let (max_step, agent_height) = (self.config.max_step, self.config.agent_height);
        let width = self.grid.width;
        let mut updated = 0;
        for z in z0..=z1 {
            for x in x0..=x1 {
                let i = z * width + x;
                if !blocks_vertically(&rect, self.ground[i], max_step, agent_height) {
                    continue;
                }
                if let Some(((ox0, ox1), (oz0, oz1))) = other_span {
                    if x >= ox0
                        && x <= ox1
                        && z >= oz0
                        && z <= oz1
                        && blocks_vertically(other, self.ground[i], max_step, agent_height)
                    {
                        continue;
                    }
                }
                let hits = self.obstacle_hits[i];
                let next = if delta > 0 {
                    hits.saturating_add(1)
                } else {
                    hits.saturating_sub(1)
                };
                if next == hits {
                    continue;
                }
                self.obstacle_hits[i] = next;
                // Only a cell crossing between covered and uncovered changes
                // the walkable grid; 2 -> 1 stays blocked.
                if (hits > 0) != (next > 0) {
                    self.apply_cell(i);
                    updated += 1;
                }
            }
        }
        updated
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn grid(w: usize, h: usize) -> NavGrid {
        NavGrid::new(w, h, 1.0, Vec3::ZERO)
    }

    #[test]
    fn world_roundtrip() {
        let g = grid(10, 10);
        for (x, z) in [(0, 0), (3, 7), (9, 9)] {
            assert_eq!(g.cell_at(g.world_of(x, z)), Some((x, z)));
        }
        assert_eq!(g.cell_at(Vec3::new(-1.0, 0.0, 0.0)), None);
    }

    #[test]
    fn straight_path_on_open_grid() {
        let g = grid(10, 10);
        let path = g.find_path(Vec3::new(0.5, 0.0, 0.5), Vec3::new(9.5, 0.0, 0.5)).unwrap();
        assert_eq!(path.cells.first(), Some(&(0, 0)));
        assert_eq!(path.cells.last(), Some(&(9, 0)));
        // A straight corridor smooths to its two endpoints.
        assert_eq!(path.points.len(), 2);
        assert!((path.length - 9.0).abs() < 1.0e-3);
    }

    #[test]
    fn routes_around_a_wall() {
        let mut g = grid(12, 12);
        for z in 0..10 {
            g.set_blocked(5, z, true);
        }
        let path = g.find_path(Vec3::new(0.5, 0.0, 0.5), Vec3::new(11.5, 0.0, 0.5)).unwrap();
        assert!(path.cells.iter().all(|&(x, z)| g.is_walkable(x, z)));
        // It must pass through the gap above z=10.
        assert!(path.cells.iter().any(|&(x, z)| x == 5 && z >= 10));
        assert!(path.length > 11.0);
    }

    #[test]
    fn unreachable_goal_returns_none() {
        let mut g = grid(8, 8);
        for x in 0..8 {
            g.set_blocked(x, 4, true);
        }
        assert!(g.find_path(Vec3::new(0.5, 0.0, 0.5), Vec3::new(0.5, 0.0, 7.5)).is_none());
    }

    #[test]
    fn no_diagonal_corner_cutting() {
        let mut g = grid(5, 5);
        g.set_blocked(2, 1, true);
        g.set_blocked(1, 2, true);
        let path = g.find_path_cells((1, 1), (2, 2)).unwrap();
        // (1,1) -> (2,2) would squeeze between the two blocked cells.
        assert!(path.cells.len() > 2, "path {:?}", path.cells);
        for pair in path.cells.windows(2) {
            let (a, b) = (pair[0], pair[1]);
            assert!(g.is_walkable(b.0, b.1));
            assert!((a.0 as isize - b.0 as isize).abs() <= 1);
            assert!((a.1 as isize - b.1 as isize).abs() <= 1);
        }
    }

    #[test]
    fn costly_cells_are_avoided_when_cheaper_detour_exists() {
        let mut g = grid(20, 5);
        for x in 0..15 {
            g.set_cost(x, 2, 8.0);
        }
        let path = g.find_path(Vec3::new(0.5, 0.0, 2.5), Vec3::new(14.5, 0.0, 2.5)).unwrap();
        let expensive = path
            .cells
            .iter()
            .filter(|&&(x, z)| x < 15 && z == 2)
            .count();
        assert!(expensive < 3, "walked through {} costly cells", expensive);
    }

    #[test]
    fn blocked_endpoints_snap_to_walkable_cells() {
        let mut g = grid(8, 8);
        g.set_blocked(0, 0, true);
        let path = g.find_path(Vec3::new(0.5, 0.0, 0.5), Vec3::new(6.5, 0.0, 6.5)).unwrap();
        assert!(g.is_walkable(path.cells[0].0, path.cells[0].1));
        assert_eq!(path.cells.last(), Some(&(6, 6)));
    }

    #[test]
    fn line_walkable_rejects_walls() {
        let mut g = grid(10, 3);
        g.set_blocked(4, 1, true);
        assert!(!g.line_walkable((0, 1), (9, 1)));
        assert!(g.line_walkable((0, 0), (9, 0)));
    }

    // -----------------------------------------------------------------
    // Smoothing cap
    // -----------------------------------------------------------------

    #[test]
    fn smoothing_cap_matches_uncapped_for_normal_paths() {
        let g = grid(16, 16);
        let cells = [(0, 0), (1, 0), (2, 0), (2, 1), (2, 2), (3, 2), (4, 2), (4, 3)];
        let capped = g.smooth_indices(&cells, SMOOTH_PROBE_CAP);
        let uncapped = g.smooth_indices(&cells, usize::MAX);
        assert_eq!(capped, uncapped);
    }

    #[test]
    fn smoothing_cap_bounds_long_paths_but_stays_on_corridor() {
        let g = grid(300, 1);
        let cells: Vec<(usize, usize)> = (0..200).map(|x| (x, 0)).collect();
        let capped = g.smooth_indices(&cells, SMOOTH_PROBE_CAP);
        let uncapped = g.smooth_indices(&cells, usize::MAX);
        assert_eq!(uncapped, vec![0, cells.len() - 1]);
        assert!(capped.len() > 2);
        // Every accepted jump is bounded by the probe cap (plus the cell that
        // was already known reachable).
        for pair in capped.windows(2) {
            assert!(pair[1] - pair[0] <= SMOOTH_PROBE_CAP + 1);
        }
        assert_eq!(capped.first(), Some(&0));
        assert_eq!(capped.last(), Some(&(cells.len() - 1)));
    }

    // -----------------------------------------------------------------
    // Off-mesh links
    // -----------------------------------------------------------------

    #[test]
    fn portal_routes_through_a_wall_gap() {
        let mut g = grid(10, 10);
        for z in 0..10 {
            g.set_blocked(5, z, true);
        }
        assert!(g.find_path_cells((2, 5), (8, 5)).is_none());

        g.add_portal((4, 5), (6, 5), 1.0);
        assert_eq!(g.portal_count(), 2);

        let path = g.find_path_cells((2, 5), (8, 5)).unwrap();
        let i = path
            .cells
            .iter()
            .position(|&cell| cell == (4, 5))
            .expect("portal source must be on the path");
        assert_eq!(path.cells[i + 1], (6, 5));
        // 2 cells in, portal (clamped to the octile distance of 2), 2 cells out.
        assert!((path.cost - 6.0).abs() < 1.0e-3, "cost {}", path.cost);
    }

    #[test]
    fn portal_cost_is_respected() {
        let mut g = grid(10, 10);
        for z in 0..10 {
            g.set_blocked(5, z, true);
        }
        g.add_portal((4, 5), (6, 5), 5.0);
        let path = g.find_path_cells((2, 5), (8, 5)).unwrap();
        assert!((path.cost - 9.0).abs() < 1.0e-3, "cost {}", path.cost);
    }

    #[test]
    fn portal_smoothing_keeps_both_endpoints() {
        let mut g = grid(10, 10);
        for z in 0..10 {
            g.set_blocked(5, z, true);
        }
        g.add_portal((4, 5), (6, 5), 2.0);
        let path = g.find_path_cells((2, 5), (8, 5)).unwrap();
        assert!(path.cells.contains(&(4, 5)) && path.cells.contains(&(6, 5)));
        // The smoothed polyline must keep both portal endpoints too, not just
        // the raw corridor.
        assert!(path.points.contains(&g.world_of(4, 5)), "points {:?}", path.points);
        assert!(path.points.contains(&g.world_of(6, 5)), "points {:?}", path.points);
        // The smoothed polyline cannot cut through the wall between them.
        assert!(!g.line_walkable((4, 5), (6, 5)));
    }

    // -----------------------------------------------------------------
    // Hierarchical search
    // -----------------------------------------------------------------

    #[test]
    fn hierarchical_cost_matches_plain_astar() {
        let mut g = NavGrid::new(120, 120, 1.0, Vec3::ZERO);
        for z in 0..100 {
            if z != 40 {
                g.set_blocked(60, z, true);
            }
        }
        for x in 20..90 {
            if x != 55 {
                g.set_blocked(x, 80, true);
            }
        }
        assert!(g.use_hierarchy());

        let mut plain_scratch = NavScratch::default();
        let plain = g
            .find_path_cells_impl((1, 1), (118, 118), &mut plain_scratch, false)
            .unwrap();

        let mut hier_scratch = NavScratch::default();
        let hier = g
            .find_path_cells_impl((1, 1), (118, 118), &mut hier_scratch, true)
            .unwrap();

        assert!(
            (plain.cost - hier.cost).abs() < 1.0e-3,
            "plain {} vs hierarchical {}",
            plain.cost,
            hier.cost
        );
        assert!(hier_scratch.cluster_key.is_some());
        assert!(!hier_scratch.cluster_edges.is_empty());
    }

    #[test]
    fn hierarchy_is_skipped_for_small_grids_and_portals() {
        let small = grid(16, 16);
        assert!(!small.use_hierarchy());

        let mut large = grid(100, 100);
        assert!(large.use_hierarchy());
        large.add_portal((10, 10), (11, 10), 2.0);
        assert!(!large.use_hierarchy());
    }

    /// QA-navigation F5: the flag is enforced inside the search, not only by
    /// the caller. A portal grid must never build the coarse heuristic,
    /// because the cluster graph does not model portal edges.
    #[test]
    fn hierarchy_flag_cannot_combine_with_portals() {
        let mut g = grid(100, 100);
        for z in 0..100 {
            g.set_blocked(50, z, true);
        }
        g.add_portal((49, 50), (51, 50), 3.0);

        let mut scratch = NavScratch::default();
        let path = g
            .find_path_cells_impl((1, 1), (98, 98), &mut scratch, true)
            .expect("the portal makes the goal reachable");
        assert!(path.cost.is_finite());
        assert!(
            scratch.cluster_key.is_none(),
            "the cluster heuristic must not be built for a portal grid"
        );
    }

    // -----------------------------------------------------------------
    // Scratch reuse
    // -----------------------------------------------------------------

    #[test]
    fn scratch_buffers_are_reused_across_queries() {
        let g = grid(40, 40);
        let mut scratch = NavScratch::default();
        g.find_path_cells_with((0, 0), (39, 39), &mut scratch)
            .unwrap();
        let g_cap = scratch.g.capacity();
        let heap_cap = scratch.heap.capacity();

        g.find_path_cells_with((0, 0), (39, 39), &mut scratch)
            .unwrap();
        assert_eq!(scratch.g.capacity(), g_cap);
        assert_eq!(scratch.heap.capacity(), heap_cap);
    }

    #[test]
    fn convenience_wrappers_share_thread_local_scratch() {
        let g = grid(30, 30);
        g.find_path(Vec3::new(0.5, 0.0, 0.5), Vec3::new(29.5, 0.0, 29.5))
            .unwrap();
        let first = NAV_SCRATCH.with(|s| {
            let s = s.borrow();
            (s.g.capacity(), s.heap.capacity())
        });
        g.find_path(Vec3::new(0.5, 0.0, 0.5), Vec3::new(29.5, 0.0, 29.5))
            .unwrap();
        let second = NAV_SCRATCH.with(|s| {
            let s = s.borrow();
            (s.g.capacity(), s.heap.capacity())
        });
        assert_eq!(first, second);
    }

    #[test]
    fn scratch_reuse_after_grid_growth_is_not_corrupted() {
        let small = grid(4, 4);
        let large = grid(10, 10);
        let mut scratch = NavScratch::default();
        assert!(small.find_path_cells_with((0, 0), (3, 3), &mut scratch).is_some());
        let path = large
            .find_path_cells_with((0, 0), (9, 9), &mut scratch)
            .expect("growth must not make stale stamps look closed");
        assert!((path.cost - 9.0 * SQRT2).abs() < 1.0e-3, "cost {}", path.cost);
    }

    #[test]
    fn thread_local_scratch_survives_grid_growth() {
        let small = grid(6, 6);
        assert!(small
            .find_path(Vec3::new(0.5, 0.0, 0.5), Vec3::new(5.5, 0.0, 5.5))
            .is_some());
        let large = grid(50, 50);
        let path = large
            .find_path(Vec3::new(0.5, 0.0, 0.5), Vec3::new(49.5, 0.0, 49.5))
            .expect("TLS scratch must survive a larger grid");
        assert!((path.cost - 49.0 * SQRT2).abs() < 1.0e-3, "cost {}", path.cost);
    }

    /// A nested query must degrade to a fresh scratch instead of panicking on
    /// the thread-local `RefCell` (QA-navigation F10). Holding the borrow here
    /// is exactly the state a re-entrant callback would find.
    #[test]
    fn nested_query_on_a_held_thread_local_borrow_still_returns_a_path() {
        let g = grid(8, 8);
        NAV_SCRATCH.with(|scratch| {
            let _held = scratch.borrow_mut();
            let path = g
                .find_path(Vec3::new(0.5, 0.0, 0.5), Vec3::new(5.5, 0.0, 0.5))
                .expect("nested find_path must not panic on the held borrow");
            assert!(!path.points.is_empty());
            let cells = g
                .find_path_cells((0, 0), (5, 0))
                .expect("nested find_path_cells must not panic either");
            assert!(!cells.cells.is_empty());
        });
        // The shared scratch is still usable afterwards (the fallback query
        // never handed it out twice).
        assert!(g
            .find_path(Vec3::new(0.5, 0.0, 0.5), Vec3::new(7.5, 0.0, 7.5))
            .is_some());
    }

    #[test]
    fn non_finite_inputs_are_rejected() {
        let g = grid(10, 10);
        let nan = f32::NAN;
        assert_eq!(g.cell_at(Vec3::new(nan, 0.0, 0.5)), None);
        assert_eq!(g.cell_at(Vec3::new(0.5, 0.0, nan)), None);
        assert!(g
            .find_path(Vec3::new(nan, 0.0, 0.5), Vec3::new(9.5, 0.0, 0.5))
            .is_none());
        assert!(g
            .find_path(Vec3::new(0.5, 0.0, 0.5), Vec3::new(9.5, 0.0, nan))
            .is_none());

        // A non-finite origin is sanitised at construction instead of
        // poisoning every coordinate conversion.
        let g = NavGrid::new(10, 10, 1.0, Vec3::new(nan, 0.0, 0.0));
        assert_eq!(g.origin(), Vec3::ZERO);
        assert_eq!(g.cell_at(Vec3::new(0.5, 0.0, 0.5)), Some((0, 0)));
    }

    #[test]
    fn exact_endpoints_keep_the_cell_centre_waypoint() {
        let g = grid(10, 10);
        let path = g
            .find_path(Vec3::new(0.2, 0.0, 0.2), Vec3::new(9.1, 0.0, 8.7))
            .unwrap();
        // The exact start point and the next waypoint must stay inside the
        // start cell, so the substitution cannot cut a blocked neighbour.
        assert_eq!(g.cell_at(path.points[0]), Some((0, 0)));
        assert_eq!(g.cell_at(path.points[1]), Some((0, 0)));
        let n = path.points.len();
        assert_eq!(g.cell_at(path.points[n - 1]), Some((9, 8)));
        assert_eq!(g.cell_at(path.points[n - 2]), Some((9, 8)));
    }

    #[test]
    #[should_panic(expected = "NavGrid cell count overflow")]
    fn huge_dimensions_are_rejected() {
        let _ = NavGrid::new(usize::MAX, 2, 1.0, Vec3::ZERO);
    }

    #[test]
    fn invalid_portal_costs_are_ignored() {
        let mut g = grid(10, 10);
        for z in 0..10 {
            g.set_blocked(5, z, true);
        }
        for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, 0.0, -3.0] {
            g.add_portal((4, 5), (6, 5), bad);
            assert_eq!(g.portal_count(), 0, "cost {bad:?} must not add a link");
        }
        assert!(g.find_path_cells((2, 5), (8, 5)).is_none());

        g.add_portal((4, 5), (6, 5), 3.0);
        assert_eq!(g.portal_count(), 2);
        assert!(g.find_path_cells((2, 5), (8, 5)).is_some());
    }

    #[test]
    fn nearest_walkable_clamps_absurd_radius() {
        let mut g = grid(5, 5);
        for z in 0..5 {
            for x in 0..5 {
                g.set_blocked(x, z, true);
            }
        }
        g.set_blocked(4, 4, false);
        // `usize::MAX` used to cast to -1 and produce an empty ring range.
        assert_eq!(g.nearest_walkable((0, 0), usize::MAX), Some((4, 4)));
    }

    #[test]
    fn line_walkable_is_overflow_safe_for_out_of_bounds_cells() {
        let g = grid(4, 4);
        // The isize Bresenham arithmetic used to overflow (debug panic)
        // before the walk rejected these coordinates at the first cell.
        assert!(!g.line_walkable((0, 0), (isize::MAX as usize, 0)));
        assert!(!g.line_walkable((isize::MAX as usize, 0), (0, 0)));
    }

    #[test]
    fn huge_cell_size_keeps_path_points_and_length_finite() {
        let mut g = NavGrid::new(2, 2, f32::MAX, Vec3::ZERO);
        g.set_blocked(0, 0, true);
        let path = g
            .find_path(Vec3::new(0.5, 0.0, f32::MAX), Vec3::new(f32::MAX, 0.0, 0.5))
            .unwrap();
        for point in &path.points {
            assert!(
                point.x.is_finite() && point.y.is_finite() && point.z.is_finite(),
                "non-finite waypoint {point:?}"
            );
        }
        assert!(path.length.is_finite(), "length = {}", path.length);
    }

    #[test]
    fn reentrant_query_falls_back_instead_of_panicking() {
        let g = grid(8, 8);
        NAV_SCRATCH.with(|scratch| {
            let _held = scratch.borrow_mut();
            // A nested query must not panic on the double mutable borrow.
            assert!(g.find_path_cells((0, 0), (7, 7)).is_some());
        });
    }

    // -----------------------------------------------------------------
    // Seeded optimality / hierarchy equality
    // -----------------------------------------------------------------

    /// Small deterministic LCG so the randomized property tests need no
    /// external dependency and stay reproducible.
    struct Lcg(u64);

    impl Lcg {
        fn next(&mut self) -> u64 {
            self.0 = self
                .0
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            self.0
        }

        fn below(&mut self, n: usize) -> usize {
            (self.next() >> 33) as usize % n
        }
    }

    /// Plain Dijkstra over the same grid/neighbour rules, independent of A*.
    fn dijkstra_cost(
        g: &NavGrid,
        start: (usize, usize),
        goal: (usize, usize),
    ) -> Option<f32> {
        let count = g.cell_count();
        let start_i = g.index(start.0, start.1);
        let goal_i = g.index(goal.0, goal.1);
        let mut dist = vec![f32::INFINITY; count];
        let mut heap = BinaryHeap::new();
        dist[start_i] = 0.0;
        heap.push(Open {
            f: 0.0,
            index: start_i,
        });
        while let Some(Open { f, index }) = heap.pop() {
            if f > dist[index] {
                continue;
            }
            if index == goal_i {
                return Some(f);
            }
            let (x, z) = (index % g.width, index / g.width);
            for (dx, dz, diagonal) in NEIGHBOURS {
                let nx = x as isize + dx;
                let nz = z as isize + dz;
                if nx < 0 || nz < 0 {
                    continue;
                }
                let (nx, nz) = (nx as usize, nz as usize);
                if g.is_blocked(nx, nz) {
                    continue;
                }
                if diagonal {
                    let sx = (x as isize + dx) as usize;
                    let sz = z;
                    let tx = x;
                    let tz = (z as isize + dz) as usize;
                    if g.is_blocked(sx, sz) || g.is_blocked(tx, tz) {
                        continue;
                    }
                }
                let ni = g.index(nx, nz);
                let step = if diagonal { DIAGONAL_COST } else { 1.0 }
                    * g.cost[ni]
                    * g.cell_size;
                let next = f + step;
                if next < dist[ni] {
                    dist[ni] = next;
                    heap.push(Open {
                        f: next,
                        index: ni,
                    });
                }
            }
        }
        None
    }

    #[test]
    fn seeded_weighted_search_matches_dijkstra_and_hierarchy() {
        let mut rng = Lcg(0x5eed_cafe_f00d);
        for case in 0..24 {
            let w = 64 + rng.below(70);
            let h = 64 + rng.below(70);
            let cell_size = [0.001_f32, 0.37, 1.0, 2.5][rng.below(4)];
            let mut g = NavGrid::new(w, h, cell_size, Vec3::ZERO);
            for z in 0..h {
                for x in 0..w {
                    let roll = rng.below(100);
                    if roll < 20 {
                        g.set_blocked(x, z, true);
                    } else if roll < 45 {
                        g.set_cost(x, z, [1.0, 2.0, 4.0, 8.0][rng.below(4)]);
                    }
                }
            }
            let walkable: Vec<(usize, usize)> = (0..h)
                .flat_map(|z| (0..w).map(move |x| (x, z)))
                .filter(|&(x, z)| g.is_walkable(x, z))
                .collect();
            if walkable.len() < 2 {
                continue;
            }
            let start = walkable[rng.below(walkable.len())];
            let goal = walkable[rng.below(walkable.len())];

            let oracle = dijkstra_cost(&g, start, goal);
            let mut plain_scratch = NavScratch::default();
            let plain = g.find_path_cells_impl(start, goal, &mut plain_scratch, false);
            let mut hier_scratch = NavScratch::default();
            let hier = g.find_path_cells_impl(start, goal, &mut hier_scratch, true);

            match oracle {
                Some(expected) => {
                    let plain = plain.expect("plain A* must reach the oracle's goal");
                    let hier = hier.expect("hierarchical A* must reach the oracle's goal");
                    let tol = 1.0e-6 * expected.max(1.0);
                    assert!(
                        (plain.cost - expected).abs() <= tol,
                        "case {case}: plain {} vs oracle {expected}",
                        plain.cost
                    );
                    assert!(
                        (hier.cost - expected).abs() <= tol,
                        "case {case}: hierarchical {} vs oracle {expected}",
                        hier.cost
                    );
                }
                None => {
                    assert!(plain.is_none(), "case {case}: plain found an unreachable goal");
                    assert!(hier.is_none(), "case {case}: hierarchy found an unreachable goal");
                }
            }
        }
    }

    // -----------------------------------------------------------------
    // Seeded xorshift reference-oracle sweep
    // -----------------------------------------------------------------

    /// A directed off-mesh edge of the reference graph: `(from, to, cost)`.
    type RefPortal = ((usize, usize), (usize, usize), f32);

    /// Directed reference edges keyed by `(from, to)` with their effective cost.
    type RefEdges = HashMap<((usize, usize), (usize, usize)), f32>;

    /// Deterministic xorshift64 generator, independent of [`Lcg`] so this
    /// sweep cannot share a sequence (or a bug) with another test.
    struct XorShift(u64);

    impl XorShift {
        fn new(seed: u64) -> Self {
            Self(if seed == 0 { 0x9e37_79b9_7f4a_7c15 } else { seed })
        }

        fn next(&mut self) -> u64 {
            let mut x = self.0;
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            self.0 = x;
            x
        }

        fn below(&mut self, n: usize) -> usize {
            assert!(n > 0, "below(0) has no valid answer");
            (self.next() % n as u64) as usize
        }
    }

    /// Min-heap entry for the reference Dijkstra; ordered without reusing the
    /// implementation's `Open`.
    #[derive(Clone, Copy)]
    struct RefEntry {
        cost: f32,
        node: usize,
    }

    impl PartialEq for RefEntry {
        fn eq(&self, other: &Self) -> bool {
            self.cost == other.cost && self.node == other.node
        }
    }

    impl Eq for RefEntry {}

    impl Ord for RefEntry {
        fn cmp(&self, other: &Self) -> Ordering {
            other
                .cost
                .partial_cmp(&self.cost)
                .unwrap_or(Ordering::Equal)
                .then_with(|| other.node.cmp(&self.node))
        }
    }

    impl PartialOrd for RefEntry {
        fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
            Some(self.cmp(other))
        }
    }

    /// Eight-connected steps, written out independently of `NEIGHBOURS`.
    const REF_STEPS: [(isize, isize); 8] = [
        (1, 0),
        (-1, 0),
        (0, 1),
        (0, -1),
        (1, 1),
        (1, -1),
        (-1, 1),
        (-1, -1),
    ];

    /// Octile distance in world units, independent of `NavGrid::heuristic`.
    fn ref_octile(g: &NavGrid, a: (usize, usize), b: (usize, usize)) -> f32 {
        let dx = a.0.abs_diff(b.0) as f32;
        let dz = a.1.abs_diff(b.1) as f32;
        let (max, min) = (dx.max(dz), dx.min(dz));
        (max + (SQRT2 - 1.0) * min) * g.cell_size()
    }

    /// Independent reference search: brute-force Dijkstra over the cell graph
    /// described by the module docs, rebuilt from the grid's public accessors
    /// (`is_walkable`, `cost`, `cell_size`) plus the off-mesh links the case
    /// declared. Returns the optimal traversal cost.
    fn reference_cost(
        g: &NavGrid,
        start: (usize, usize),
        goal: (usize, usize),
        portals: &[RefPortal],
    ) -> Option<f32> {
        if !g.is_walkable(start.0, start.1) || !g.is_walkable(goal.0, goal.1) {
            return None;
        }
        let w = g.width();
        let start_i = start.1 * w + start.0;
        let goal_i = goal.1 * w + goal.0;
        let mut dist = vec![f32::INFINITY; g.cell_count()];
        let mut heap = BinaryHeap::new();
        dist[start_i] = 0.0;
        heap.push(RefEntry {
            cost: 0.0,
            node: start_i,
        });
        while let Some(RefEntry { cost, node }) = heap.pop() {
            if cost > dist[node] {
                continue;
            }
            if node == goal_i {
                return Some(cost);
            }
            let (x, z) = (node % w, node / w);
            for (dx, dz) in REF_STEPS {
                let nx = x as isize + dx;
                let nz = z as isize + dz;
                if nx < 0 || nz < 0 {
                    continue;
                }
                let (nx, nz) = (nx as usize, nz as usize);
                if !g.is_walkable(nx, nz) {
                    continue;
                }
                let diagonal = dx != 0 && dz != 0;
                if diagonal
                    && (!g.is_walkable((x as isize + dx) as usize, z)
                        || !g.is_walkable(x, (z as isize + dz) as usize))
                {
                    continue;
                }
                let ni = nz * w + nx;
                let step = if diagonal { SQRT2 } else { 1.0 } * g.cost(nx, nz) * g.cell_size();
                let next = cost + step;
                if next < dist[ni] {
                    dist[ni] = next;
                    heap.push(RefEntry { cost: next, node: ni });
                }
            }
            for &(from, to, link) in portals {
                if from == (x, z) && g.is_walkable(to.0, to.1) {
                    let ni = to.1 * w + to.0;
                    let next = cost + link;
                    if next < dist[ni] {
                        dist[ni] = next;
                        heap.push(RefEntry { cost: next, node: ni });
                    }
                }
            }
        }
        None
    }

    /// Declares an off-mesh link the way the grid does: the effective cost is
    /// the requested one raised to the octile floor, and duplicate directed
    /// edges keep their minimum.
    fn declare_portal(
        g: &NavGrid,
        from: (usize, usize),
        to: (usize, usize),
        cost: f32,
        bidirectional: bool,
        edges: &mut RefEdges,
    ) {
        let effective = cost.max(ref_octile(g, from, to));
        let mut add = |a: (usize, usize), b: (usize, usize)| {
            edges
                .entry((a, b))
                .and_modify(|known| *known = known.min(effective))
                .or_insert(effective);
        };
        add(from, to);
        if bidirectional {
            add(to, from);
        }
    }

    /// Structural invariants of a returned corridor: walkable cells, legal
    /// eight-connected steps (no corner cutting) or a declared portal.
    fn assert_corridor_valid(
        g: &NavGrid,
        path: &NavPath,
        start: (usize, usize),
        goal: (usize, usize),
        portals: &[RefPortal],
        context: &str,
    ) {
        assert_eq!(path.cells.first(), Some(&start), "{context}: first cell");
        assert_eq!(path.cells.last(), Some(&goal), "{context}: last cell");
        for &(x, z) in &path.cells {
            assert!(
                g.is_walkable(x, z),
                "{context}: blocked cell ({x}, {z}) on the corridor"
            );
        }
        for pair in path.cells.windows(2) {
            let (a, b) = (pair[0], pair[1]);
            let dx = b.0 as isize - a.0 as isize;
            let dz = b.1 as isize - a.1 as isize;
            let step = dx.abs() <= 1 && dz.abs() <= 1 && (dx != 0 || dz != 0);
            let corner_clear = dx == 0
                || dz == 0
                || (g.is_walkable((a.0 as isize + dx) as usize, a.1)
                    && g.is_walkable(a.0, (a.1 as isize + dz) as usize));
            let portal = portals.iter().any(|&(from, to, _)| from == a && to == b);
            assert!(
                (step && corner_clear) || portal,
                "{context}: {a:?} -> {b:?} is neither a legal step nor a declared portal"
            );
        }
        for point in &path.points {
            assert!(
                matches!(g.cell_at(*point), Some((x, z)) if g.is_walkable(x, z)),
                "{context}: waypoint {point:?} is not in a walkable cell"
            );
        }
    }

    /// Compact, order-sensitive digest of a query result for determinism and
    /// scratch-reuse comparisons.
    fn fingerprint(path: Option<&NavPath>) -> (u64, u32) {
        match path {
            None => (0, 0),
            Some(path) => {
                let mut hash = 0xcbf2_9ce4_8422_2325_u64;
                for &(x, z) in &path.cells {
                    hash ^= ((x as u64) << 32) | z as u64;
                    hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
                }
                (hash, path.cost.to_bits())
            }
        }
    }

    const SWEEP_SEED: u64 = 0x5eed_0f17_2a3b_4c5d;

    /// One full deterministic sweep. Returns a per-query digest so the caller
    /// can prove that re-running the same seed reproduces every result.
    fn run_xorshift_sweep(seed: u64) -> Vec<(u64, u32)> {
        let mut rng = XorShift::new(seed);
        let mut shared = NavScratch::default();
        let mut digests = Vec::new();
        for case in 0..48 {
            // Every sixth case is large enough to enable the cluster heuristic.
            let large = case % 6 == 0;
            let (w, h) = if large {
                (64 + rng.below(20), 64 + rng.below(20))
            } else {
                (6 + rng.below(30), 6 + rng.below(30))
            };
            let cell_size = [0.25_f32, 1.0, 2.5][rng.below(3)];
            let mut g = NavGrid::new(w, h, cell_size, Vec3::ZERO);

            // Terrain: random walls, per-cell "slope" costs (including hostile
            // values that must be clamped) and one sealed island.
            for z in 0..h {
                for x in 0..w {
                    let roll = rng.below(100);
                    if roll < 22 {
                        g.set_blocked(x, z, true);
                    } else if roll < 55 {
                        g.set_cost(x, z, [1.0_f32, 2.0, 4.0, 8.0][rng.below(4)]);
                    } else if roll < 58 {
                        g.set_cost(x, z, [f32::NAN, -3.0, 0.0, 1.0e9][rng.below(4)]);
                    }
                }
            }
            let mut island = None;
            if w >= 8 && h >= 8 {
                let ix = 2 + rng.below(w - 4);
                let iz = 2 + rng.below(h - 4);
                g.set_blocked(ix, iz, false);
                for dz in -1_isize..=1 {
                    for dx in -1_isize..=1 {
                        if dx != 0 || dz != 0 {
                            g.set_blocked(
                                (ix as isize + dx) as usize,
                                (iz as isize + dz) as usize,
                                true,
                            );
                        }
                    }
                }
                island = Some((ix, iz));
            }

            // Off-mesh links: a mix of bidirectional doors and one-way drops.
            let mut edge_map: RefEdges = HashMap::new();
            for _ in 0..rng.below(5) {
                let from = (rng.below(w), rng.below(h));
                let to = (rng.below(w), rng.below(h));
                let cost = [0.5_f32, 2.0, 7.5][rng.below(3)];
                let bidirectional = rng.below(2) == 0;
                if bidirectional {
                    g.add_portal(from, to, cost);
                } else {
                    g.add_portal_one_way(from, to, cost);
                }
                if from != to && g.is_walkable(from.0, from.1) && g.is_walkable(to.0, to.1) {
                    declare_portal(&g, from, to, cost, bidirectional, &mut edge_map);
                }
            }
            let mut portals: Vec<RefPortal> = edge_map
                .iter()
                .map(|(&(from, to), &cost)| (from, to, cost))
                .collect();
            portals.sort_by_key(|&(from, to, _)| (from, to));

            // Every fourth case gets a wall with exactly one off-mesh link
            // across it, so the sweep must actually route through a portal
            // instead of merely living with portals present.
            let mut forced = None;
            if case % 4 == 3 && w >= 4 && h >= 2 {
                let wall = w / 2;
                for z in 0..h {
                    g.set_blocked(wall, z, true);
                }
                let from = (wall - 1, h / 2);
                let to = (wall + 1, h / 2);
                g.set_blocked(from.0, from.1, false);
                g.set_blocked(to.0, to.1, false);
                g.add_portal(from, to, 3.0);
                declare_portal(&g, from, to, 3.0, true, &mut edge_map);
                portals = edge_map
                    .iter()
                    .map(|(&(a, b), &cost)| (a, b, cost))
                    .collect();
                portals.sort_by_key(|&(from, to, _)| (from, to));
                forced = Some((from, to));
            }

            let walkable: Vec<(usize, usize)> = (0..h)
                .flat_map(|z| (0..w).map(move |x| (x, z)))
                .filter(|&(x, z)| g.is_walkable(x, z))
                .collect();
            if walkable.len() < 2 {
                continue;
            }

            let mut pairs = Vec::new();
            for _ in 0..6 {
                pairs.push((
                    walkable[rng.below(walkable.len())],
                    walkable[rng.below(walkable.len())],
                ));
            }
            // Start == goal.
            pairs.push((walkable[0], walkable[0]));
            // The sealed island in both directions (usually unreachable).
            if let Some(cell) = island {
                pairs.push((cell, walkable[0]));
                pairs.push((walkable[0], cell));
            }
            // Blocked endpoints must fail, not snap, in the cell API.
            let blocked: Vec<(usize, usize)> = (0..h)
                .flat_map(|z| (0..w).map(move |x| (x, z)))
                .filter(|&(x, z)| !g.is_walkable(x, z))
                .collect();
            if let Some(&cell) = blocked.first() {
                pairs.push((cell, walkable[0]));
                pairs.push((walkable[0], cell));
            }
            if let Some(pair) = forced {
                pairs.push(pair);
            }

            for (query, (start, goal)) in pairs.into_iter().enumerate() {
                let context = format!(
                    "case {case} query {query} start {start:?} goal {goal:?} \
                     size {w}x{h} cell {cell_size}"
                );
                let oracle = reference_cost(&g, start, goal, &portals);
                let fresh = g.find_path_cells_with(start, goal, &mut NavScratch::default());
                let again = g.find_path_cells_with(start, goal, &mut NavScratch::default());
                let reused = g.find_path_cells_with(start, goal, &mut shared);
                let thread_local = g.find_path_cells(start, goal);

                assert_eq!(
                    fresh.is_some(),
                    oracle.is_some(),
                    "{context}: A* {:?} vs oracle {oracle:?}",
                    fresh.as_ref().map(|path| path.cost)
                );
                if let (Some(path), Some(expected)) = (&fresh, oracle) {
                    // Costs are f32 and A* / Dijkstra accumulate them in
                    // different orders; equal-cost corridors may also differ
                    // (the documented tie policy only fixes heap order), so
                    // the oracle comparison is on cost, not on the corridor.
                    let tolerance = 1.0e-4 * expected.max(1.0);
                    assert!(
                        (path.cost - expected).abs() <= tolerance,
                        "{context}: A* cost {} vs oracle {expected}",
                        path.cost
                    );
                    assert_corridor_valid(&g, path, start, goal, &portals, &context);
                }
                if forced == Some((start, goal)) {
                    let path = fresh
                        .as_ref()
                        .expect("the sealed wall leaves the portal as the only route");
                    assert!(
                        path.cells
                            .windows(2)
                            .any(|pair| pair[0] == start && pair[1] == goal),
                        "{context}: the corridor must use the portal across the wall"
                    );
                }

                // Same query, same seed: bit-for-bit identical results with
                // fresh, reused and thread-local scratch.
                assert_eq!(
                    fingerprint(fresh.as_ref()),
                    fingerprint(again.as_ref()),
                    "{context}: repeated query is not deterministic"
                );
                assert_eq!(
                    fingerprint(fresh.as_ref()),
                    fingerprint(reused.as_ref()),
                    "{context}: reused scratch differs from fresh scratch"
                );
                assert_eq!(
                    fingerprint(fresh.as_ref()),
                    fingerprint(thread_local.as_ref()),
                    "{context}: thread-local scratch differs from fresh scratch"
                );

                // The world-space wrapper on exact cell centres must agree.
                if g.is_walkable(start.0, start.1) && g.is_walkable(goal.0, goal.1) {
                    let start_world = g.world_of(start.0, start.1);
                    let goal_world = g.world_of(goal.0, goal.1);
                    let world = g.find_path(start_world, goal_world);
                    assert_eq!(
                        fingerprint(fresh.as_ref()),
                        fingerprint(world.as_ref()),
                        "{context}: find_path differs from find_path_cells"
                    );
                    if let Some(path) = &world {
                        let polyline: f32 = path
                            .points
                            .windows(2)
                            .map(|pair| (pair[1] - pair[0]).length())
                            .sum();
                        assert!(
                            (path.length - polyline).abs() <= 1.0e-3 * polyline.max(1.0),
                            "{context}: length {} vs polyline {polyline}",
                            path.length
                        );
                    }
                }
                digests.push(fingerprint(fresh.as_ref()));
            }
        }
        digests
    }

    #[test]
    fn xorshift_sweep_matches_reference_oracle_and_replays() {
        let first = run_xorshift_sweep(SWEEP_SEED);
        assert!(
            first.len() > 200,
            "the sweep must actually run queries, ran {}",
            first.len()
        );
        let second = run_xorshift_sweep(SWEEP_SEED);
        assert_eq!(first, second, "the same seed must replay every query");
    }

    #[test]
    fn hostile_navigation_inputs_stay_well_formed() {
        let cost_matches = |path: &NavPath, expected: f32| {
            let tolerance = 1.0e-4 * expected.max(1.0);
            assert!(
                (path.cost - expected).abs() <= tolerance,
                "cost {} vs oracle {expected}",
                path.cost
            );
        };

        // NaN / infinite construction values are repaired, not propagated.
        let g = NavGrid::new(
            6,
            6,
            f32::NAN,
            Vec3::new(f32::NAN, f32::INFINITY, f32::NEG_INFINITY),
        );
        assert_eq!(g.cell_size(), 1.0);
        assert_eq!(g.origin(), Vec3::ZERO);
        let path = g.find_path_cells((0, 0), (5, 5)).unwrap();
        cost_matches(&path, reference_cost(&g, (0, 0), (5, 5), &[]).unwrap());
        assert!(path
            .points
            .iter()
            .all(|point| point.x.is_finite() && point.y.is_finite() && point.z.is_finite()));

        // Start == goal is a single zero-cost cell.
        let g = grid(8, 8);
        let path = g.find_path_cells((3, 4), (3, 4)).unwrap();
        assert_eq!(path.cells, vec![(3, 4)]);
        assert_eq!(path.cost, 0.0);
        assert_eq!(path.points, vec![g.world_of(3, 4)]);
        assert_eq!(path.length, 0.0);

        // Blocked endpoints: the cell API refuses, the world API snaps within
        // four cells and never returns a blocked first cell.
        let mut g = grid(8, 8);
        g.set_blocked(0, 0, true);
        assert!(g.find_path_cells((0, 0), (7, 7)).is_none());
        assert!(g.find_path_cells((7, 7), (0, 0)).is_none());
        let snapped = g
            .find_path(Vec3::new(0.5, 0.0, 0.5), Vec3::new(7.5, 0.0, 7.5))
            .expect("a walkable cell exists within four cells");
        assert!(g.is_walkable(snapped.cells[0].0, snapped.cells[0].1));

        // A fully blocked grid never invents a path.
        let mut sealed = grid(5, 5);
        for z in 0..5 {
            for x in 0..5 {
                sealed.set_blocked(x, z, true);
            }
        }
        assert!(sealed.find_path_cells((0, 0), (4, 4)).is_none());
        assert!(sealed
            .find_path(Vec3::new(0.5, 0.0, 0.5), Vec3::new(4.5, 0.0, 4.5))
            .is_none());

        // A portal is not a shortcut into a cell that is blocked later: with a
        // sealed wall the far side is unreachable again.
        let mut g = grid(6, 6);
        for z in 0..6 {
            g.set_blocked(3, z, true);
        }
        g.add_portal((2, 2), (4, 2), 4.0);
        assert!(g.find_path_cells((2, 2), (4, 3)).is_some());
        g.set_blocked(4, 2, true);
        assert!(g.find_path_cells((2, 2), (4, 3)).is_none());
        assert!(reference_cost(&g, (2, 2), (4, 3), &[((2, 2), (4, 2), 4.0)]).is_none());

        // Huge grids: wide enough for the cluster heuristic, and ultra-wide
        // with a single row.
        let huge = NavGrid::new(512, 512, 1.0, Vec3::ZERO);
        let path = huge.find_path_cells((0, 0), (511, 511)).unwrap();
        let expected = 511.0 * SQRT2;
        assert!(
            (path.cost - expected).abs() <= 1.0e-2,
            "512x512 cost {} vs {expected}",
            path.cost
        );

        let line = NavGrid::new(40_000, 1, 1.0, Vec3::ZERO);
        let path = line.find_path_cells((0, 0), (39_999, 0)).unwrap();
        assert!((path.cost - 39_999.0).abs() <= 1.0e-1, "cost {}", path.cost);
        cost_matches(
            &path,
            reference_cost(&line, (0, 0), (39_999, 0), &[]).unwrap(),
        );

        // Zero-radius agent plus a hostile bake configuration: sanitised
        // values still bake a grid the reference agrees with.
        assert_eq!(
            NavBakeConfig {
                max_cells: 0,
                ..Default::default()
            }
            .sanitized()
            .max_cells,
            1
        );
        let field = Heightfield::flat(Vec3::ZERO, 20, 1.0, 0.0);
        let bounds = AABB::new(Vec3::ZERO, Vec3::new(16.0, 4.0, 16.0));
        let baker = NavBaker::bake(
            bounds,
            NavBakeConfig {
                cell_size: f32::NAN,
                agent_radius: 0.0,
                agent_height: f32::NAN,
                max_step: f32::INFINITY,
                max_slope: f32::NAN,
                slope_cost: f32::NAN,
                max_cells: usize::MAX,
            },
            &field,
        );
        let config = baker.config();
        assert_eq!(config.cell_size, 1.0);
        assert_eq!(config.agent_radius, 0.0);
        assert!(config.max_step <= config.agent_height);
        let g = baker.grid();
        assert!(g.is_walkable(0, 0) && g.is_walkable(15, 15));
        let path = g.find_path_cells((0, 0), (15, 15)).unwrap();
        cost_matches(&path, reference_cost(g, (0, 0), (15, 15), &[]).unwrap());
    }

    // -----------------------------------------------------------------
    // Baking
    // -----------------------------------------------------------------

    fn flat_field(size: usize) -> Heightfield {
        Heightfield::flat(Vec3::ZERO, size, 1.0, 0.0)
    }

    /// A baker over a `width` x `height` flat area, one world unit per cell.
    fn baker_for(width: usize, height: usize, config: NavBakeConfig) -> NavBaker {
        let field = flat_field(width.max(height) + 1);
        NavBaker::bake(
            AABB::new(Vec3::ZERO, Vec3::new(width as f32, 4.0, height as f32)),
            config,
            &field,
        )
    }

    fn box3(min: Vec3, max: Vec3) -> AABB {
        AABB::new(min, max)
    }

    #[test]
    fn bake_wall_and_door_fixture() {
        let mut baker = baker_for(
            24,
            16,
            NavBakeConfig {
                agent_radius: 0.0,
                ..Default::default()
            },
        );
        // Wall at x = 10 with a door gap at z = 6..8.
        baker.add_obstacle(box3(
            Vec3::new(10.0, -1.0, 2.0),
            Vec3::new(11.0, 3.0, 6.0),
        ));
        baker.add_obstacle(box3(
            Vec3::new(10.0, -1.0, 8.0),
            Vec3::new(11.0, 3.0, 12.0),
        ));
        let door = baker.add_obstacle(box3(
            Vec3::new(10.0, -1.0, 6.0),
            Vec3::new(11.0, 3.0, 8.0),
        ));

        let start = Vec3::new(1.5, 0.0, 7.0);
        let goal = Vec3::new(22.5, 0.0, 7.0);
        let crosses_door = |path: &NavPath| {
            path.cells
                .iter()
                .any(|&(x, z)| x == 10 && (6..8).contains(&z))
        };

        let closed = baker
            .grid()
            .find_path(start, goal)
            .expect("there is a route around the wall");
        assert!(
            !crosses_door(&closed),
            "closed door was crossed: {:?}",
            closed.cells
        );
        assert!(
            closed
                .cells
                .iter()
                .any(|&(x, z)| x == 10 && !(6..8).contains(&z)),
            "closed-door path must round the wall: {:?}",
            closed.cells
        );

        assert!(baker.set_obstacle_enabled(door, false));
        let open = baker
            .grid()
            .find_path(start, goal)
            .expect("the open door is a route");
        assert!(
            crosses_door(&open),
            "open door was not used: {:?}",
            open.cells
        );
        assert!(open.cost < closed.cost);

        assert!(baker.set_obstacle_enabled(door, true));
        let reclosed = baker.grid().find_path(start, goal).expect("detour again");
        assert!(!crosses_door(&reclosed), "re-closed door was crossed");
    }

    #[test]
    fn bake_narrow_gap_is_blocked_by_agent_radius() {
        let walls = [
            box3(Vec3::new(0.0, -1.0, 0.0), Vec3::new(8.0, 3.0, 4.0)),
            box3(Vec3::new(0.0, -1.0, 5.0), Vec3::new(8.0, 3.0, 8.0)),
        ];
        let mut wide = baker_for(
            8,
            8,
            NavBakeConfig {
                agent_radius: 0.6,
                ..Default::default()
            },
        );
        let mut thin = baker_for(
            8,
            8,
            NavBakeConfig {
                agent_radius: 0.2,
                ..Default::default()
            },
        );
        for wall in walls {
            wide.add_obstacle(wall);
            thin.add_obstacle(wall);
        }
        let start = Vec3::new(4.5, 0.0, 1.5);
        let goal = Vec3::new(4.5, 0.0, 6.5);
        assert!(
            wide.grid().find_path(start, goal).is_none(),
            "a 0.6 radius agent must not fit a 1-unit gap"
        );
        assert!(
            thin.grid().find_path(start, goal).is_some(),
            "a 0.2 radius agent fits the same gap"
        );
    }

    #[test]
    fn bake_zero_agent_radius_is_valid_and_does_not_dilate() {
        let wall = box3(Vec3::new(10.0, -1.0, 0.0), Vec3::new(11.0, 3.0, 4.0));

        let mut bare = baker_for(
            12,
            4,
            NavBakeConfig {
                agent_radius: 0.0,
                ..Default::default()
            },
        );
        bare.add_obstacle(wall);
        assert!(!bare.grid().is_walkable(10, 0));
        assert!(bare.grid().is_walkable(9, 0));
        assert!(bare.grid().is_walkable(11, 0));

        let mut padded = baker_for(
            12,
            4,
            NavBakeConfig {
                agent_radius: 0.6,
                ..Default::default()
            },
        );
        padded.add_obstacle(wall);
        assert!(!padded.grid().is_walkable(9, 0));
        assert!(!padded.grid().is_walkable(10, 0));
        assert!(!padded.grid().is_walkable(11, 0));
        assert!(padded.grid().is_walkable(8, 0));
    }

    #[test]
    fn bake_respects_height_clearance_and_step_height() {
        let mut baker = baker_for(
            6,
            6,
            NavBakeConfig {
                agent_radius: 0.0,
                agent_height: 1.8,
                max_step: 0.3,
                ..Default::default()
            },
        );
        // A bridge above the agent's head does not block.
        baker.add_obstacle(box3(
            Vec3::new(0.0, 2.5, 2.0),
            Vec3::new(6.0, 3.0, 3.0),
        ));
        assert!(baker.grid().is_walkable(3, 2));
        // A kerb below the step height does not block.
        baker.add_obstacle(box3(
            Vec3::new(0.0, 0.0, 4.0),
            Vec3::new(6.0, 0.2, 5.0),
        ));
        assert!(baker.grid().is_walkable(3, 4));
        // A wall spanning the agent's body does.
        baker.add_obstacle(box3(
            Vec3::new(0.0, 0.0, 0.0),
            Vec3::new(6.0, 2.0, 1.0),
        ));
        assert!(!baker.grid().is_walkable(3, 0));
    }

    #[test]
    fn bake_overlapping_colliders_are_counted() {
        let mut baker = baker_for(
            10,
            4,
            NavBakeConfig {
                agent_radius: 0.0,
                ..Default::default()
            },
        );
        let a = baker.add_obstacle(box3(
            Vec3::new(2.0, -1.0, 0.0),
            Vec3::new(5.0, 2.0, 4.0),
        ));
        let b = baker.add_obstacle(box3(
            Vec3::new(3.0, -1.0, 0.0),
            Vec3::new(6.0, 2.0, 4.0),
        ));
        for x in 3..5 {
            assert!(!baker.grid().is_walkable(x, 0));
        }
        assert!(baker.remove_obstacle(a));
        for x in 3..5 {
            assert!(
                !baker.grid().is_walkable(x, 0),
                "cell {x} is still covered by the other collider"
            );
        }
        assert!(!baker.grid().is_walkable(5, 0));
        assert!(baker.grid().is_walkable(2, 0));
        assert!(baker.remove_obstacle(b));
        for x in 0..10 {
            assert!(baker.grid().is_walkable(x, 0));
        }
        assert!(!baker.remove_obstacle(a), "removing twice must fail");
    }

    #[test]
    fn bake_normalises_inverted_rectangles() {
        let config = NavBakeConfig {
            agent_radius: 0.0,
            ..Default::default()
        };
        let mut normal = baker_for(8, 8, config);
        let mut inverted = baker_for(8, 8, config);
        normal.add_obstacle(box3(
            Vec3::new(2.0, -1.0, 3.0),
            Vec3::new(5.0, 2.0, 6.0),
        ));
        inverted.add_obstacle(box3(
            Vec3::new(5.0, 2.0, 3.0),
            Vec3::new(2.0, -1.0, 6.0),
        ));
        for z in 0..8 {
            for x in 0..8 {
                assert_eq!(
                    normal.grid().is_walkable(x, z),
                    inverted.grid().is_walkable(x, z),
                    "cell ({x}, {z})"
                );
            }
        }
    }

    #[test]
    fn bake_non_finite_obstacle_blocks_conservatively() {
        let mut baker = baker_for(
            8,
            8,
            NavBakeConfig {
                agent_radius: 0.0,
                ..Default::default()
            },
        );
        let id = baker.add_obstacle(box3(
            Vec3::new(f32::NAN, -1.0, 3.0),
            Vec3::new(4.0, 2.0, 4.0),
        ));
        for x in 0..8 {
            assert!(
                !baker.grid().is_walkable(x, 3),
                "a NaN x span must block row 3 at x = {x}"
            );
        }
        assert!(baker.grid().is_walkable(0, 4));
        // The widened box is stored consistently, so removal restores it.
        assert!(baker.remove_obstacle(id));
        for x in 0..8 {
            assert!(baker.grid().is_walkable(x, 3));
        }
    }

    #[test]
    fn bake_blocks_non_finite_heightfield_cells() {
        let bounds = AABB::new(Vec3::ZERO, Vec3::new(4.0, 2.0, 4.0));

        let mut field = flat_field(5);
        field.heights[0] = f32::NAN;
        let baker = NavBaker::bake(bounds, NavBakeConfig::default(), &field);
        assert!(
            !baker.grid().is_walkable(0, 0),
            "a NaN sample must block its cell"
        );
        assert!(baker.grid().is_walkable(3, 3));

        // A heightfield with no usable cell size has no ground at all.
        let mut broken = flat_field(5);
        broken.cell_size = f32::INFINITY;
        let baker = NavBaker::bake(bounds, NavBakeConfig::default(), &broken);
        for z in 0..4 {
            for x in 0..4 {
                assert!(
                    !baker.grid().is_walkable(x, z),
                    "cell ({x}, {z}) has no usable ground"
                );
            }
        }
    }

    #[test]
    fn bake_blocks_cells_outside_the_heightfield() {
        let field = flat_field(5); // covers 0..4
        let bounds = AABB::new(Vec3::ZERO, Vec3::new(10.0, 2.0, 10.0));
        let baker = NavBaker::bake(bounds, NavBakeConfig::default(), &field);
        assert!(baker.grid().is_walkable(0, 0));
        assert!(!baker.grid().is_walkable(8, 8));
    }

    #[test]
    fn bake_blocks_steep_slopes_and_prices_walkable_ones() {
        let bounds = AABB::new(Vec3::ZERO, Vec3::new(6.0, 12.0, 6.0));

        // A 0.5 rise per cell is walkable but costs more than flat ground.
        let mut heights = vec![0.0f32; 49];
        for z in 0..7 {
            for x in 0..7 {
                heights[z * 7 + x] = match x {
                    0 | 1 => 0.0,
                    2 => 0.5,
                    _ => 1.0,
                };
            }
        }
        let ramp = Heightfield::new(Vec3::ZERO, 7, 1.0, heights);
        let baker = NavBaker::bake(bounds, NavBakeConfig::default(), &ramp);
        assert!(baker.grid().is_walkable(1, 0));
        assert!(
            baker.grid().cost(1, 0) > 1.0,
            "a sloped cell must cost more than flat ground"
        );

        // A cliff of 3 units per cell is far above `max_slope`.
        let mut heights = vec![0.0f32; 49];
        for z in 0..7 {
            for x in 0..7 {
                heights[z * 7 + x] = if x >= 2 { 3.0 } else { 0.0 };
            }
        }
        let cliff = Heightfield::new(Vec3::ZERO, 7, 1.0, heights);
        let baker = NavBaker::bake(bounds, NavBakeConfig::default(), &cliff);
        assert!(!baker.grid().is_walkable(1, 0), "the cliff face is blocked");
        assert!(baker.grid().is_walkable(0, 0));
        assert!(baker.grid().is_walkable(3, 0));
    }

    #[test]
    fn bake_incremental_door_update_touches_only_its_cells() {
        let mut baker = baker_for(
            24,
            16,
            NavBakeConfig {
                agent_radius: 0.0,
                ..Default::default()
            },
        );
        baker.add_obstacle(box3(
            Vec3::new(10.0, -1.0, 2.0),
            Vec3::new(11.0, 3.0, 6.0),
        ));
        baker.add_obstacle(box3(
            Vec3::new(10.0, -1.0, 8.0),
            Vec3::new(11.0, 3.0, 12.0),
        ));
        let door = baker.add_obstacle(box3(
            Vec3::new(10.0, -1.0, 6.0),
            Vec3::new(11.0, 3.0, 8.0),
        ));

        assert!(baker.set_obstacle_enabled(door, false));
        assert_eq!(
            baker.last_updated_cells(),
            2,
            "only the two door cells change"
        );
        assert!(baker.grid().is_walkable(10, 6) && baker.grid().is_walkable(10, 7));
        assert!(baker.last_updated_cells() < baker.grid().cell_count());

        // A full rebake from the same inputs must agree with the
        // incrementally maintained state.
        let (width, height) = (baker.grid().width(), baker.grid().height());
        let snapshot = |grid: &NavGrid| -> Vec<bool> {
            (0..grid.cell_count())
                .map(|i| grid.is_blocked(i % width, i / width))
                .collect()
        };
        let before = snapshot(baker.grid());
        baker.rebake(&flat_field(25));
        assert_eq!(before, snapshot(baker.grid()));
        assert_eq!(height, 16);

        // Moving the door updates both the old and the new footprint.
        assert!(baker.set_obstacle_enabled(door, true));
        assert!(baker.set_obstacle(
            door,
            box3(
                Vec3::new(10.0, -1.0, 7.0),
                Vec3::new(11.0, 3.0, 9.0),
            )
        ));
        assert!(baker.grid().is_walkable(10, 6));
        assert!(!baker.grid().is_walkable(10, 7));
        assert!(!baker.grid().is_walkable(10, 8));
    }

    /// `last_updated_cells` used to sum the old and new footprints, so every
    /// cell covered by both rectangles of a moved obstacle was counted twice.
    #[test]
    fn bake_moved_obstacle_counts_only_the_symmetric_difference() {
        let mut baker = baker_for(
            12,
            8,
            NavBakeConfig {
                agent_radius: 0.0,
                ..Default::default()
            },
        );
        let id = baker.add_obstacle(box3(
            Vec3::new(2.0, -1.0, 0.0),
            Vec3::new(5.0, 2.0, 3.0),
        ));
        assert_eq!(baker.last_updated_cells(), 9, "3 x 3 footprint");

        // Old {2,3,4} x {0,1,2}, new {3,4,5,6} x {1,2,3}: 4 shared cells,
        // 5 old-only and 8 new-only.
        assert!(baker.set_obstacle(
            id,
            box3(Vec3::new(3.0, -1.0, 1.0), Vec3::new(7.0, 2.0, 4.0)),
        ));
        assert_eq!(
            baker.last_updated_cells(),
            13,
            "only the old-only and new-only cells change"
        );

        for z in 0..8 {
            for x in 0..12 {
                let new = (3..=6).contains(&x) && (1..=3).contains(&z);
                assert_eq!(
                    !baker.grid().is_walkable(x, z),
                    new,
                    "cell ({x}, {z})"
                );
            }
        }
    }

    #[test]
    fn bake_noop_obstacle_move_reports_zero() {
        let mut baker = baker_for(
            8,
            8,
            NavBakeConfig {
                agent_radius: 0.0,
                ..Default::default()
            },
        );
        let id = baker.add_obstacle(box3(
            Vec3::new(2.0, -1.0, 2.0),
            Vec3::new(5.0, 2.0, 5.0),
        ));
        assert_eq!(baker.last_updated_cells(), 9);

        // The exact same box.
        assert!(baker.set_obstacle(
            id,
            box3(Vec3::new(2.0, -1.0, 2.0), Vec3::new(5.0, 2.0, 5.0)),
        ));
        assert_eq!(baker.last_updated_cells(), 0);

        // Different numbers, same rasterised cells.
        assert!(baker.set_obstacle(
            id,
            box3(Vec3::new(2.1, -1.0, 2.1), Vec3::new(4.9, 2.0, 4.9)),
        ));
        assert_eq!(baker.last_updated_cells(), 0);
    }

    #[test]
    fn bake_add_and_remove_report_their_own_footprints() {
        let mut baker = baker_for(
            10,
            6,
            NavBakeConfig {
                agent_radius: 0.0,
                ..Default::default()
            },
        );
        let rect = box3(Vec3::new(1.0, -1.0, 1.0), Vec3::new(4.0, 2.0, 4.0));
        let id = baker.add_obstacle(rect);
        assert_eq!(baker.last_updated_cells(), 9, "pure add");
        assert!(baker.remove_obstacle(id));
        assert_eq!(baker.last_updated_cells(), 9, "pure remove");

        // A move to a disjoint rectangle is a pure remove plus a pure add.
        let id = baker.add_obstacle(rect);
        assert!(baker.set_obstacle(
            id,
            box3(Vec3::new(6.0, -1.0, 1.0), Vec3::new(8.0, 2.0, 3.0)),
        ));
        assert_eq!(baker.last_updated_cells(), 9 + 4);
    }

    /// Adding an obstacle over cells another one already blocks changes no
    /// cell's walkability, so it reports zero; the cells stay blocked until
    /// the last obstacle covering them is removed.
    #[test]
    fn bake_overlapping_add_and_remove_report_only_walkability_crossings() {
        let mut baker = baker_for(
            10,
            6,
            NavBakeConfig {
                agent_radius: 0.0,
                ..Default::default()
            },
        );
        let rect = box3(Vec3::new(2.0, -1.0, 1.0), Vec3::new(5.0, 2.0, 4.0));
        let a = baker.add_obstacle(rect);
        assert_eq!(baker.last_updated_cells(), 9);
        let b = baker.add_obstacle(rect);
        assert_eq!(
            baker.last_updated_cells(),
            0,
            "the second obstacle blocks nothing new"
        );
        assert!(!baker.grid().is_walkable(3, 2));

        assert!(baker.remove_obstacle(a));
        assert_eq!(
            baker.last_updated_cells(),
            0,
            "removing one of two leaves every cell blocked"
        );
        assert!(
            !baker.grid().is_walkable(3, 2),
            "the remaining obstacle still blocks"
        );

        assert!(baker.remove_obstacle(b));
        assert_eq!(baker.last_updated_cells(), 9, "the last removal unblocks");
        assert!(baker.grid().is_walkable(3, 2));
    }

    /// A partial overlap only counts the cells that were not already blocked.
    #[test]
    fn bake_partially_overlapping_add_counts_only_new_cells() {
        let mut baker = baker_for(
            12,
            8,
            NavBakeConfig {
                agent_radius: 0.0,
                ..Default::default()
            },
        );
        // {2,3,4} x {1,2,3}.
        baker.add_obstacle(box3(
            Vec3::new(2.0, -1.0, 1.0),
            Vec3::new(5.0, 2.0, 4.0),
        ));
        assert_eq!(baker.last_updated_cells(), 9);
        // {4,5,6} x {1,2,3}: the x = 4 column is shared, 2 x 3 = 6 cells are new.
        baker.add_obstacle(box3(
            Vec3::new(4.0, -1.0, 1.0),
            Vec3::new(7.0, 2.0, 4.0),
        ));
        assert_eq!(baker.last_updated_cells(), 6);
    }

    #[test]
    fn bake_disabling_one_of_two_overlapping_obstacles_reports_zero() {
        let mut baker = baker_for(
            10,
            6,
            NavBakeConfig {
                agent_radius: 0.0,
                ..Default::default()
            },
        );
        let rect = box3(Vec3::new(2.0, -1.0, 1.0), Vec3::new(5.0, 2.0, 4.0));
        let a = baker.add_obstacle(rect);
        assert_eq!(baker.last_updated_cells(), 9);
        let b = baker.add_obstacle(rect);
        assert_eq!(baker.last_updated_cells(), 0);

        assert!(baker.set_obstacle_enabled(b, false));
        assert_eq!(
            baker.last_updated_cells(),
            0,
            "the other obstacle still blocks every cell"
        );
        assert!(!baker.grid().is_walkable(3, 2));

        assert!(baker.set_obstacle_enabled(b, true));
        assert_eq!(
            baker.last_updated_cells(),
            0,
            "re-enabling changes nothing either"
        );

        assert!(baker.set_obstacle_enabled(a, false));
        assert_eq!(
            baker.last_updated_cells(),
            0,
            "the other obstacle still blocks every cell"
        );
        assert!(!baker.grid().is_walkable(3, 2));

        assert!(baker.set_obstacle_enabled(b, false));
        assert_eq!(
            baker.last_updated_cells(),
            9,
            "the last cover is gone, so the cells unblock"
        );
        assert!(baker.grid().is_walkable(3, 2));
    }

    #[test]
    fn bake_single_obstacle_enable_disable_reports_full_footprint() {
        let mut baker = baker_for(
            10,
            6,
            NavBakeConfig {
                agent_radius: 0.0,
                ..Default::default()
            },
        );
        let id = baker.add_obstacle(box3(
            Vec3::new(2.0, -1.0, 1.0),
            Vec3::new(5.0, 2.0, 4.0),
        ));
        assert_eq!(baker.last_updated_cells(), 9);

        assert!(baker.set_obstacle_enabled(id, false));
        assert_eq!(baker.last_updated_cells(), 9);
        assert!(baker.grid().is_walkable(3, 2));

        assert!(baker.set_obstacle_enabled(id, true));
        assert_eq!(baker.last_updated_cells(), 9);
        assert!(!baker.grid().is_walkable(3, 2));

        // Setting the state it already has is a no-op.
        assert!(baker.set_obstacle_enabled(id, true));
        assert_eq!(baker.last_updated_cells(), 0);
    }

    /// The reported count must equal the number of cells whose walkability
    /// actually changed, even when a stationary obstacle overlaps the moved
    /// one's old and new footprints.
    #[test]
    fn bake_move_count_matches_walkability_ground_truth() {
        let mut baker = baker_for(
            16,
            10,
            NavBakeConfig {
                agent_radius: 0.0,
                ..Default::default()
            },
        );
        baker.add_obstacle(box3(
            Vec3::new(4.0, -1.0, 2.0),
            Vec3::new(10.0, 2.0, 8.0),
        ));
        let mover = baker.add_obstacle(box3(
            Vec3::new(2.0, -1.0, 3.0),
            Vec3::new(6.0, 2.0, 6.0),
        ));
        let snapshot = |grid: &NavGrid| -> Vec<bool> {
            (0..grid.cell_count())
                .map(|i| grid.is_walkable(i % grid.width(), i / grid.width()))
                .collect()
        };
        let targets = [
            box3(Vec3::new(5.0, -1.0, 1.0), Vec3::new(9.0, 2.0, 5.0)),
            box3(Vec3::new(2.0, -1.0, 3.0), Vec3::new(6.0, 2.0, 6.0)),
            box3(Vec3::new(0.0, -1.0, 0.0), Vec3::new(3.0, 2.0, 3.0)),
            box3(Vec3::new(8.0, -1.0, 6.0), Vec3::new(12.0, 2.0, 9.0)),
        ];
        for target in targets {
            let before = snapshot(baker.grid());
            assert!(baker.set_obstacle(mover, target));
            let after = snapshot(baker.grid());
            let changed = before.iter().zip(&after).filter(|(a, b)| a != b).count();
            assert_eq!(
                baker.last_updated_cells(),
                changed,
                "target {target:?} must report exactly the walkability changes"
            );
            assert!(changed > 0, "target {target:?} must change something");
        }

        // Re-applying the current box is a no-op.
        let before = snapshot(baker.grid());
        assert!(baker.set_obstacle(mover, targets[targets.len() - 1]));
        assert_eq!(baker.last_updated_cells(), 0);
        assert_eq!(before, snapshot(baker.grid()));
    }

    #[test]
    #[should_panic(expected = "cell budget")]
    fn bake_rejects_grids_over_the_cell_budget() {
        let field = flat_field(2);
        let bounds = AABB::new(Vec3::ZERO, Vec3::new(1_000_000.0, 0.0, 1_000_000.0));
        let _ = NavBaker::bake(
            bounds,
            NavBakeConfig {
                cell_size: 0.001,
                max_cells: 1024,
                ..Default::default()
            },
            &field,
        );
    }
}
