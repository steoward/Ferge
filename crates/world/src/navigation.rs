//! Grid navigation, A* pathfinding and path smoothing.
//!
//! RAGE-style open worlds navigate pedestrians, police and traffic on baked
//! navigation meshes. The engine keeps a compact walkable grid (a poor man's
//! navmesh cell layer), runs A* with octile distance, forbids diagonal corner
//! cutting, supports per-cell traversal cost, and pulls the resulting cell
//! corridor into a short list of line-of-sight waypoints.
//!
//! Coordinates are XZ-plane cells; `Vec3::y` is carried through from the grid
//! origin so callers can attach a ground height.

use std::cmp::Ordering;
use std::collections::BinaryHeap;

use ow_math::Vec3;

const SQRT2: f32 = std::f32::consts::SQRT_2;
const DIAGONAL_COST: f32 = SQRT2;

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

/// A walkable-cell grid with traversal costs.
#[derive(Clone, Debug)]
pub struct NavGrid {
    width: usize,
    height: usize,
    cell_size: f32,
    origin: Vec3,
    blocked: Vec<bool>,
    cost: Vec<f32>,
}

impl NavGrid {
    /// Fully walkable grid; `origin` is the corner of cell `(0, 0)`.
    pub fn new(width: usize, height: usize, cell_size: f32, origin: Vec3) -> Self {
        let width = width.max(1);
        let height = height.max(1);
        let cell_size = if cell_size.is_finite() && cell_size > 0.0 {
            cell_size
        } else {
            1.0
        };
        let count = width * height;
        Self {
            width,
            height,
            cell_size,
            origin,
            blocked: vec![false; count],
            cost: vec![1.0; count],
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
            self.blocked[i] = blocked;
        }
    }

    /// Extra traversal multiplier (clamped to `1..=8`). Roads can be cheaper
    /// than deep snow, for example.
    pub fn set_cost(&mut self, x: usize, z: usize, cost: f32) {
        if self.in_bounds(x, z) {
            let i = self.index(x, z);
            self.cost[i] = if cost.is_finite() { cost.clamp(1.0, 8.0) } else { 1.0 };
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
        if self.cell_size <= 0.0 {
            return None;
        }
        let fx = (world.x - self.origin.x) / self.cell_size;
        let fz = (world.z - self.origin.z) / self.cell_size;
        if fx < 0.0 || fz < 0.0 {
            return None;
        }
        let x = fx.floor() as usize;
        let z = fz.floor() as usize;
        self.in_bounds(x, z).then_some((x, z))
    }

    /// Centre of a cell in world space.
    pub fn world_of(&self, x: usize, z: usize) -> Vec3 {
        self.origin
            + Vec3::new(
                (x as f32 + 0.5) * self.cell_size,
                0.0,
                (z as f32 + 0.5) * self.cell_size,
            )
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
        for radius in 1..=max_radius as isize {
            for dz in -radius..=radius {
                for dx in -radius..=radius {
                    if dx.abs() != radius && dz.abs() != radius {
                        continue;
                    }
                    let x = cell.0 as isize + dx;
                    let z = cell.1 as isize + dz;
                    if x < 0 || z < 0 {
                        continue;
                    }
                    let (x, z) = (x as usize, z as usize);
                    if self.is_walkable(x, z) {
                        return Some((x, z));
                    }
                }
            }
        }
        None
    }

    /// Plans a path between two world positions. Blocked endpoints are
    /// snapped up to four cells away.
    pub fn find_path(&self, start: Vec3, goal: Vec3) -> Option<NavPath> {
        let mut scratch = NavScratch::default();
        self.find_path_with(start, goal, &mut scratch)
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
        if let Some(first) = path.points.first_mut() {
            if self.cell_at(start) == Some(start_cell) {
                *first = Vec3::new(start.x, self.origin.y, start.z);
            }
        }
        if let Some(last) = path.points.last_mut() {
            if self.cell_at(goal) == Some(goal_cell) {
                *last = Vec3::new(goal.x, self.origin.y, goal.z);
            }
        }
        path.length = path
            .points
            .windows(2)
            .map(|w| (w[1] - w[0]).length())
            .sum();
        Some(path)
    }

    /// A* over cells, returning the smoothed corridor.
    pub fn find_path_cells(
        &self,
        start: (usize, usize),
        goal: (usize, usize),
    ) -> Option<NavPath> {
        let mut scratch = NavScratch::default();
        self.find_path_cells_with(start, goal, &mut scratch)
    }

    /// A* over cells with reusable scratch storage.
    pub fn find_path_cells_with(
        &self,
        start: (usize, usize),
        goal: (usize, usize),
        scratch: &mut NavScratch,
    ) -> Option<NavPath> {
        if !self.is_walkable(start.0, start.1) || !self.is_walkable(goal.0, goal.1) {
            return None;
        }
        let start_i = self.index(start.0, start.1);
        let goal_i = self.index(goal.0, goal.1);
        let generation = scratch.begin(self.cell_count());
        let NavScratch {
            g,
            came,
            seen,
            closed,
            heap,
            ..
        } = scratch;

        g[start_i] = 0.0;
        seen[start_i] = generation;
        heap.push(Open {
            f: self.heuristic(start.0, start.1, goal.0, goal.1),
            index: start_i,
        });

        while let Some(Open { index, .. }) = heap.pop() {
            if closed[index] == generation {
                continue;
            }
            if index == goal_i {
                let cells = self.reconstruct(came, start_i, goal_i);
                return Some(self.build_path(&cells));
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
                if !known || tentative + 1.0e-5 < g[ni] {
                    g[ni] = tentative;
                    came[ni] = index;
                    seen[ni] = generation;
                    let f = tentative + self.heuristic(nx, nz, goal.0, goal.1);
                    heap.push(Open { f, index: ni });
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

    fn build_path(&self, cells: &[(usize, usize)]) -> NavPath {
        if cells.is_empty() {
            return NavPath {
                points: Vec::new(),
                cells: Vec::new(),
                length: 0.0,
            };
        }
        let raw: Vec<Vec3> = cells.iter().map(|&(x, z)| self.world_of(x, z)).collect();

        // Greedy string pulling: from the anchor, keep the farthest cell that
        // is still reachable in a straight walkable line.
        let mut keep = vec![0usize];
        let mut anchor = 0usize;
        while anchor + 1 < cells.len() {
            let mut reach = anchor + 1;
            let mut probe = anchor + 2;
            while probe < cells.len() {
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

        let points: Vec<Vec3> = keep.iter().map(|&i| raw[i]).collect();
        let length = points.windows(2).map(|w| (w[1] - w[0]).length()).sum();
        NavPath {
            points,
            cells: cells.to_vec(),
            length,
        }
    }

    /// Supercover walk between two cell centres; a diagonal step also requires
    /// both side cells to be open so smoothing cannot cut corners.
    pub fn line_walkable(&self, a: (usize, usize), b: (usize, usize)) -> bool {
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
/// removes the per-query allocation of the cost/visited arrays.
#[derive(Default)]
pub struct NavScratch {
    g: Vec<f32>,
    came: Vec<usize>,
    seen: Vec<u32>,
    closed: Vec<u32>,
    generation: u32,
    heap: BinaryHeap<Open>,
}

impl NavScratch {
    /// Starts a new generation, growing the arrays once for the largest grid.
    fn begin(&mut self, cells: usize) -> u32 {
        if self.g.len() < cells {
            self.g.resize(cells, 0.0);
            self.came.resize(cells, usize::MAX);
            self.seen.resize(cells, 0);
            self.closed.resize(cells, 0);
            self.generation = 0;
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
}

