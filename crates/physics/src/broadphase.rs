//! Spatial-hash broadphase.
//!
//! Uniform-grid hashing reduces narrowphase candidate pairs from O(n²) to
//! roughly O(n) by bucketing bodies into cells of a fixed world size and only
//! testing bodies that share a cell. Oversized bodies live in a separate
//! large-object list instead of being inserted into millions of cells.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;

use ow_math::Vec3;

/// Bodies covering more cells than this are kept in the large-object list.
const MAX_CELLS_PER_BODY: i128 = 1024;

/// A spatial hash with a fixed cell size and 64-bit 3D keys.
#[derive(Debug, Clone)]
pub struct SpatialHash {
    cell_size: f32,
    inverse_cell_size: f32,
    cells: HashMap<(i64, i64, i64), Vec<u32>>,
    body_cells: HashMap<u32, Vec<(i64, i64, i64)>>,
    /// Bodies too large to enumerate cell-by-cell.
    large_bodies: HashMap<u32, Aabb>,
    stats: QueryStats,
    /// Generation of the latest `query`, used to deduplicate ids that appear
    /// in several neighbouring cells without a linear scan.
    query_generation: Cell<u32>,
    /// Last generation each body id was returned in.
    query_marks: RefCell<HashMap<u32, u32>>,
}

/// Counters describing how much work the last query performed, used to measure
/// broadphase effectiveness.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct QueryStats {
    pub queries: u32,
    pub candidates_checked: u32,
    pub pairs_found: u32,
}

/// An axis-aligned bounding box.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Aabb {
    pub min: Vec3,
    pub max: Vec3,
}

impl Aabb {
    /// Builds an AABB, normalising the inputs so `min` really is the minimum.
    ///
    /// NaN endpoints are propagated rather than silently discarded by
    /// `f32::min`/`max`, so a NaN box stays rejectable by [`SpatialHash::insert`]
    /// instead of becoming a finite phantom.
    pub fn new(a: Vec3, b: Vec3) -> Self {
        Self {
            min: Vec3::new(axis_min(a.x, b.x), axis_min(a.y, b.y), axis_min(a.z, b.z)),
            max: Vec3::new(axis_max(a.x, b.x), axis_max(a.y, b.y), axis_max(a.z, b.z)),
        }
    }

    /// Builds an AABB from a centre and half extents. Negative half extents
    /// are treated as their magnitude rather than producing an inverted box.
    pub fn from_center_half(center: Vec3, half: Vec3) -> Self {
        let half = Vec3::new(half.x.abs(), half.y.abs(), half.z.abs());
        Self {
            min: center - half,
            max: center + half,
        }
    }

    pub fn contains(&self, p: Vec3) -> bool {
        p.x >= self.min.x
            && p.x <= self.max.x
            && p.y >= self.min.y
            && p.y <= self.max.y
            && p.z >= self.min.z
            && p.z <= self.max.z
    }

    pub fn overlaps(&self, other: &Self) -> bool {
        self.min.x <= other.max.x
            && self.max.x >= other.min.x
            && self.min.y <= other.max.y
            && self.max.y >= other.min.y
            && self.min.z <= other.max.z
            && self.max.z >= other.min.z
    }

    pub fn center(&self) -> Vec3 {
        (self.min + self.max) * 0.5
    }

    pub fn half_extents(&self) -> Vec3 {
        (self.max - self.min) * 0.5
    }

    fn is_finite(&self) -> bool {
        self.min.x.is_finite()
            && self.min.y.is_finite()
            && self.min.z.is_finite()
            && self.max.x.is_finite()
            && self.max.y.is_finite()
            && self.max.z.is_finite()
    }
}

fn mark_seen(
    marks: &mut HashMap<u32, u32>,
    generation: u32,
    id: u32,
    found: &mut Vec<u32>,
) {
    let mark = marks.entry(id).or_insert(0);
    if *mark != generation {
        *mark = generation;
        found.push(id);
    }
}

fn axis_min(a: f32, b: f32) -> f32 {
    if a.is_nan() || b.is_nan() {
        f32::NAN
    } else {
        a.min(b)
    }
}

fn axis_max(a: f32, b: f32) -> f32 {
    if a.is_nan() || b.is_nan() {
        f32::NAN
    } else {
        a.max(b)
    }
}

