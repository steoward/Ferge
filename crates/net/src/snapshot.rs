//! World snapshots, field-level deltas and baseline history.

use std::collections::{BTreeMap, VecDeque};

use crate::serialize::{NetError, Reader, Writer};
use crate::state::{EntityState, FIELD_ALL};

const DELTA_MAGIC: &[u8; 4] = b"FGD1";
const DELTA_VERSION: u8 = 1;

/// Hard cap on entries per delta section: enforced by [`Delta::from_bytes`]
/// on decode and by [`Delta::to_bytes`] on encode, so every delta the encoder
/// accepts round-trips. [`Snapshot::delta_from`] does not split, so a snapshot
/// with more than this many changes in one section produces a delta that
/// [`Delta::to_bytes`] refuses; [`crate::replication::plan_packets`] is the
/// splitting producer for such worlds.
pub const MAX_DELTA_ENTRIES: usize = 65_536;

/// Smallest encoded size of one added entry: id varint plus a full
/// [`EntityState`] (kind, model varint, 3x i32 position, 3x i16 velocity,
/// heading, health and flags).
const MIN_ADDED_ENTRY_BYTES: usize = 1 + 1 + 1 + 12 + 6 + 2 + 2 + 2;
/// Smallest encoded size of one updated entry: id varint plus a u16 mask.
const MIN_UPDATED_ENTRY_BYTES: usize = 1 + 2;
/// Smallest encoded size of one removed entry: id varint.
const MIN_REMOVED_ENTRY_BYTES: usize = 1;

/// Reserves room for `count` entries only after proving the count is both
/// under the protocol cap and plausibly fits in the bytes that remain.
fn reserve_entries<T>(
    count: usize,
    remaining: usize,
    min_entry_bytes: usize,
) -> Result<Vec<T>, NetError> {
    if count > MAX_DELTA_ENTRIES || count > remaining / min_entry_bytes.max(1) {
        return Err(NetError::InvalidField("delta entry count"));
    }
    let mut entries = Vec::new();
    entries
        .try_reserve(count)
        .map_err(|_| NetError::InvalidField("delta allocation"))?;
    Ok(entries)
}

/// Complete state of every replicated entity at one tick.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Snapshot {
    pub tick: u32,
    pub entities: BTreeMap<u32, EntityState>,
}

impl Snapshot {
    pub fn new(tick: u32) -> Self {
        Self {
            tick,
            entities: BTreeMap::new(),
        }
    }

    pub fn from_entities(
        tick: u32,
        entities: impl IntoIterator<Item = (u32, EntityState)>,
    ) -> Self {
        Self {
            tick,
            entities: entities.into_iter().collect(),
        }
    }

    pub fn len(&self) -> usize {
        self.entities.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entities.is_empty()
    }

    pub fn get(&self, id: u32) -> Option<&EntityState> {
        self.entities.get(&id)
    }

    pub fn insert(&mut self, id: u32, state: EntityState) -> Option<EntityState> {
        self.entities.insert(id, state)
    }

    pub fn remove(&mut self, id: u32) -> Option<EntityState> {
        self.entities.remove(&id)
    }

    /// Computes the exact delta that turns `baseline` into `self`.
    ///
    /// Sections are not split: on a snapshot with more than
    /// [`MAX_DELTA_ENTRIES`] changes in one section the result is refused by
    /// [`Delta::to_bytes`], so split it first (see
    /// [`crate::replication::plan_packets`]).
    pub fn delta_from(&self, baseline: &Snapshot) -> Delta {
        let mut added = Vec::new();
        let mut updated = Vec::new();
        for (&id, state) in &self.entities {
            match baseline.entities.get(&id) {
                None => added.push((id, *state)),
                Some(old) => {
                    let mask = state.diff_mask(old);
                    if mask != 0 {
                        updated.push(EntityDelta {
                            id,
                            mask,
                            state: *state,
                        });
                    }
                }
            }
        }
        let removed = baseline
            .entities
            .keys()
            .filter(|id| !self.entities.contains_key(id))
            .copied()
            .collect();
        Delta {
            tick: self.tick,
            baseline_tick: baseline.tick,
            added,
            updated,
            removed,
        }
    }

