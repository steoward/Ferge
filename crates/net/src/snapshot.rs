//! World snapshots, field-level deltas and baseline history.

use std::collections::{BTreeMap, VecDeque};

use crate::serialize::{NetError, Reader, Writer};
use crate::state::{EntityState, FIELD_ALL};

const DELTA_MAGIC: &[u8; 4] = b"FGD1";
const DELTA_VERSION: u8 = 1;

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

    /// Applies a delta in place.
    pub fn apply_delta(&mut self, delta: &Delta) -> Result<(), NetError> {
        for &(id, state) in &delta.added {
            self.entities.insert(id, state);
        }
        for change in &delta.updated {
            let Some(target) = self.entities.get_mut(&change.id) else {
                return Err(NetError::UnknownEntity(change.id));
            };
            target.merge_fields(&change.state, change.mask);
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

    pub fn to_bytes(&self) -> Vec<u8> {
        let mut w = Writer::with_capacity(
            16 + self.added.len() * 32 + self.updated.len() * 12 + self.removed.len() * 3,
        );
        self.encode_into(&mut w);
        w.into_inner()
    }

    pub fn encode_into(&self, w: &mut Writer) {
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
        let mut added = Vec::with_capacity(added_count.min(65_536));
        for _ in 0..added_count {
            let id = r.read_varint()?;
            added.push((id, EntityState::decode(&mut r)?));
        }

        let updated_count = r.read_varint()? as usize;
        let mut updated = Vec::with_capacity(updated_count.min(65_536));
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
        let mut removed = Vec::with_capacity(removed_count.min(65_536));
        for _ in 0..removed_count {
            removed.push(r.read_varint()?);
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
#[derive(Debug, Clone)]
pub struct BaselineHistory {
    capacity: usize,
    snapshots: VecDeque<Snapshot>,
}

impl BaselineHistory {
    pub fn new(capacity: usize) -> Self {
        Self {
            capacity: capacity.max(1),
            snapshots: VecDeque::new(),
        }
    }

    pub fn record(&mut self, snapshot: Snapshot) {
        if let Some(last) = self.snapshots.back() {
            if snapshot.tick < last.tick {
                return;
            }
            if snapshot.tick == last.tick {
                self.snapshots.pop_back();
            }
        }
        self.snapshots.push_back(snapshot);
        while self.snapshots.len() > self.capacity {
            self.snapshots.pop_front();
        }
    }

    pub fn get(&self, tick: u32) -> Option<&Snapshot> {
        self.snapshots.iter().find(|s| s.tick == tick)
    }

    pub fn latest(&self) -> Option<&Snapshot> {
        self.snapshots.back()
    }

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
        EntityFlags, EntityKind, FIELD_FLAGS, FIELD_HEADING, FIELD_HEALTH, FIELD_KIND,
        FIELD_MODEL, FIELD_POSITION, FIELD_VELOCITY,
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
        new.insert(1, EntityState { health: 55, ..entity(10, 9.0) });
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
        new.insert(1, EntityState { health: 55, position: Vec3::new(7.0, 0.0, 0.0), ..entity(10, 9.0) });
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
        new.insert(1, EntityState { health: 1, ..entity(10, 5.0) });
        new.remove(3);
        new.insert(9, entity(90, 9.0));
        let delta = new.delta_from(&old);

        let bytes = delta.to_bytes();
        let decoded = Delta::from_bytes(&bytes).unwrap();
        assert_eq!(decoded.tick, 21);
        assert_eq!(decoded.baseline_tick, 10);
        assert_eq!(decoded.change_count(), delta.change_count());
        assert_eq!(decoded.to_bytes(), bytes, "encoding is deterministic");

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
        let decoded = Delta::from_bytes(&delta.to_bytes()).unwrap();
        assert!(decoded.is_empty());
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
        assert_eq!(snapshot.apply_delta(&delta), Err(NetError::UnknownEntity(42)));
    }

    #[test]
    fn corrupt_packets_are_rejected() {
        assert_eq!(Delta::from_bytes(b"nope").unwrap_err(), NetError::BadMagic);
        let mut bytes = Delta::default().to_bytes();
        bytes[4] = 99;
        assert_eq!(Delta::from_bytes(&bytes).unwrap_err(), NetError::BadVersion(99));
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
            w.write_u16(FIELD_KIND | FIELD_MODEL | FIELD_POSITION | FIELD_VELOCITY
                | FIELD_HEADING | FIELD_HEALTH | FIELD_FLAGS | (1 << 15));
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
}
