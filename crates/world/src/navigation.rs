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
//!
//! Coordinates are XZ-plane cells; `Vec3::y` is carried through from the grid
//! origin so callers can attach a ground height.

use std::cell::RefCell;
use std::cmp::Ordering;
use std::collections::{BinaryHeap, HashMap};
use std::sync::atomic::{AtomicU64, Ordering as AtomicOrdering};

use ow_math::Vec3;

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
}