    /// Applies a delta in place, atomically.
    ///
    /// The whole delta is validated before anything is committed: on error the
    /// snapshot (including its tick) is left exactly as it was. Sections apply
    /// in order `added`, `updated`, `removed`: an update may target an entity
    /// added by the same delta, duplicate ids within a section follow
    /// last-wins order, and a removal wins over both. `delta_from` never
    /// produces overlapping sections, so these semantics only matter for
    /// hand-built or future-version deltas.
    pub fn apply_delta(&mut self, delta: &Delta) -> Result<(), NetError> {
        // `added` is applied before `updated`, so an update may target an
        // entity introduced by this same delta.
        let introduced: std::collections::BTreeSet<u32> =
            delta.added.iter().map(|(id, _)| *id).collect();
        for change in &delta.updated {
            if change.mask & !FIELD_ALL != 0 {
                return Err(NetError::InvalidField("delta mask"));
            }
            if !introduced.contains(&change.id) && !self.entities.contains_key(&change.id) {
                return Err(NetError::UnknownEntity(change.id));
            }
        }
        for &(id, state) in &delta.added {
            self.entities.insert(id, state);
        }
        for change in &delta.updated {
            if let Some(target) = self.entities.get_mut(&change.id) {
                target.merge_fields(&change.state, change.mask);
            }
        }
        for id in &delta.removed {
            self.entities.remove(id);
        }
        self.tick = delta.tick;
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct EntityDelta {
    pub id: u32,
    pub mask: u16,
    /// Only the fields selected by `mask` are meaningful.
    pub state: EntityState,
}

/// One wire-ready update packet.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Delta {
    pub tick: u32,
    pub baseline_tick: u32,
    pub added: Vec<(u32, EntityState)>,
    pub updated: Vec<EntityDelta>,
    pub removed: Vec<u32>,
}

impl Delta {
    pub fn is_empty(&self) -> bool {
        self.added.is_empty() && self.updated.is_empty() && self.removed.is_empty()
    }

    /// Number of entities touched by this delta.
    pub fn change_count(&self) -> usize {
        self.added.len() + self.updated.len() + self.removed.len()
    }

    /// Refuses sections larger than [`MAX_DELTA_ENTRIES`].
    fn check_section_caps(&self) -> Result<(), NetError> {
        if self.added.len() > MAX_DELTA_ENTRIES
            || self.updated.len() > MAX_DELTA_ENTRIES
            || self.removed.len() > MAX_DELTA_ENTRIES
        {
            return Err(NetError::InvalidField("delta entry count"));
        }
        Ok(())
    }

    /// Encodes the delta, refusing sections larger than [`MAX_DELTA_ENTRIES`].
    pub fn to_bytes(&self) -> Result<Vec<u8>, NetError> {
        // Refuse before reserving: an oversized local delta must not force a
        // large allocation ahead of the cap check.
        self.check_section_caps()?;
        let mut w = Writer::with_capacity(
            16 + self.added.len() * 32 + self.updated.len() * 12 + self.removed.len() * 3,
        );
        self.encode_into(&mut w)?;
        Ok(w.into_inner())
    }

    /// Writes the delta, refusing sections larger than [`MAX_DELTA_ENTRIES`]
    /// before writing anything.
    pub fn encode_into(&self, w: &mut Writer) -> Result<(), NetError> {
        self.check_section_caps()?;
        w.write_raw(DELTA_MAGIC);
        w.write_u8(DELTA_VERSION);
        w.write_varint(self.tick);
        w.write_varint(self.baseline_tick);

        w.write_varint(self.added.len() as u32);
        for (id, state) in &self.added {
            w.write_varint(*id);
            state.encode(w);
        }

        w.write_varint(self.updated.len() as u32);
        for change in &self.updated {
            w.write_varint(change.id);
            w.write_u16(change.mask);
            change.state.write_fields(change.mask, w);
        }

        w.write_varint(self.removed.len() as u32);
        for id in &self.removed {
            w.write_varint(*id);
        }
        Ok(())
    }