impl SpatialHash {
    pub fn new(cell_size: f32) -> Self {
        let cell_size = if cell_size > 0.0 { cell_size } else { 1.0 };
        Self {
            cell_size,
            inverse_cell_size: 1.0 / cell_size,
            cells: HashMap::new(),
            body_cells: HashMap::new(),
            large_bodies: HashMap::new(),
            stats: QueryStats::default(),
            query_generation: Cell::new(0),
            query_marks: RefCell::new(HashMap::new()),
        }
    }

    pub fn cell_size(&self) -> f32 {
        self.cell_size
    }

    pub fn body_count(&self) -> usize {
        self.body_cells.len() + self.large_bodies.len()
    }

    pub fn occupied_cell_count(&self) -> usize {
        self.cells.len()
    }

    /// Maps a world coordinate to its cell coordinate, saturating instead of
    /// overflowing at extreme values.
    fn cell_axis(&self, value: f32) -> i64 {
        if !value.is_finite() {
            return 0;
        }
        let scaled = value as f64 * self.inverse_cell_size as f64;
        if scaled <= i64::MIN as f64 {
            i64::MIN
        } else if scaled >= i64::MAX as f64 {
            i64::MAX
        } else {
            scaled.floor() as i64
        }
    }

    /// Maps a world position to its integer cell coordinate.
    fn cell_of(&self, p: Vec3) -> (i64, i64, i64) {
        (
            self.cell_axis(p.x),
            self.cell_axis(p.y),
            self.cell_axis(p.z),
        )
    }

    /// Inserts or replaces the AABB for `body_id`. Inverted boxes are
    /// normalised and non-finite boxes are ignored.
    pub fn insert(&mut self, body_id: u32, bounds: Aabb) {
        self.remove(body_id);
        if !bounds.is_finite() {
            return;
        }
        let bounds = Aabb::new(bounds.min, bounds.max);
        let min = self.cell_of(bounds.min);
        let max = self.cell_of(bounds.max);

        let span = |a: i64, b: i64| b as i128 - a as i128 + 1;
        // Saturating: spans can each reach 2^64 for extreme AABBs, and the
        // plain i128 product overflows (panic in debug, wrap-to-0 in release
        // which then enumerates i64::MIN..=i64::MAX).
        let cell_count = span(min.0, max.0)
            .saturating_mul(span(min.1, max.1))
            .saturating_mul(span(min.2, max.2));
        if cell_count > MAX_CELLS_PER_BODY {
            self.large_bodies.insert(body_id, bounds);
            return;
        }

        let mut cells = Vec::new();
        for x in min.0..=max.0 {
            for y in min.1..=max.1 {
                for z in min.2..=max.2 {
                    let key = (x, y, z);
                    self.cells.entry(key).or_default().push(body_id);
                    cells.push(key);
                }
            }
        }
        self.body_cells.insert(body_id, cells);
    }

    pub fn remove(&mut self, body_id: u32) {
        if let Some(old) = self.body_cells.remove(&body_id) {
            for c in old {
                if let Some(list) = self.cells.get_mut(&c) {
                    list.retain(|&id| id != body_id);
                    if list.is_empty() {
                        self.cells.remove(&c);
                    }
                }
            }
        }
        self.large_bodies.remove(&body_id);
        self.query_marks.borrow_mut().remove(&body_id);
    }

    pub fn clear(&mut self) {
        self.cells.clear();
        self.body_cells.clear();
        self.large_bodies.clear();
        self.stats = QueryStats::default();
        self.query_marks.borrow_mut().clear();
        self.query_generation.set(0);
    }

