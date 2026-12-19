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
    use crate::state::{
        dequantize_heading, EntityFlags, EntityKind, FIELD_HEALTH, POSITION_SCALE, VELOCITY_SCALE,
    };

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

    // --- Deterministic model check -----------------------------------------
    //
    // The planner is checked against an independently written reference: a
    // simple greedy packer over the same documented caps (the per-packet
    // change cap `max_entities_per_packet`, clamped to at least one change and
    // at most the decoder's per-section cap, and the per-section cap for
    // removals). Scenarios are generated from a fixed seed, so every run
    // exercises the same inputs and a failure is reproducible.
    //
    // Byte-side limits: the planner has no separate byte budget; the wire's
    // per-section entry cap is the byte/allocation cap, so the model requires
    // every emitted packet to encode and decode. The only documented overflow
    // of the count cap is the single-change minimum when the cap is zero.

    /// SplitMix64: deterministic scenarios without a dependency.
    struct Rng(u64);

    impl Rng {
        fn new(seed: u64) -> Self {
            Self(seed)
        }

        fn next_u64(&mut self) -> u64 {
            self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
            let mut z = self.0;
            z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
            z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
            z ^ (z >> 31)
        }

        fn below(&mut self, bound: u64) -> u64 {
            self.next_u64() % bound.max(1)
        }

        fn chance(&mut self, percent: u64) -> bool {
            self.below(100) < percent
        }
    }

    const MODEL_RADII: [f32; 7] = [0.0, 1.0, 10.0, 100.0, 1000.0, 1.0e9, f32::INFINITY];
    const MODEL_INTEREST_CAPS: [usize; 7] = [0, 1, 3, 10, 64, 200, usize::MAX];
    const MODEL_PACKET_CAPS: [usize; 12] = [
        0,
        1,
        2,
        3,
        4,
        7,
        16,
        32,
        64,
        crate::snapshot::MAX_DELTA_ENTRIES - 1,
        crate::snapshot::MAX_DELTA_ENTRIES,
        usize::MAX,
    ];

    #[derive(Debug, Default)]
    struct ModelStats {
        scenarios: usize,
        packets: usize,
        added: usize,
        updated: usize,
        removed: usize,
        empty_plans: usize,
    }

    /// The ids carried by one packet, per wire section. The wire order is
    /// `added -> updated -> removed`, so a packet's interleaved send order is
    /// not visible across sections; each section keeps the documented order.
    #[derive(Debug, PartialEq, Eq)]
    struct PacketShape {
        added: Vec<u32>,
        updated: Vec<u32>,
        removed: Vec<u32>,
    }

    /// A state exactly on the wire's quantization grid, so applying its delta
    /// in memory and applying the byte round trip give the same snapshot.
    fn grid_state(rng: &mut Rng) -> EntityState {
        let kind = match rng.below(4) {
            0 => EntityKind::Player,
            1 => EntityKind::Ped,
            2 => EntityKind::Vehicle,
            _ => EntityKind::Object,
        };
        let model = if rng.chance(10) {
            u32::MAX
        } else {
            rng.below(1_000) as u32
        };
        let position = if rng.chance(5) {
            // Huge payload: the extreme representable position.
            Vec3::new(
                i32::MAX as f32 / POSITION_SCALE,
                i32::MIN as f32 / POSITION_SCALE,
                0.0,
            )
        } else {
            let component =
                |rng: &mut Rng| (rng.below(2_001) as i32 - 1_000) as f32 / POSITION_SCALE;
            Vec3::new(component(rng), component(rng), component(rng))
        };
        let velocity = if rng.chance(5) {
            Vec3::new(
                i16::MAX as f32 / VELOCITY_SCALE,
                i16::MIN as f32 / VELOCITY_SCALE,
                0.0,
            )
        } else {
            let component = |rng: &mut Rng| rng.below(65_536) as u16 as i16 as f32 / VELOCITY_SCALE;
            Vec3::new(component(rng), component(rng), component(rng))
        };
        EntityState {
            kind,
            model,
            position,
            velocity,
            heading: dequantize_heading(rng.below(65_536) as u16),
            health: rng.below(65_536) as u16,
            flags: EntityFlags(rng.below(65_536) as u16),
        }
    }

    /// Injects non-finite quantised values, which the existing policy encodes
    /// as the zero code.
    fn corrupt(state: &mut EntityState, rng: &mut Rng) {
        for _ in 0..=rng.below(2) {
            let bad = match rng.below(3) {
                0 => f32::NAN,
                1 => f32::INFINITY,
                _ => f32::NEG_INFINITY,
            };
            match rng.below(3) {
                0 => state.position = Vec3::new(bad, state.position.y, state.position.z),
                1 => state.velocity = Vec3::splat(bad),
                _ => state.heading = bad,
            }
        }
    }

    fn random_snapshot(rng: &mut Rng, tick: u32, count: usize, hostile: bool) -> Snapshot {
        let mut entities: Vec<(u32, EntityState)> = Vec::with_capacity(count);
        for _ in 0..count {
            // Duplicate ids are legal input; `from_entities` keeps the last.
            let id = if !entities.is_empty() && rng.chance(5) {
                entities[rng.below(entities.len() as u64) as usize].0
            } else {
                rng.below(400) as u32
            };
            let mut state = grid_state(rng);
            if hostile && rng.chance(25) {
                corrupt(&mut state, rng);
            }
            entities.push((id, state));
        }
        Snapshot::from_entities(tick, entities)
    }

    /// A known/current pair with adds, updates, removals and unchanged ids.
    fn scenario_pair(rng: &mut Rng, count: usize, hostile: bool) -> (Snapshot, Snapshot) {
        let known_tick = rng.below(1_000) as u32;
        let hostile_known = hostile && rng.chance(50);
        let known = random_snapshot(rng, known_tick, count, hostile_known);
        let mut current = known.clone();
        current.tick = known_tick.wrapping_add(1 + rng.below(5) as u32);
        let ids: Vec<u32> = current.entities.keys().copied().collect();
        for id in ids {
            match rng.below(5) {
                0 => {
                    current.remove(id);
                }
                1 | 2 => {
                    let mut state = grid_state(rng);
                    if hostile && rng.chance(25) {
                        corrupt(&mut state, rng);
                    }
                    current.insert(id, state);
                }
                _ => {}
            }
        }
        for _ in 0..rng.below(count as u64 + 1) {
            let id = rng.below(400) as u32;
            let mut state = grid_state(rng);
            if hostile && rng.chance(25) {
                corrupt(&mut state, rng);
            }
            current.insert(id, state);
        }
        (known, current)
    }

    /// The wire representation of a state: encode then decode. Non-finite and
    /// off-grid values collapse to what a client can actually receive.
    fn canonical_state(state: &EntityState) -> EntityState {
        let mut w = crate::serialize::Writer::new();
        state.encode(&mut w);
        let mut r = crate::serialize::Reader::new(w.as_slice());
        EntityState::decode(&mut r).expect("an encoded state must decode")
    }

    fn canonical_snapshot(snapshot: &Snapshot) -> Snapshot {
        Snapshot {
            tick: snapshot.tick,
            entities: snapshot
                .entities
                .iter()
                .map(|(&id, state)| (id, canonical_state(state)))
                .collect(),
        }
    }

    fn reference_distance(target: &Snapshot, id: u32, center: Vec3) -> f64 {
        match target.get(id) {
            Some(state) => {
                let dx = f64::from(state.position.x) - f64::from(center.x);
                let dy = f64::from(state.position.y) - f64::from(center.y);
                let dz = f64::from(state.position.z) - f64::from(center.z);
                dx * dx + dy * dy + dz * dz
            }
            None => f64::INFINITY,
        }
    }

    /// The documented send order: nearest first, then by entity id. `true`
    /// marks an addition, `false` an update.
    fn reference_change_order(target: &Snapshot, full: &Delta, center: Vec3) -> Vec<(u32, bool)> {
        let mut changes: Vec<(f64, u32, bool)> = full
            .added
            .iter()
            .map(|(id, _)| (reference_distance(target, *id, center), *id, true))
            .chain(full.updated.iter().map(|change| {
                (
                    reference_distance(target, change.id, center),
                    change.id,
                    false,
                )
            }))
            .collect();
        changes.sort_by(|a, b| a.0.total_cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
        changes
            .into_iter()
            .map(|(_, id, added)| (id, added))
            .collect()
    }

    /// Greedy reference splitter: one change chunk per packet, one removal
    /// chunk per packet, sections independent. A chunk is written to the wire
    /// as its additions followed by its updates.
    fn reference_split(
        changes: &[(u32, bool)],
        removed: &[u32],
        change_cap: usize,
    ) -> Vec<PacketShape> {
        let mut shapes = Vec::new();
        let mut change_start = 0;
        let mut removed_start = 0;
        loop {
            let change_end = (change_start + change_cap).min(changes.len());
            let removed_end =
                (removed_start + crate::snapshot::MAX_DELTA_ENTRIES).min(removed.len());
            if change_end > change_start || removed_end > removed_start {
                let chunk = &changes[change_start..change_end];
                shapes.push(PacketShape {
                    added: chunk
                        .iter()
                        .filter(|(_, added)| *added)
                        .map(|(id, _)| *id)
                        .collect(),
                    updated: chunk
                        .iter()
                        .filter(|(_, added)| !*added)
                        .map(|(id, _)| *id)
                        .collect(),
                    removed: removed[removed_start..removed_end].to_vec(),
                });
            }
            change_start = change_end;
            removed_start = removed_end;
            if change_start >= changes.len() && removed_start >= removed.len() {
                break;
            }
        }
        shapes
    }

    /// The encoded packets: hostile states contain NaN, which is not equal to
    /// itself, so determinism is compared on the wire form.
    fn wire_packets(plan: &PacketPlan) -> Vec<Vec<u8>> {
        plan.packets
            .iter()
            .map(|packet| {
                packet
                    .to_bytes()
                    .expect("the planner must only emit encodable packets")
            })
            .collect()
    }

    fn check_plan(
        label: &str,
        known: &Snapshot,
        current: &Snapshot,
        center: Vec3,
        config: &ReplicationConfig,
        stats: &mut ModelStats,
    ) {
        let target = filter_snapshot(current, center, &config.interest);
        let full = target.delta_from(known);
        let plan = plan_packets(known, current, center, config);
        let again = plan_packets(known, current, center, config);
        let encoded_packets = wire_packets(&plan);
        assert_eq!(
            encoded_packets,
            wire_packets(&again),
            "{label}: planning must be deterministic"
        );
        assert_eq!(
            (plan.entities_sent, plan.bytes, plan.removed),
            (again.entities_sent, again.bytes, again.removed),
            "{label}: accounting must be deterministic"
        );
        stats.scenarios += 1;

        if full.is_empty() {
            // No entity changes: the planner sends nothing (a tick-only
            // advance is intentionally not replicated, `Delta::is_empty`
            // ignores the tick).
            assert!(
                plan.is_empty(),
                "{label}: no changes must produce no packets"
            );
            assert_eq!(plan.entities_sent, 0);
            assert_eq!(plan.bytes, 0);
            assert_eq!(plan.removed, 0);
            stats.empty_plans += 1;
            return;
        }

        let effective_cap = config
            .max_entities_per_packet
            .clamp(1, crate::snapshot::MAX_DELTA_ENTRIES);
        let expected_changes = reference_change_order(&target, &full, center);
        let expected_shapes = reference_split(&expected_changes, &full.removed, effective_cap);

        // The reference order is a permutation of the delta's changes.
        let mut sorted_expected: Vec<u32> = expected_changes.iter().map(|(id, _)| *id).collect();
        sorted_expected.sort_unstable();
        let mut sorted_full: Vec<u32> = full
            .added
            .iter()
            .map(|(id, _)| *id)
            .chain(full.updated.iter().map(|change| change.id))
            .collect();
        sorted_full.sort_unstable();
        assert_eq!(
            sorted_expected, sorted_full,
            "{label}: the reference order must be a permutation of the delta"
        );
        let mut sorted_removed = full.removed.clone();
        sorted_removed.sort_unstable();
        assert!(
            expected_changes
                .iter()
                .all(|(id, _)| sorted_removed.binary_search(id).is_err()),
            "{label}: a removal must not also be a change"
        );

        let mut shapes = Vec::with_capacity(plan.packets.len());
        let mut bytes = 0;
        for (index, packet) in plan.packets.iter().enumerate() {
            let changes = packet.added.len() + packet.updated.len();
            assert!(
                changes <= effective_cap,
                "{label}: packet {index} carries {changes} changes over the cap {effective_cap}"
            );
            assert!(
                packet.added.len() <= crate::snapshot::MAX_DELTA_ENTRIES
                    && packet.updated.len() <= crate::snapshot::MAX_DELTA_ENTRIES
                    && packet.removed.len() <= crate::snapshot::MAX_DELTA_ENTRIES,
                "{label}: packet {index} exceeds a decoder section cap"
            );
            assert!(
                !packet.is_empty(),
                "{label}: the planner must not emit empty packets"
            );
            assert_eq!(packet.tick, target.tick, "{label}: packet {index} tick");
            assert_eq!(
                packet.baseline_tick, known.tick,
                "{label}: packet {index} baseline"
            );

            // One id at most once per packet across all sections.
            let mut ids: Vec<u32> = packet
                .added
                .iter()
                .map(|(id, _)| *id)
                .chain(packet.updated.iter().map(|change| change.id))
                .chain(packet.removed.iter().copied())
                .collect();
            let total = ids.len();
            ids.sort_unstable();
            ids.dedup();
            assert_eq!(
                ids.len(),
                total,
                "{label}: packet {index} repeats an entity id"
            );

            let encoded = &encoded_packets[index];
            let decoded = Delta::from_bytes(encoded).unwrap_or_else(|error| {
                panic!("{label}: packet {index} must decode, got {error:?}")
            });
            assert_eq!(
                decoded.to_bytes().unwrap(),
                *encoded,
                "{label}: packet {index} wire form must be stable"
            );
            assert_eq!(decoded.tick, packet.tick);
            assert_eq!(decoded.baseline_tick, packet.baseline_tick);

            bytes += encoded.len();
            stats.packets += 1;
            stats.added += packet.added.len();
            stats.updated += packet.updated.len();
            stats.removed += packet.removed.len();
            shapes.push(PacketShape {
                added: packet.added.iter().map(|(id, _)| *id).collect(),
                updated: packet.updated.iter().map(|change| change.id).collect(),
                removed: packet.removed.clone(),
            });
        }

        assert_eq!(
            shapes, expected_shapes,
            "{label}: packet layout diverges from the reference splitter"
        );
        assert_eq!(plan.entities_sent, full.added.len() + full.updated.len());
        assert_eq!(plan.removed, full.removed.len());
        assert_eq!(plan.bytes, bytes, "{label}: byte accounting");

        // Reconstruct from the packets in order. The raw stream must equal
        // applying the unsplit delta; the decoded stream must equal its wire
        // form, and exactly the target when every input state is canonical.
        let mut expected_client = known.clone();
        expected_client.apply_delta(&full).unwrap();

        let mut raw_client = known.clone();
        let mut decoded_client = known.clone();
        for (index, packet) in plan.packets.iter().enumerate() {
            let decoded = Delta::from_bytes(&encoded_packets[index]).unwrap();
            raw_client.apply_delta(packet).unwrap();
            decoded_client.apply_delta(&decoded).unwrap();
        }

        // Hostile states contain NaN, which is not equal to itself, so exact
        // comparison is only meaningful when every input is already on the
        // wire grid; otherwise compare the wire form.
        let wire_exact = known
            .entities
            .values()
            .chain(current.entities.values())
            .all(|state| canonical_state(state) == *state);
        if wire_exact {
            assert_eq!(
                raw_client, expected_client,
                "{label}: packets in order must equal the unsplit delta"
            );
            assert_eq!(
                decoded_client, expected_client,
                "{label}: the decoder must reconstruct the input exactly"
            );
            assert_eq!(
                expected_client, target,
                "{label}: the unsplit delta must land exactly on the interest target"
            );
        } else {
            assert_eq!(
                canonical_snapshot(&raw_client),
                canonical_snapshot(&expected_client),
                "{label}: packets in order must equal the unsplit delta"
            );
            assert_eq!(
                canonical_snapshot(&decoded_client),
                canonical_snapshot(&expected_client),
                "{label}: the decoder must reconstruct the input"
            );
        }
    }

    #[test]
    fn planner_matches_the_reference_model_over_random_scenarios() {
        let mut stats = ModelStats::default();
        // One case per entity count 0..=200, cycling caps and interest settings.
        for case in 0..=200usize {
            let mut rng = Rng::new(0x5EED_0000 + case as u64 * 0x9E37_79B9);
            let hostile = case % 3 == 0;
            let (known, current) = scenario_pair(&mut rng, case, hostile);
            let center = Vec3::new(
                (rng.below(2_001) as i32 - 1_000) as f32 / 8.0,
                (rng.below(2_001) as i32 - 1_000) as f32 / 8.0,
                (rng.below(2_001) as i32 - 1_000) as f32 / 8.0,
            );
            let config = ReplicationConfig {
                interest: InterestConfig {
                    radius: MODEL_RADII[case % MODEL_RADII.len()],
                    max_entities: MODEL_INTEREST_CAPS[(case * 3) % MODEL_INTEREST_CAPS.len()],
                },
                max_entities_per_packet: MODEL_PACKET_CAPS[(case * 5) % MODEL_PACKET_CAPS.len()],
            };
            check_plan(
                &format!("case {case}"),
                &known,
                &current,
                center,
                &config,
                &mut stats,
            );
        }
        // A tick-only advance with an unchanged world: no packet, by design
        // (`Delta::is_empty` ignores the tick).
        for count in [0usize, 1, 7, 50, 200] {
            let mut rng = Rng::new(0xE0E0 + count as u64);
            let known = random_snapshot(&mut rng, 9, count, false);
            let mut current = known.clone();
            current.tick = 10;
            let config = ReplicationConfig {
                interest: InterestConfig {
                    radius: f32::INFINITY,
                    max_entities: usize::MAX,
                },
                max_entities_per_packet: 4,
            };
            check_plan(
                &format!("identical {count}"),
                &known,
                &current,
                Vec3::ZERO,
                &config,
                &mut stats,
            );
        }

        assert_eq!(stats.scenarios, 206);
        assert!(stats.packets > 0, "the matrix must produce packets");
        assert!(
            stats.empty_plans >= 6,
            "the matrix must include empty plans"
        );
        assert!(stats.added > 0 && stats.updated > 0 && stats.removed > 0);
    }

    #[test]
    fn planner_model_holds_for_hostile_non_finite_states() {
        let mut stats = ModelStats::default();
        let hostile = |position: Vec3, velocity: Vec3, heading: f32| EntityState {
            position,
            velocity,
            heading,
            ..EntityState::default()
        };
        let known = Snapshot::from_entities(
            1,
            [
                (
                    1,
                    hostile(Vec3::new(f32::INFINITY, 0.0, 0.0), Vec3::ZERO, 0.0),
                ),
                (
                    2,
                    hostile(
                        Vec3::ZERO,
                        Vec3::new(f32::NAN, f32::INFINITY, 0.0),
                        f32::NAN,
                    ),
                ),
                (
                    3,
                    hostile(Vec3::new(f32::NAN, f32::NAN, f32::NAN), Vec3::ZERO, 0.0),
                ),
            ],
        );
        let current = Snapshot::from_entities(
            2,
            [
                (
                    1,
                    hostile(
                        Vec3::new(f32::INFINITY, 0.0, 0.0),
                        Vec3::new(f32::NEG_INFINITY, 0.0, 0.0),
                        f32::NAN,
                    ),
                ),
                (2, hostile(Vec3::ZERO, Vec3::ZERO, std::f32::consts::TAU)),
                (
                    4,
                    hostile(Vec3::new(f32::INFINITY, 0.0, 0.0), Vec3::ZERO, 0.0),
                ),
            ],
        );
        let config = ReplicationConfig {
            interest: InterestConfig {
                radius: f32::INFINITY,
                max_entities: usize::MAX,
            },
            max_entities_per_packet: 1,
        };
        check_plan(
            "hostile states",
            &known,
            &current,
            Vec3::ZERO,
            &config,
            &mut stats,
        );
        check_plan(
            "hostile center",
            &known,
            &current,
            Vec3::splat(f32::NAN),
            &config,
            &mut stats,
        );
        check_plan(
            "infinite center",
            &known,
            &current,
            Vec3::splat(f32::INFINITY),
            &config,
            &mut stats,
        );
    }

    #[test]
    fn planner_model_pins_the_encoder_cap_boundary() {
        // More changes and removals than one section can hold: the planner
        // must clamp the packet cap to the decoder's cap and split both.
        let mut stats = ModelStats::default();
        let max = crate::snapshot::MAX_DELTA_ENTRIES;
        let known = Snapshot::from_entities(
            1,
            (0..max as u32 + 5).map(|id| (id, entity(id as f32, 100))),
        );
        let current = Snapshot::from_entities(
            2,
            (0..max as u32 + 1).map(|id| (1_000_000 + id, entity(id as f32, 100))),
        );
        let config = ReplicationConfig {
            interest: InterestConfig {
                radius: f32::INFINITY,
                max_entities: usize::MAX,
            },
            max_entities_per_packet: usize::MAX,
        };
        check_plan(
            "encoder cap boundary",
            &known,
            &current,
            Vec3::ZERO,
            &config,
            &mut stats,
        );
        assert_eq!(stats.packets, 2, "one full packet and one remainder");
        assert_eq!(stats.added, max + 1);
        assert_eq!(stats.removed, max + 5);
    }
}