    pub fn from_bytes(bytes: &[u8]) -> Result<Self, NetError> {
        let mut r = Reader::new(bytes);
        if r.read_raw(4)? != DELTA_MAGIC {
            return Err(NetError::BadMagic);
        }
        let version = r.read_u8()?;
        if version != DELTA_VERSION {
            return Err(NetError::BadVersion(version));
        }
        let tick = r.read_varint()?;
        let baseline_tick = r.read_varint()?;

        let added_count = r.read_varint()? as usize;
        let mut added = reserve_entries(added_count, r.remaining(), MIN_ADDED_ENTRY_BYTES)?;
        for _ in 0..added_count {
            let id = r.read_varint()?;
            added.push((id, EntityState::decode(&mut r)?));
        }

        let updated_count = r.read_varint()? as usize;
        let mut updated = reserve_entries(updated_count, r.remaining(), MIN_UPDATED_ENTRY_BYTES)?;
        for _ in 0..updated_count {
            let id = r.read_varint()?;
            let mask = r.read_u16()?;
            if mask & !FIELD_ALL != 0 {
                return Err(NetError::InvalidField("delta mask"));
            }
            updated.push(EntityDelta {
                id,
                mask,
                state: EntityState::decode_fields(mask, &mut r)?,
            });
        }

        let removed_count = r.read_varint()? as usize;
        let mut removed = reserve_entries(removed_count, r.remaining(), MIN_REMOVED_ENTRY_BYTES)?;
        for _ in 0..removed_count {
            removed.push(r.read_varint()?);
        }

        if !r.is_empty() {
            return Err(NetError::InvalidField("trailing bytes"));
        }

        Ok(Self {
            tick,
            baseline_tick,
            added,
            updated,
            removed,
        })
    }
}

/// Ring of recent snapshots, used to rebuild a delta against an older
/// acknowledged tick or to resend a lost packet.
///
/// Ticks are ordered with wrapping serial-number arithmetic, which can only
/// distinguish ticks less than `2^31` apart: record at least once per half
/// range, and recreate the history when the tick source resets (server
/// restart, reuse across sessions). A jump of `2^31` ticks or more is
/// indistinguishable from an old tick and is ignored
/// ([`RecordOutcome::Ignored`]), leaving the history on its last pre-jump
/// snapshot; call [`BaselineHistory::clear`] and record the new snapshot when
/// the tick source is known to have jumped. [`tick_is_newer`] is the same
/// wrap-aware comparison for callers reading [`BaselineHistory::latest`] and
/// [`BaselineHistory::oldest_tick`], whose ticks are raw values.
///
/// # Wiring
///
/// This type holds no session state and this crate never calls it: the layer
/// that owns both the world snapshots and the per-client acknowledged tick does
/// (the session layer is payload-opaque, see the crate docs). The shape is one
/// record per simulation tick, and the acknowledged tick's snapshot as the
/// [`plan_packets`](crate::plan_packets) baseline:
///
/// ```
/// use ow_math::Vec3;
/// use ow_net::{
///     plan_packets, BaselineHistory, EntityState, RecordOutcome, ReplicationConfig, Snapshot,
/// };
///
/// let mut history = BaselineHistory::new(64);
/// let mut world = Snapshot::new(1);
/// world.insert(7, EntityState::default());
/// assert_eq!(history.record(world), RecordOutcome::Recorded);
///
/// let latest = history.latest().expect("just recorded");
/// // What the client acknowledged: the delta baseline for this tick.
/// let known = history
///     .get(latest.tick)
///     .cloned()
///     .unwrap_or_else(|| Snapshot::new(latest.tick));
/// let plan = plan_packets(&known, latest, Vec3::ZERO, &ReplicationConfig::default());
/// assert!(plan.is_empty(), "a client at the latest tick is already up to date");
/// ```
#[derive(Debug, Clone)]
pub struct BaselineHistory {
    capacity: usize,
    snapshots: VecDeque<Snapshot>,
}

/// What [`BaselineHistory::record`] did with a snapshot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecordOutcome {
    /// The snapshot was appended as the newest entry.
    Recorded,
    /// A snapshot with the same tick was already newest and was replaced.
    Replaced,
    /// The tick was not newer (a stale tick, or a jump of `2^31` ticks or more
    /// that serial arithmetic cannot tell apart) and the snapshot was dropped.
    Ignored,
}

/// Whether `tick` is newer than `previous` in the wrapping `u32` tick space
/// (serial-number arithmetic): the half-range comparison keeps the history
/// usable across the `u32::MAX -> 0` wrap instead of freezing on the last
/// pre-wrap snapshot.
pub fn tick_is_newer(tick: u32, previous: u32) -> bool {
    tick != previous && tick.wrapping_sub(previous) < (1 << 31)
}

