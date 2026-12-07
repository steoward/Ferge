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
pub fn filter_snapshot(snapshot: &Snapshot, center: Vec3, config: &InterestConfig) -> Snapshot {
    let radius = config.radius.max(0.0);
    let radius_sq = radius * radius;
    let mut candidates: Vec<(f32, u32)> = snapshot
        .entities
        .iter()
        .filter_map(|(&id, state)| {
            let distance = (state.position - center).length_squared();
            (distance <= radius_sq).then_some((distance, id))
        })
        .collect();

    candidates.sort_by(|a, b| {
        a.0.partial_cmp(&b.0)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a.1.cmp(&b.1))
    });
    candidates.truncate(config.max_entities.max(1));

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
            &InterestConfig { radius: 100.0, max_entities: 64 },
        );
        assert_eq!(filtered.len(), 2);
        assert!(filtered.get(1).is_some());
        assert!(filtered.get(2).is_some());
        assert!(filtered.get(3).is_none());
        assert_eq!(filtered.tick, 1);
    }

    #[test]
    fn cap_keeps_the_nearest_entities() {
        let snapshot = Snapshot::from_entities(
            7,
            (0..10).map(|i| (i, at(i as f32 * 10.0))),
        );
        let filtered = filter_snapshot(
            &snapshot,
            Vec3::ZERO,
            &InterestConfig { radius: 1000.0, max_entities: 3 },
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
            &InterestConfig { radius: 10.0, max_entities: 8 },
        );
        assert!(filtered.is_empty());
        assert_eq!(filtered.tick, 3);
    }
}
