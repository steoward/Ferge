//! Packet planning: bring one client from its acknowledged snapshot to the
//! current interest-filtered world, split across bounded packets.

use ow_math::Vec3;

use crate::interest::{filter_snapshot, InterestConfig};
use crate::snapshot::{Delta, EntityDelta, Snapshot};
use crate::state::EntityState;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ReplicationConfig {
    pub interest: InterestConfig,
    /// Maximum entity changes (added + updated) per packet.
    pub max_entities_per_packet: usize,
}

impl Default for ReplicationConfig {
    fn default() -> Self {
        Self {
            interest: InterestConfig::default(),
            max_entities_per_packet: 32,
        }
    }
}

/// Packets plus their accounting.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct PacketPlan {
    /// Ordered packets; applying them in sequence to the client's known
    /// snapshot reconstructs the interest-filtered target.
    pub packets: Vec<Delta>,
    pub entities_sent: usize,
    pub bytes: usize,
    pub removed: usize,
}

impl PacketPlan {
    pub fn is_empty(&self) -> bool {
        self.packets.is_empty()
    }
}

enum Change {
    Add(u32, EntityState),
    Update(EntityDelta),
}

/// Builds the packets for one client. `known` is the client's acknowledged
/// state; `current` is the server world at the new tick.
pub fn plan_packets(
    known: &Snapshot,
    current: &Snapshot,
    center: Vec3,
    config: &ReplicationConfig,
) -> PacketPlan {
    let target = filter_snapshot(current, center, &config.interest);
    let full = target.delta_from(known);
    if full.is_empty() {
        return PacketPlan::default();
    }

    let mut changes: Vec<(f64, u32, Change)> =
        Vec::with_capacity(full.added.len() + full.updated.len());
    for (id, state) in &full.added {
        changes.push((
            distance_key(&target, *id, center),
            *id,
            Change::Add(*id, *state),
        ));
    }
    for change in &full.updated {
        changes.push((
            distance_key(&target, change.id, center),
            change.id,
            Change::Update(*change),
        ));
    }
    // Nearest first, then stable by entity id.
    changes.sort_by(|a, b| a.0.total_cmp(&b.0).then_with(|| a.1.cmp(&b.1)));

    // Clamp both ends: at least one change per packet, and never more than the
    // decoder's per-section cap.
    let max = config
        .max_entities_per_packet
        .clamp(1, crate::snapshot::MAX_DELTA_ENTRIES);
    let mut packets = Vec::new();
    let mut index = 0usize;
    let mut removed_index = 0usize;
    loop {
        let end = (index + max).min(changes.len());
        let mut delta = Delta {
            tick: target.tick,
            baseline_tick: known.tick,
            ..Delta::default()
        };
        for (_, _, change) in &changes[index..end] {
            match change {
                Change::Add(id, state) => delta.added.push((*id, *state)),
                Change::Update(change) => delta.updated.push(*change),
            }
        }
        // Removals ride along in deterministic chunks so no section can
        // exceed what the decoder accepts.
        let removed_end =
            (removed_index + crate::snapshot::MAX_DELTA_ENTRIES).min(full.removed.len());
        delta
            .removed
            .extend_from_slice(&full.removed[removed_index..removed_end]);
        removed_index = removed_end;
        index = end;
        if !delta.is_empty() {
            packets.push(delta);
        }
        if index >= changes.len() && removed_index >= full.removed.len() {
            break;
        }
    }

    let bytes = packets
        .iter()
        .map(|p| {
            let encoded = p.to_bytes();
            debug_assert!(
                encoded.is_ok(),
                "the planner must only emit encodable deltas"
            );
            encoded.map_or(0, |bytes| bytes.len())
        })
        .sum();
    PacketPlan {
        entities_sent: full.added.len() + full.updated.len(),
        bytes,
        removed: full.removed.len(),
        packets,
    }
}

