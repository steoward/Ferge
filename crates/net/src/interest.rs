//! Interest management: which entities are relevant to a player.

use ow_math::Vec3;

use crate::snapshot::Snapshot;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct InterestConfig {
    /// Entities farther than this from the listener are not replicated.
    pub radius: f32,
    /// Hard cap, keeping the nearest entities.
    pub max_entities: usize,
}

impl Default for InterestConfig {
    fn default() -> Self {
        Self {
            radius: 150.0,
            max_entities: 64,
        }
    }
}

/// Returns a snapshot containing only entities inside the interest area,
/// nearest first when the cap is reached.
///
/// A negative or NaN radius is clamped to zero (it can only keep an entity
/// exactly at `center`); an infinite radius keeps everything. Distances are
/// compared in `f64` so that squaring cannot overflow to infinity at large
/// world coordinates and admit entities outside the radius.
pub fn filter_snapshot(snapshot: &Snapshot, center: Vec3, config: &InterestConfig) -> Snapshot {
    let radius = f64::from(config.radius.max(0.0));
    let radius_sq = radius * radius;
    let (cx, cy, cz) = (
        f64::from(center.x),
        f64::from(center.y),
        f64::from(center.z),
    );
    let mut candidates: Vec<(f64, u32)> = snapshot
        .entities
        .iter()
        .filter_map(|(&id, state)| {
            let dx = f64::from(state.position.x) - cx;
            let dy = f64::from(state.position.y) - cy;
            let dz = f64::from(state.position.z) - cz;
            let distance = dx * dx + dy * dy + dz * dz;
            (distance <= radius_sq).then_some((distance, id))
        })
        .collect();

    candidates.sort_by(|a, b| a.0.total_cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
    // `max_entities` is a hard cap: zero means replicate nothing.
    candidates.truncate(config.max_entities);

    let mut out = Snapshot::new(snapshot.tick);
    for (_, id) in candidates {
        if let Some(state) = snapshot.entities.get(&id) {
            out.entities.insert(id, *state);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::EntityState;

    fn at(x: f32) -> EntityState {
        EntityState {
            position: Vec3::new(x, 0.0, 0.0),
            ..EntityState::default()
        }
    }

    #[test]
    fn keeps_only_entities_inside_the_radius() {
        let snapshot = Snapshot::from_entities(1, [(1, at(5.0)), (2, at(50.0)), (3, at(500.0))]);
        let filtered = filter_snapshot(
            &snapshot,
            Vec3::ZERO,
            &InterestConfig {
                radius: 100.0,
                max_entities: 64,
            },
        );
        assert_eq!(filtered.len(), 2);
        assert!(filtered.get(1).is_some());
        assert!(filtered.get(2).is_some());
        assert!(filtered.get(3).is_none());
        assert_eq!(filtered.tick, 1);
    }

    #[test]
    fn cap_keeps_the_nearest_entities() {
        let snapshot = Snapshot::from_entities(7, (0..10).map(|i| (i, at(i as f32 * 10.0))));
        let filtered = filter_snapshot(
            &snapshot,
            Vec3::ZERO,
            &InterestConfig {
                radius: 1000.0,
                max_entities: 3,
            },
        );
        assert_eq!(filtered.len(), 3);
        let ids: Vec<u32> = filtered.entities.keys().copied().collect();
        assert_eq!(ids, vec![0, 1, 2]);
    }

    #[test]
    fn empty_area_yields_an_empty_snapshot() {
        let snapshot = Snapshot::from_entities(3, [(1, at(100.0))]);
        let filtered = filter_snapshot(
            &snapshot,
            Vec3::ZERO,
            &InterestConfig {
                radius: 10.0,
                max_entities: 8,
            },
        );
        assert!(filtered.is_empty());
        assert_eq!(filtered.tick, 3);
    }

    #[test]
    fn zero_cap_keeps_no_entities() {
        let snapshot = Snapshot::from_entities(1, [(1, at(0.0)), (2, at(1.0))]);
        let filtered = filter_snapshot(
            &snapshot,
            Vec3::ZERO,
            &InterestConfig {
                radius: 100.0,
                max_entities: 0,
            },
        );
        assert!(
            filtered.is_empty(),
            "max_entities is a hard cap, so zero must replicate nothing"
        );
        assert_eq!(filtered.tick, 1);
    }

    #[test]
    fn large_coordinates_do_not_overflow_the_radius() {
        // Squaring these positions in f32 overflows to infinity, which would
        // admit the entity beyond the radius as well.
        let snapshot = Snapshot::from_entities(1, [(1, at(1.0e20)), (2, at(2.0e20))]);
        let filtered = filter_snapshot(
            &snapshot,
            Vec3::ZERO,
            &InterestConfig {
                radius: 1.0e20,
                max_entities: 64,
            },
        );
        assert!(filtered.get(1).is_some(), "exactly at the radius is inside");
        assert!(filtered.get(2).is_none(), "beyond the radius must stay out");
    }
}