impl BaselineHistory {
    pub fn new(capacity: usize) -> Self {
        Self {
            capacity: capacity.max(1),
            snapshots: VecDeque::new(),
        }
    }

    pub fn record(&mut self, snapshot: Snapshot) -> RecordOutcome {
        if let Some(last) = self.snapshots.back() {
            if snapshot.tick == last.tick {
                self.snapshots.pop_back();
                self.snapshots.push_back(snapshot);
                return RecordOutcome::Replaced;
            }
            if !tick_is_newer(snapshot.tick, last.tick) {
                return RecordOutcome::Ignored;
            }
        }
        self.snapshots.push_back(snapshot);
        while self.snapshots.len() > self.capacity {
            self.snapshots.pop_front();
        }
        RecordOutcome::Recorded
    }

    /// Drops every retained snapshot, e.g. after the tick source jumped or
    /// restarted.
    pub fn clear(&mut self) {
        self.snapshots.clear();
    }

    pub fn get(&self, tick: u32) -> Option<&Snapshot> {
        self.snapshots.iter().find(|s| s.tick == tick)
    }

    /// Newest retained snapshot.
    ///
    /// Its tick is a raw value: after the `u32` wrap it can be numerically
    /// smaller than [`Self::oldest_tick`], so compare ticks with wrap-aware
    /// arithmetic rather than plain `<`.
    pub fn latest(&self) -> Option<&Snapshot> {
        self.snapshots.back()
    }

    /// Oldest retained tick (a raw value; see [`Self::latest`]).
    pub fn oldest_tick(&self) -> Option<u32> {
        self.snapshots.front().map(|s| s.tick)
    }

    pub fn len(&self) -> usize {
        self.snapshots.len()
    }