    /// Returns every body whose stored AABB is in the queried cell or a
    /// neighbouring cell, deduplicated.
    ///
    /// De-duplication is amortized O(1): a monotonically increasing generation
    /// stamp is recorded per body id, so an id is emitted only on the first
    /// cell that sees it in this query.
    pub fn query(&self, center: Vec3) -> Vec<u32> {
        if !center.x.is_finite() || !center.y.is_finite() || !center.z.is_finite() {
            return Vec::new();
        }

        let mut generation = self.query_generation.get().wrapping_add(1);
        if generation == 0 {
            // Wrapped around: stale marks from the previous cycle would be
            // indistinguishable from fresh ones, so start over.
            self.query_marks.borrow_mut().clear();
            generation = 1;
        }
        self.query_generation.set(generation);

        let c = self.cell_of(center);
        let block_min = (c.0.saturating_sub(1), c.1.saturating_sub(1), c.2.saturating_sub(1));
        let block_max = (c.0.saturating_add(1), c.1.saturating_add(1), c.2.saturating_add(1));

        let mut found: Vec<u32> = Vec::new();
        let mut marks = self.query_marks.borrow_mut();
        for dx in -1..=1 {
            for dy in -1..=1 {
                for dz in -1..=1 {
                    let key = (
                        c.0.saturating_add(dx),
                        c.1.saturating_add(dy),
                        c.2.saturating_add(dz),
                    );
                    if let Some(list) = self.cells.get(&key) {
                        for id in list {
                            mark_seen(&mut marks, generation, *id, &mut found);
                        }
                    }
                }
            }
        }

        // Large bodies are not in the cell map; include those whose extent
        // intersects the same 3x3 cell block.
        for (&id, aabb) in &self.large_bodies {
            let body_min = self.cell_of(aabb.min);
            let body_max = self.cell_of(aabb.max);
            let intersects = body_min.0 <= block_max.0
                && body_max.0 >= block_min.0
                && body_min.1 <= block_max.1
                && body_max.1 >= block_min.1
                && body_min.2 <= block_max.2
                && body_max.2 >= block_min.2;
            if intersects {
                mark_seen(&mut marks, generation, id, &mut found);
            }
        }
        // HashMap order is not stable across instances; callers rely on the
        // query result being reproducible.
        found.sort_unstable();
        found
    }

    /// Enumerates every candidate pair of overlapping bodies, each pair once,
    /// with the smaller id first. Pairs whose AABBs no longer overlap are
    /// filtered here so the caller only sees genuine candidates.
    ///
    /// The returned pairs are sorted, making downstream contact order
    /// deterministic regardless of hash-map iteration order.
    pub fn candidate_pairs(&mut self, aabbs: &HashMap<u32, Aabb>) -> Vec<(u32, u32)> {
        use std::collections::HashSet;

        let mut seen: HashSet<(u32, u32)> = HashSet::new();
        let mut pairs: Vec<(u32, u32)> = Vec::new();
        let mut checked = 0u32;

        for list in self.cells.values() {
            if list.len() < 2 {
                continue;
            }
            for i in 0..list.len() {
                for j in (i + 1)..list.len() {
                    let (a, b) = (list[i], list[j]);
                    if a == b {
                        continue;
                    }
                    let (lo, hi) = if a < b { (a, b) } else { (b, a) };

                    if !seen.insert((lo, hi)) {
                        continue;
                    }
                    checked = checked.saturating_add(1);

                    let overlap = aabbs
                        .get(&lo)
                        .zip(aabbs.get(&hi))
                        .map(|(ba, bb)| ba.overlaps(bb))
                        .unwrap_or(false);
                    if overlap {
                        pairs.push((lo, hi));
                    }
                }
            }
        }

        // Oversized bodies are paired against every body in the caller's
        // `aabbs` map. That map is authoritative for the large-object path:
        // unlike the cell path it may contain ids not inserted into the hash.
        for (&large_id, large) in &self.large_bodies {
            for (&other_id, other) in aabbs {
                if large_id == other_id {
                    continue;
                }
                let (lo, hi) = if large_id < other_id {
                    (large_id, other_id)
                } else {
                    (other_id, large_id)
                };
                if !seen.insert((lo, hi)) {
                    continue;
                }
                checked = checked.saturating_add(1);
                if large.overlaps(other) {
                    pairs.push((lo, hi));
                }
            }
        }

        pairs.sort_unstable();

        self.stats.queries += 1;
        self.stats.candidates_checked = self.stats.candidates_checked.saturating_add(checked);
        self.stats.pairs_found = self.stats.pairs_found.saturating_add(pairs.len() as u32);
        pairs
    }

    pub fn stats(&self) -> QueryStats {
        self.stats
    }
}

impl Default for SpatialHash {
    fn default() -> Self {
        Self::new(10.0)
    }
}