/// Squared distance in `f64`: `f32` squaring overflows to infinity at large
/// world coordinates and would collapse the nearest-first order.
fn distance_key(target: &Snapshot, id: u32, center: Vec3) -> f64 {
    target
        .get(id)
        .map(|state| {
            let dx = f64::from(state.position.x) - f64::from(center.x);
            let dy = f64::from(state.position.y) - f64::from(center.y);
            let dz = f64::from(state.position.z) - f64::from(center.z);
            dx * dx + dy * dy + dz * dz
        })
        .unwrap_or(f64::INFINITY)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::{EntityKind, FIELD_HEALTH};

    fn entity(x: f32, health: u16) -> EntityState {
        EntityState {
            kind: EntityKind::Ped,
            position: Vec3::new(x, 0.0, 0.0),
            health,
            ..EntityState::default()
        }
    }

    fn config(max: usize) -> ReplicationConfig {
        ReplicationConfig {
            interest: InterestConfig {
                radius: 100.0,
                max_entities: 64,
            },
            max_entities_per_packet: max,
        }
    }

    #[test]
    fn no_changes_produce_no_packets() {
        let known = Snapshot::from_entities(1, [(1, entity(1.0, 100))]);
        let current = Snapshot::from_entities(2, [(1, entity(1.0, 100))]);
        let plan = plan_packets(&known, &current, Vec3::ZERO, &config(8));
        assert!(plan.is_empty());
        assert_eq!(plan.entities_sent, 0);
    }

    #[test]
    fn large_changes_are_split_and_reassemble_the_target() {
        let known = Snapshot::new(1);
        let current = Snapshot::from_entities(2, (0..25).map(|i| (i, entity(i as f32, 100))));
        let plan = plan_packets(&known, &current, Vec3::ZERO, &config(10));

        assert_eq!(plan.packets.len(), 3);
        assert_eq!(plan.entities_sent, 25);
        assert!(plan
            .packets
            .iter()
            .all(|p| p.added.len() + p.updated.len() <= 10));
        assert!(plan.bytes > 0);

        let mut client = known;
        for packet in &plan.packets {
            client.apply_delta(packet).unwrap();
        }
        assert_eq!(client.len(), 25);
        assert_eq!(client.tick, 2);
    }

    #[test]
    fn entities_leaving_interest_are_removed() {
        let known = Snapshot::from_entities(1, [(1, entity(1.0, 100)), (2, entity(500.0, 100))]);
        let current = Snapshot::from_entities(2, [(1, entity(1.0, 100))]);
        let plan = plan_packets(&known, &current, Vec3::ZERO, &config(32));
        assert_eq!(plan.removed, 1);
        assert_eq!(plan.packets.len(), 1);
        assert_eq!(plan.packets[0].removed, vec![2]);
    }

    #[test]
    fn updates_reconstruct_changed_fields() {
        let known = Snapshot::from_entities(1, [(1, entity(1.0, 100))]);
        let current = Snapshot::from_entities(2, [(1, entity(2.0, 42))]);
        let plan = plan_packets(&known, &current, Vec3::ZERO, &config(8));
        assert_eq!(plan.packets.len(), 1);
        assert_eq!(plan.packets[0].updated.len(), 1);
        assert!(plan.packets[0].updated[0].mask & FIELD_HEALTH != 0);

        let mut client = known;
        client.apply_delta(&plan.packets[0]).unwrap();
        assert_eq!(client.get(1).unwrap().health, 42);
    }

    #[test]
    fn nearest_entities_are_sent_first() {
        let known = Snapshot::new(1);
        let current = Snapshot::from_entities(
            2,
            [
                (1, entity(90.0, 100)),
                (2, entity(5.0, 100)),
                (3, entity(40.0, 100)),
            ],
        );
        let plan = plan_packets(&known, &current, Vec3::ZERO, &config(1));
        assert_eq!(plan.packets.len(), 3);
        assert_eq!(plan.packets[0].added[0].0, 2);
        assert_eq!(plan.packets[1].added[0].0, 3);
        assert_eq!(plan.packets[2].added[0].0, 1);
    }

    #[test]
    fn nearest_order_survives_large_coordinates() {
        // f32 squaring overflows here, tying both entities at infinity and
        // falling back to id order instead of distance order.
        let known = Snapshot::new(1);
        let current =
            Snapshot::from_entities(2, [(1, entity(2.0e20, 100)), (2, entity(1.0e20, 100))]);
        let config = ReplicationConfig {
            interest: InterestConfig {
                radius: 1.0e21,
                max_entities: 64,
            },
            max_entities_per_packet: 1,
        };
        let plan = plan_packets(&known, &current, Vec3::ZERO, &config);
        assert_eq!(plan.packets.len(), 2);
        assert_eq!(plan.packets[0].added[0].0, 2, "nearest entity goes first");
        assert_eq!(plan.packets[1].added[0].0, 1);
    }

    #[test]
    fn packets_are_wire_roundtrippable() {
        let known = Snapshot::new(1);
        let current = Snapshot::from_entities(2, (0..5).map(|i| (i, entity(i as f32, 90))));
        let plan = plan_packets(&known, &current, Vec3::ZERO, &config(2));
        let mut client = known;
        for packet in &plan.packets {
            let decoded = Delta::from_bytes(&packet.to_bytes().unwrap()).unwrap();
            client.apply_delta(&decoded).unwrap();
        }
        assert_eq!(client.len(), 5);
    }

    #[test]
    fn huge_removals_are_split_under_the_decoder_cap() {
        use crate::snapshot::MAX_DELTA_ENTRIES;

        let known = Snapshot::from_entities(
            1,
            (0..MAX_DELTA_ENTRIES as u32 + 1).map(|id| (id, entity(id as f32, 100))),
        );
        let current = Snapshot::new(2);
        let plan = plan_packets(&known, &current, Vec3::ZERO, &config(usize::MAX));

        assert!(plan.packets.len() >= 2, "removals must be split");
        assert_eq!(plan.removed, MAX_DELTA_ENTRIES + 1);
        assert!(plan
            .packets
            .iter()
            .all(|packet| packet.removed.len() <= MAX_DELTA_ENTRIES));
        for packet in &plan.packets {
            assert!(
                packet.to_bytes().is_ok(),
                "the planner must only emit encodable packets"
            );
        }

        let mut client = known;
        for packet in &plan.packets {
            client.apply_delta(packet).unwrap();
        }
        assert!(client.is_empty());
        assert_eq!(client.tick, 2);
    }
}