    pub fn is_empty(&self) -> bool {
        self.snapshots.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::{
        EntityFlags, EntityKind, FIELD_FLAGS, FIELD_HEADING, FIELD_HEALTH, FIELD_KIND, FIELD_MODEL,
        FIELD_POSITION, FIELD_VELOCITY, POSITION_SCALE, VELOCITY_SCALE,
    };
    use ow_math::Vec3;

    fn entity(model: u32, x: f32) -> EntityState {
        EntityState {
            kind: EntityKind::Ped,
            model,
            position: Vec3::new(x, 0.0, 0.0),
            health: 100,
            flags: EntityFlags::default().with(EntityFlags::VISIBLE),
            ..EntityState::default()
        }
    }

    fn baseline() -> Snapshot {
        Snapshot::from_entities(
            10,
            [
                (1, entity(10, 1.0)),
                (2, entity(20, 2.0)),
                (3, entity(30, 3.0)),
            ],
        )
    }

    #[test]
    fn delta_captures_add_update_remove() {
        let old = baseline();
        let mut new = old.clone();
        new.tick = 20;
        new.insert(
            1,
            EntityState {
                health: 55,
                ..entity(10, 9.0)
            },
        );
        new.remove(2);
        new.insert(4, entity(40, 4.0));

        let delta = new.delta_from(&old);
        assert_eq!(delta.tick, 20);
        assert_eq!(delta.baseline_tick, 10);
        assert_eq!(delta.added.len(), 1);
        assert_eq!(delta.updated.len(), 1);
        assert_eq!(delta.removed, vec![2]);
    }

    #[test]
    fn applying_a_delta_reconstructs_the_target() {
        let old = baseline();
        let mut new = old.clone();
        new.tick = 20;
        new.insert(
            1,
            EntityState {
                health: 55,
                position: Vec3::new(7.0, 0.0, 0.0),
                ..entity(10, 9.0)
            },
        );
        new.remove(2);
        new.insert(4, entity(40, 4.0));

        let delta = new.delta_from(&old);
        let mut client = old.clone();
        client.apply_delta(&delta).unwrap();

        // Quantized fields compare within their wire precision.
        assert_eq!(client.len(), new.len());
        assert_eq!(client.get(1).unwrap().health, 55);
        assert!((client.get(1).unwrap().position.x - 7.0).abs() < 0.02);
        assert!(client.get(2).is_none());
        assert!(client.get(4).is_some());
        assert_eq!(client.tick, 20);
    }

    #[test]
    fn delta_encoding_roundtrips() {
        let old = baseline();
        let mut new = old.clone();
        new.tick = 21;
        new.insert(
            1,
            EntityState {
                health: 1,
                ..entity(10, 5.0)
            },
        );
        new.remove(3);
        new.insert(9, entity(90, 9.0));
        let delta = new.delta_from(&old);

        let bytes = delta.to_bytes().unwrap();
        let decoded = Delta::from_bytes(&bytes).unwrap();
        assert_eq!(decoded.tick, 21);
        assert_eq!(decoded.baseline_tick, 10);
        assert_eq!(decoded.change_count(), delta.change_count());
        assert_eq!(
            decoded.to_bytes().unwrap(),
            bytes,
            "encoding is deterministic"
        );

        let mut client = old;
        client.apply_delta(&decoded).unwrap();
        assert_eq!(client.get(1).unwrap().health, 1);
        assert!(client.get(3).is_none());
        assert!(client.get(9).is_some());
    }

    #[test]
    fn no_changes_produces_an_empty_delta() {
        let a = baseline();
        let delta = a.delta_from(&a);
        assert!(delta.is_empty());
        let decoded = Delta::from_bytes(&delta.to_bytes().unwrap()).unwrap();
        assert!(decoded.is_empty());
    }

    #[test]
    fn apply_delta_is_atomic() {
        let mut snapshot = baseline();
        let before = snapshot.clone();
        let delta = Delta {
            tick: 99,
            baseline_tick: 10,
            added: vec![(7, entity(70, 7.0))],
            updated: vec![
                EntityDelta {
                    id: 1,
                    mask: FIELD_HEALTH,
                    state: EntityState {
                        health: 5,
                        ..entity(10, 1.0)
                    },
                },
                EntityDelta {
                    id: 42,
                    mask: FIELD_HEALTH,
                    state: EntityState::default(),
                },
            ],
            removed: vec![2],
        };
        assert_eq!(
            snapshot.apply_delta(&delta),
            Err(NetError::UnknownEntity(42))
        );
        assert_eq!(
            snapshot, before,
            "a rejected delta must not partially apply"
        );

        let bad_mask = Delta {
            updated: vec![EntityDelta {
                id: 1,
                mask: FIELD_ALL | (1 << 15),
                state: EntityState::default(),
            }],
            tick: 5,
            ..Delta::default()
        };
        assert!(matches!(
            snapshot.apply_delta(&bad_mask),
            Err(NetError::InvalidField(_))
        ));
        assert_eq!(snapshot, before);
    }

    #[test]
    fn apply_delta_can_update_an_entity_it_adds() {
        let mut snapshot = Snapshot::new(0);
        let delta = Delta {
            tick: 1,
            baseline_tick: 0,
            added: vec![(5, entity(50, 5.0))],
            updated: vec![EntityDelta {
                id: 5,
                mask: FIELD_HEALTH,
                state: EntityState {
                    health: 9,
                    ..EntityState::default()
                },
            }],
            removed: Vec::new(),
        };
        snapshot.apply_delta(&delta).unwrap();
        assert_eq!(snapshot.get(5).unwrap().health, 9);
        assert_eq!(snapshot.tick, 1);
    }

    #[test]
    fn delta_entry_counts_cannot_force_large_allocations() {
        fn header() -> Writer {
            let mut w = Writer::new();
            w.write_raw(DELTA_MAGIC);
            w.write_u8(DELTA_VERSION);
            w.write_varint(1);
            w.write_varint(0);
            w
        }

        // A tiny packet claiming 65,536 entries in each section.
        for section in 0..3 {
            let mut w = header();
            for index in 0..3 {
                w.write_varint(if index == section {
                    MAX_DELTA_ENTRIES as u32
                } else {
                    0
                });
            }
            assert!(
                matches!(
                    Delta::from_bytes(w.as_slice()),
                    Err(NetError::InvalidField(_))
                ),
                "section {section} accepted a count larger than the remaining bytes"
            );
        }

        // A count over the hard cap is refused even when bytes are available.
        let mut w = header();
        w.write_varint(0);
        w.write_varint(0);
        w.write_varint((MAX_DELTA_ENTRIES + 1) as u32);
        w.write_raw(&vec![0u8; MAX_DELTA_ENTRIES + 1]);
        assert!(matches!(
            Delta::from_bytes(w.as_slice()),
            Err(NetError::InvalidField(_))
        ));
    }

    #[test]
    fn overlapping_delta_sections_apply_in_order() {
        let mut snapshot = baseline();
        let delta = Delta {
            tick: 5,
            baseline_tick: 10,
            added: vec![(9, entity(90, 9.0))],
            updated: vec![EntityDelta {
                id: 9,
                mask: FIELD_HEALTH,
                state: EntityState {
                    health: 3,
                    ..EntityState::default()
                },
            }],
            removed: vec![9, 1],
        };
        snapshot.apply_delta(&delta).unwrap();
        // added -> updated -> removed: the removal wins for id 9.
        assert!(snapshot.get(9).is_none());
        assert!(snapshot.get(1).is_none());
        assert_eq!(snapshot.tick, 5);
    }

    #[test]
    fn added_entry_minimum_size_is_exact() {
        fn packet(entry: &[u8]) -> Vec<u8> {
            let mut w = Writer::new();
            w.write_raw(DELTA_MAGIC);
            w.write_u8(DELTA_VERSION);
            w.write_varint(0);
            w.write_varint(0);
            w.write_varint(1); // one added entry
            w.write_varint(0); // updated
            w.write_varint(0); // removed
            w.write_raw(entry);
            w.into_inner()
        }

        // The smallest full entity: kind, model varint, position, velocity,
        // heading, health, flags -- 26 bytes plus the id varint.
        let mut entry = vec![0u8];
        entry.extend_from_slice(&[0u8; 26]);
        assert_eq!(entry.len(), 27);
        assert!(Delta::from_bytes(&packet(&entry)).is_ok());

        // 24 entry bytes leave 26 bytes after the count: only possible if a
        // minimum entry is assumed to be <= 26 bytes.
        assert!(matches!(
            Delta::from_bytes(&packet(&entry[..24])),
            Err(NetError::InvalidField(_))
        ));
    }

    #[test]
    fn delta_encoder_refuses_oversized_sections() {
        let oversized = Delta {
            removed: vec![0; MAX_DELTA_ENTRIES + 1],
            ..Delta::default()
        };
        assert!(matches!(
            oversized.to_bytes(),
            Err(NetError::InvalidField(_))
        ));

        let oversized = Delta {
            updated: vec![
                EntityDelta {
                    id: 0,
                    mask: 0,
                    state: EntityState::default(),
                };
                MAX_DELTA_ENTRIES + 1
            ],
            ..Delta::default()
        };
        assert!(matches!(
            oversized.to_bytes(),
            Err(NetError::InvalidField(_))
        ));

        // Exactly at the cap still encodes and decodes.
        let at_cap = Delta {
            removed: vec![0; MAX_DELTA_ENTRIES],
            ..Delta::default()
        };
        let bytes = at_cap.to_bytes().unwrap();
        assert_eq!(
            Delta::from_bytes(&bytes).unwrap().removed.len(),
            MAX_DELTA_ENTRIES
        );
    }

    #[test]
    fn delta_rejects_trailing_bytes() {
        let delta = Delta {
            tick: 3,
            ..Delta::default()
        };
        let mut bytes = delta.to_bytes().unwrap();
        bytes.push(0);
        assert_eq!(
            Delta::from_bytes(&bytes),
            Err(NetError::InvalidField("trailing bytes"))
        );
    }

    #[test]
    fn every_truncation_of_a_canonical_delta_is_rejected() {
        let delta = Delta {
            tick: 7,
            baseline_tick: 6,
            added: vec![(
                3,
                EntityState {
                    health: 9,
                    ..EntityState::default()
                },
            )],
            updated: vec![EntityDelta {
                id: 1,
                mask: FIELD_HEALTH,
                state: EntityState {
                    health: 4,
                    ..EntityState::default()
                },
            }],
            removed: vec![2],
        };
        let bytes = delta.to_bytes().unwrap();
        for len in 0..bytes.len() {
            assert!(
                Delta::from_bytes(&bytes[..len]).is_err(),
                "a {len}-byte prefix must not parse"
            );
        }
        assert_eq!(Delta::from_bytes(&bytes).unwrap(), delta);
    }

    #[test]
    fn oversized_delta_writes_nothing() {
        let oversized = Delta {
            removed: vec![0; MAX_DELTA_ENTRIES + 1],
            ..Delta::default()
        };
        let mut w = Writer::new();
        assert!(matches!(
            oversized.encode_into(&mut w),
            Err(NetError::InvalidField(_))
        ));
        assert!(
            w.is_empty(),
            "a refused delta must not write a partial header"
        );
    }

    #[test]
    fn unknown_update_is_rejected() {
        let delta = Delta {
            tick: 1,
            baseline_tick: 0,
            added: Vec::new(),
            updated: vec![EntityDelta {
                id: 42,
                mask: FIELD_HEALTH,
                state: EntityState::default(),
            }],
            removed: Vec::new(),
        };
        let mut snapshot = Snapshot::new(0);
        assert_eq!(
            snapshot.apply_delta(&delta),
            Err(NetError::UnknownEntity(42))
        );
    }

    #[test]
    fn corrupt_packets_are_rejected() {
        assert_eq!(Delta::from_bytes(b"nope").unwrap_err(), NetError::BadMagic);
        let mut bytes = Delta::default().to_bytes().unwrap();
        bytes[4] = 99;
        assert_eq!(
            Delta::from_bytes(&bytes).unwrap_err(),
            NetError::BadVersion(99)
        );
        assert!(Delta::from_bytes(&bytes[..6]).is_err());

        let bad_mask = {
            let mut w = Writer::new();
            w.write_raw(DELTA_MAGIC);
            w.write_u8(DELTA_VERSION);
            w.write_varint(1);
            w.write_varint(0);
            w.write_varint(0);
            w.write_varint(1);
            w.write_varint(7);
            w.write_u16(
                FIELD_KIND
                    | FIELD_MODEL
                    | FIELD_POSITION
                    | FIELD_VELOCITY
                    | FIELD_HEADING
                    | FIELD_HEALTH
                    | FIELD_FLAGS
                    | (1 << 15),
            );
            w.into_inner()
        };
        assert!(matches!(
            Delta::from_bytes(&bad_mask),
            Err(NetError::InvalidField(_))
        ));
    }

    #[test]
    fn baseline_history_is_a_bounded_ring() {
        let mut history = BaselineHistory::new(3);
        for tick in 1..=5 {
            history.record(Snapshot::new(tick));
        }
        assert_eq!(history.len(), 3);
        assert_eq!(history.oldest_tick(), Some(3));
        assert_eq!(history.latest().unwrap().tick, 5);
        assert!(history.get(2).is_none());
        assert!(history.get(3).is_some());

        // Out-of-order ticks are ignored, duplicate ticks replace.
        history.record(Snapshot::new(2));
        assert_eq!(history.latest().unwrap().tick, 5);
        history.record(Snapshot::new(5));
        assert_eq!(history.len(), 3);
    }

    #[test]
    fn extreme_field_values_roundtrip() {
        let state = EntityState {
            kind: EntityKind::Vehicle,
            model: u32::MAX,
            position: Vec3::new(
                i32::MAX as f32 / POSITION_SCALE,
                i32::MIN as f32 / POSITION_SCALE,
                0.0,
            ),
            velocity: Vec3::new(
                i16::MAX as f32 / VELOCITY_SCALE,
                i16::MIN as f32 / VELOCITY_SCALE,
                0.0,
            ),
            heading: 1.25,
            health: u16::MAX,
            flags: EntityFlags(u16::MAX),
        };
        let delta = Delta {
            tick: u32::MAX,
            baseline_tick: u32::MAX - 1,
            added: vec![(u32::MAX, state)],
            updated: vec![EntityDelta {
                id: u32::MAX,
                mask: FIELD_ALL,
                state,
            }],
            removed: vec![u32::MAX],
        };

        let bytes = delta.to_bytes().unwrap();
        let decoded = Delta::from_bytes(&bytes).unwrap();
        assert_eq!(decoded.tick, u32::MAX);
        assert_eq!(decoded.baseline_tick, u32::MAX - 1);
        assert_eq!(decoded.removed, vec![u32::MAX]);

        let (id, added) = decoded.added[0];
        assert_eq!(id, u32::MAX);
        assert_eq!(added.kind, state.kind);
        assert_eq!(added.model, state.model);
        assert_eq!(added.health, state.health);
        assert_eq!(added.flags, state.flags);
        assert!((added.position - state.position).length() <= 0.031);
        assert!((added.velocity - state.velocity).length() <= 0.02);
        assert!((added.heading - state.heading).abs() < 1.0e-3);

        assert_eq!(decoded.updated[0].id, u32::MAX);
        assert_eq!(decoded.updated[0].mask, FIELD_ALL);
        assert_eq!(decoded.updated[0].state.health, u16::MAX);
    }

    #[test]
    fn updated_section_at_the_cap_decodes() {
        let mut w = Writer::new();
        w.write_raw(DELTA_MAGIC);
        w.write_u8(DELTA_VERSION);
        w.write_varint(1);
        w.write_varint(0);
        w.write_varint(0); // added
        w.write_varint(MAX_DELTA_ENTRIES as u32); // updated
        for _ in 0..MAX_DELTA_ENTRIES {
            w.write_varint(0); // id
            w.write_u16(0); // mask 0: no field bytes
        }
        w.write_varint(0); // removed
        let bytes = w.into_inner();

        let delta = Delta::from_bytes(&bytes).unwrap();
        assert_eq!(delta.updated.len(), MAX_DELTA_ENTRIES);
        assert!(delta.updated.iter().all(|entry| entry.mask == 0));
        assert_eq!(delta.to_bytes().unwrap(), bytes);
    }

    #[test]
    fn arbitrary_bytes_never_panic_the_decoders() {
        use crate::messages::NetMessage;

        let mut seed = 0x9E37_79B9u32;
        for len in 0..=96usize {
            for _ in 0..32 {
                let mut bytes = Vec::with_capacity(len);
                for _ in 0..len {
                    seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                    bytes.push((seed >> 24) as u8);
                }
                if let Ok(delta) = Delta::from_bytes(&bytes) {
                    let encoded = delta.to_bytes().expect("an accepted delta must re-encode");
                    assert!(Delta::from_bytes(&encoded).is_ok());
                }
                if let Ok(message) = NetMessage::decode(&bytes) {
                    let encoded = message
                        .encode()
                        .expect("an accepted message must re-encode");
                    assert!(NetMessage::decode(&encoded).is_ok());
                }
            }
        }
    }

    #[test]
    fn baseline_history_survives_tick_wrap() {
        let mut history = BaselineHistory::new(4);
        history.record(Snapshot::new(u32::MAX - 1));
        history.record(Snapshot::new(u32::MAX));
        // After the wrap these ticks are newer, not ancient.
        history.record(Snapshot::new(0));
        history.record(Snapshot::new(1));
        assert_eq!(history.latest().unwrap().tick, 1);
        assert_eq!(history.len(), 4);
        assert!(history.get(0).is_some());

        // A genuinely old tick is still ignored.
        history.record(Snapshot::new(u32::MAX - 2));
        assert_eq!(history.latest().unwrap().tick, 1);
        assert_eq!(history.len(), 4);
    }

    #[test]
    fn baseline_history_reports_an_ambiguous_jump_and_can_resync() {
        let mut history = BaselineHistory::new(4);
        assert_eq!(history.record(Snapshot::new(10)), RecordOutcome::Recorded);
        assert_eq!(history.record(Snapshot::new(10)), RecordOutcome::Replaced);
        assert_eq!(history.len(), 1);

        // Exactly half the range forward is indistinguishable from a stale
        // tick: serial arithmetic rejects it instead of silently reordering.
        let jump = 10u32.wrapping_add(1 << 31);
        assert_eq!(history.record(Snapshot::new(jump)), RecordOutcome::Ignored);
        assert_eq!(history.latest().unwrap().tick, 10);

        // The caller that knows its tick source jumped resyncs explicitly.
        history.clear();
        assert!(history.is_empty());
        assert_eq!(history.record(Snapshot::new(jump)), RecordOutcome::Recorded);
        assert_eq!(history.latest().unwrap().tick, jump);

        // Just below the half range is still accepted as newer, and the
        // public comparison agrees with the ring's ordering.
        let near = jump.wrapping_add((1 << 31) - 1);
        assert!(tick_is_newer(near, jump));
        assert!(!tick_is_newer(jump, near));
        assert_eq!(history.record(Snapshot::new(near)), RecordOutcome::Recorded);
        assert_eq!(history.latest().unwrap().tick, near);
    }
}