/// Brute-force O(n²) reference implementation, used by tests to prove the
/// spatial hash returns the same pairs.
pub fn brute_force_pairs(aabbs: &HashMap<u32, Aabb>) -> Vec<(u32, u32)> {
    let mut ids: Vec<u32> = aabbs.keys().copied().collect();
    ids.sort_unstable();

    let mut pairs = Vec::new();
    for i in 0..ids.len() {
        for j in (i + 1)..ids.len() {
            let a = ids[i];
            let b = ids[j];
            if aabbs[&a].overlaps(&aabbs[&b]) {
                pairs.push((a, b));
            }
        }
    }
    pairs
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn query_dedups_a_body_spanning_many_cells() {
        let mut hash = SpatialHash::new(10.0);
        hash.insert(7, Aabb::new(Vec3::splat(-15.0), Vec3::splat(15.0)));

        let found = hash.query(Vec3::ZERO);
        assert_eq!(found.iter().filter(|&&id| id == 7).count(), 1);

        // Generation stamps must keep working across repeated queries.
        assert_eq!(hash.query(Vec3::ZERO), found);
        hash.insert(9, Aabb::new(Vec3::ZERO, Vec3::ONE));
        let mut ids = hash.query(Vec3::ZERO);
        ids.sort_unstable();
        assert_eq!(ids, vec![7, 9]);
    }

    #[test]
    fn query_after_remove_and_clear() {
        let mut hash = SpatialHash::new(10.0);
        hash.insert(3, Aabb::new(Vec3::ZERO, Vec3::ONE));
        assert!(hash.query(Vec3::ZERO).contains(&3));
        hash.remove(3);
        assert!(!hash.query(Vec3::ZERO).contains(&3));
        assert!(!hash.query_marks.borrow().contains_key(&3), "mark should be freed");

        hash.insert(4, Aabb::new(Vec3::ZERO, Vec3::ONE));
        hash.clear();
        assert!(hash.query(Vec3::ZERO).is_empty());
    }

    #[test]
    fn huge_coordinates_do_not_overflow() {
        let mut hash = SpatialHash::new(1.0);
        let mut aabbs = HashMap::new();
        for (id, x) in [(1u32, 1.0e11f32), (2, -1.0e12), (3, 3.0e9)] {
            let aabb = Aabb::new(Vec3::new(x, 0.0, 0.0), Vec3::new(x + 1.0, 1.0, 1.0));
            hash.insert(id, aabb);
            aabbs.insert(id, aabb);
            assert!(hash.query(Vec3::new(x, 0.0, 0.0)).contains(&id));
        }
        // No panics, no bogus pairs.
        assert!(hash.candidate_pairs(&aabbs).is_empty());

        // Extreme f32 coordinate saturates the cell index but query must not
        // overflow when adding neighbours.
        hash.insert(4, Aabb::new(Vec3::splat(f32::MAX), Vec3::splat(f32::MAX)));
        let _ = hash.query(Vec3::new(f32::MAX, 0.0, 0.0));
    }

    #[test]
    fn huge_aabb_uses_large_object_path() {
        let mut hash = SpatialHash::new(1.0);
        let huge = Aabb::new(Vec3::splat(-1.0e9), Vec3::splat(1.0e9));
        hash.insert(1, huge);
        assert!(
            hash.occupied_cell_count() < 10,
            "huge AABB must not enumerate its cells"
        );
        assert!(hash.query(Vec3::ZERO).contains(&1));

        let mut aabbs = HashMap::new();
        aabbs.insert(1, huge);
        aabbs.insert(2, Aabb::new(Vec3::ZERO, Vec3::ONE));
        aabbs.insert(3, Aabb::new(Vec3::splat(2.0e9), Vec3::splat(2.0e9 + 1.0)));
        assert_eq!(hash.candidate_pairs(&aabbs), vec![(1, 2)]);
    }

    #[test]
    fn inverted_and_non_finite_aabbs() {
        let mut hash = SpatialHash::new(10.0);
        let inverted = Aabb::from_center_half(Vec3::ZERO, Vec3::splat(-2.0));
        assert!(inverted.min.x <= inverted.max.x);
        hash.insert(1, inverted);
        assert!(hash.query(Vec3::ZERO).contains(&1));

        hash.insert(
            2,
            Aabb {
                min: Vec3::new(f32::NAN, 0.0, 0.0),
                max: Vec3::ONE,
            },
        );
        assert!(!hash.query(Vec3::ZERO).contains(&2));
        assert_eq!(hash.body_count(), 1);
    }

    #[test]
    fn candidates_checked_counts_unique_pairs() {
        let mut hash = SpatialHash::new(10.0);
        let bounds = Aabb::new(Vec3::splat(-1.0), Vec3::splat(1.0));
        hash.insert(1, bounds);
        hash.insert(2, bounds);

        let mut aabbs = HashMap::new();
        aabbs.insert(1, bounds);
        aabbs.insert(2, bounds);
        let pairs = hash.candidate_pairs(&aabbs);

        assert_eq!(pairs, vec![(1, 2)]);
        assert_eq!(hash.stats().pairs_found, 1);
        assert_eq!(hash.stats().candidates_checked, 1);
    }

    /// V2-07: all-axis spans reach 2^64 each; the i128 product must saturate,
    /// not overflow (debug panic / release wrap into a full-range loop).
    #[test]
    fn saturating_span_uses_large_path() {
        let mut hash = SpatialHash::new(1.0);
        hash.insert(1, Aabb::new(Vec3::splat(-1.0e30), Vec3::splat(1.0e30)));
        assert_eq!(hash.body_count(), 1);
        assert_eq!(hash.occupied_cell_count(), 0);
        assert!(hash.query(Vec3::ZERO).contains(&1));

        let mut aabbs = HashMap::new();
        aabbs.insert(1, Aabb::new(Vec3::splat(-1.0e30), Vec3::splat(1.0e30)));
        aabbs.insert(2, Aabb::new(Vec3::ZERO, Vec3::ONE));
        hash.insert(2, aabbs[&2]);
        assert_eq!(hash.candidate_pairs(&aabbs), vec![(1, 2)]);
    }

    /// V2-20: `query` used to return large bodies in HashMap iteration order.
    #[test]
    fn query_order_is_deterministic_for_large_bodies() {
        let large = Aabb::new(Vec3::splat(-1.0e9), Vec3::splat(1.0e9));
        let ids = [10u32, 20, 30, 40, 50];
        let mut results = Vec::new();
        for order in [
            [10u32, 20, 30, 40, 50],
            [50, 10, 40, 20, 30],
            [30, 40, 50, 10, 20],
        ] {
            let mut hash = SpatialHash::new(1.0);
            for id in order {
                hash.insert(id, large);
            }
            results.push(hash.query(Vec3::ZERO));
        }
        for r in &results {
            assert_eq!(r, &results[0]);
        }
        assert_eq!(results[0], ids);
    }

    /// V2-21: a NaN endpoint must not collapse into a finite phantom box.
    #[test]
    fn aabb_new_propagates_nan() {
        let phantom = Aabb::new(Vec3::new(f32::NAN, 0.0, 0.0), Vec3::ONE);
        assert!(phantom.min.x.is_nan());
        assert!(phantom.max.x.is_nan());

        let mut hash = SpatialHash::new(1.0);
        hash.insert(9, phantom);
        assert_eq!(hash.body_count(), 0);
        assert!(!hash.query(Vec3::new(1.0, 0.0, 0.0)).contains(&9));
    }

    /// V2-21: a body with a non-finite position must never reach the hash as a
    /// phantom finite box. `RigidBody::get_aabb` propagates the NaN/infinity,
    /// `Aabb::new` keeps it, and `insert` rejects the box.
    #[test]
    fn non_finite_body_position_is_rejected_not_phantom() {
        use crate::body::{BodyType, RigidBody};
        use crate::collider::ColliderShape;

        let mut body = RigidBody::new(9, BodyType::Dynamic);
        body.collider_shape = Some(ColliderShape::Sphere(1.0));
        for position in [
            Vec3::new(f32::NAN, 0.0, 0.0),
            Vec3::new(0.0, f32::NAN, 0.0),
            Vec3::new(0.0, 0.0, f32::INFINITY),
            Vec3::splat(f32::NEG_INFINITY),
        ] {
            body.position = position;
            let (min, max) = body.get_aabb().expect("collider bodies have bounds");
            let aabb = Aabb::new(min, max);
            assert!(
                !aabb.is_finite(),
                "phantom finite box for position {position:?}: {aabb:?}"
            );

            let mut hash = SpatialHash::new(1.0);
            hash.insert(9, aabb);
            assert_eq!(hash.body_count(), 0, "position {position:?} was inserted");
            assert!(
                !hash.query(Vec3::ZERO).contains(&9),
                "position {position:?} was queryable"
            );
        }
    }

    /// V2-21: the large-object path deliberately treats the caller's map as
    /// authoritative (documented contract), unlike the cell path.
    #[test]
    fn large_path_uses_caller_map() {
        let mut hash = SpatialHash::new(1.0);
        let huge = Aabb::new(Vec3::splat(-1.0e9), Vec3::splat(1.0e9));
        hash.insert(1, huge);

        let mut aabbs = HashMap::new();
        aabbs.insert(1, huge);
        aabbs.insert(4, Aabb::new(Vec3::ZERO, Vec3::ONE));
        assert_eq!(hash.candidate_pairs(&aabbs), vec![(1, 4)]);
    }
}
