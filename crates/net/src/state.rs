//! Quantized entity state and field-level deltas.

use ow_math::Vec3;

use crate::serialize::{NetError, Reader, Writer};

/// Position is stored in 1/32 m units: worst-case error 1/64 m (1.6 cm).
pub const POSITION_SCALE: f32 = 32.0;
/// Velocity is stored in 1/64 m/s units.
pub const VELOCITY_SCALE: f32 = 64.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum EntityKind {
    Player,
    Ped,
    Vehicle,
    Object,
}

impl EntityKind {
    pub fn as_u8(self) -> u8 {
        match self {
            EntityKind::Player => 0,
            EntityKind::Ped => 1,
            EntityKind::Vehicle => 2,
            EntityKind::Object => 3,
        }
    }

    pub fn from_u8(value: u8) -> Result<Self, NetError> {
        match value {
            0 => Ok(EntityKind::Player),
            1 => Ok(EntityKind::Ped),
            2 => Ok(EntityKind::Vehicle),
            3 => Ok(EntityKind::Object),
            other => Err(NetError::InvalidKind(other)),
        }
    }
}

/// Bit flags mirroring RAGE's per-entity state bits.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct EntityFlags(pub u16);

impl EntityFlags {
    pub const ON_FIRE: u16 = 1 << 0;
    pub const DEAD: u16 = 1 << 1;
    pub const VISIBLE: u16 = 1 << 2;
    pub const IN_VEHICLE: u16 = 1 << 3;
    pub const AIMING: u16 = 1 << 4;
    pub const SIREN_ON: u16 = 1 << 5;

    pub fn contains(self, flag: u16) -> bool {
        self.0 & flag != 0
    }

    pub fn with(self, flag: u16) -> Self {
        Self(self.0 | flag)
    }

    pub fn without(self, flag: u16) -> Self {
        Self(self.0 & !flag)
    }
}

/// Wire state of one replicated entity.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct EntityState {
    pub kind: EntityKind,
    pub model: u32,
    pub position: Vec3,
    pub velocity: Vec3,
    /// Facing angle in radians, wrapped to `0..TAU`.
    pub heading: f32,
    pub health: u16,
    pub flags: EntityFlags,
}

impl Default for EntityState {
    fn default() -> Self {
        Self {
            kind: EntityKind::Object,
            model: 0,
            position: Vec3::ZERO,
            velocity: Vec3::ZERO,
            heading: 0.0,
            health: 100,
            flags: EntityFlags::default(),
        }
    }
}

pub const FIELD_KIND: u16 = 1 << 0;
pub const FIELD_MODEL: u16 = 1 << 1;
pub const FIELD_POSITION: u16 = 1 << 2;
pub const FIELD_VELOCITY: u16 = 1 << 3;
pub const FIELD_HEADING: u16 = 1 << 4;
pub const FIELD_HEALTH: u16 = 1 << 5;
pub const FIELD_FLAGS: u16 = 1 << 6;
pub const FIELD_ALL: u16 = FIELD_KIND
    | FIELD_MODEL
    | FIELD_POSITION
    | FIELD_VELOCITY
    | FIELD_HEADING
    | FIELD_HEALTH
    | FIELD_FLAGS;

pub fn quantize_position(p: Vec3) -> [i32; 3] {
    [
        (p.x * POSITION_SCALE).round() as i32,
        (p.y * POSITION_SCALE).round() as i32,
        (p.z * POSITION_SCALE).round() as i32,
    ]
}

pub fn dequantize_position(q: [i32; 3]) -> Vec3 {
    Vec3::new(
        q[0] as f32 / POSITION_SCALE,
        q[1] as f32 / POSITION_SCALE,
        q[2] as f32 / POSITION_SCALE,
    )
}

pub fn quantize_velocity(v: Vec3) -> [i16; 3] {
    [
        (v.x * VELOCITY_SCALE).round().clamp(i16::MIN as f32, i16::MAX as f32) as i16,
        (v.y * VELOCITY_SCALE).round().clamp(i16::MIN as f32, i16::MAX as f32) as i16,
        (v.z * VELOCITY_SCALE).round().clamp(i16::MIN as f32, i16::MAX as f32) as i16,
    ]
}

pub fn dequantize_velocity(q: [i16; 3]) -> Vec3 {
    Vec3::new(
        q[0] as f32 / VELOCITY_SCALE,
        q[1] as f32 / VELOCITY_SCALE,
        q[2] as f32 / VELOCITY_SCALE,
    )
}

pub fn quantize_heading(heading: f32) -> u16 {
    let wrapped = heading.rem_euclid(std::f32::consts::TAU);
    ((wrapped / std::f32::consts::TAU) * 65536.0).round() as u16
}

pub fn dequantize_heading(q: u16) -> f32 {
    q as f32 / 65536.0 * std::f32::consts::TAU
}

impl EntityState {
    /// Writes every field.
    pub fn encode(&self, w: &mut Writer) {
        w.write_u8(self.kind.as_u8());
        w.write_varint(self.model);
        let p = quantize_position(self.position);
        for v in p {
            w.write_i32(v);
        }
        let v = quantize_velocity(self.velocity);
        for c in v {
            w.write_i16(c);
        }
        w.write_u16(quantize_heading(self.heading));
        w.write_u16(self.health);
        w.write_u16(self.flags.0);
    }

    pub fn decode(r: &mut Reader<'_>) -> Result<Self, NetError> {
        let kind = EntityKind::from_u8(r.read_u8()?)?;
        let model = r.read_varint()?;
        let position = dequantize_position([r.read_i32()?, r.read_i32()?, r.read_i32()?]);
        let velocity = dequantize_velocity([r.read_i16()?, r.read_i16()?, r.read_i16()?]);
        let heading = dequantize_heading(r.read_u16()?);
        let health = r.read_u16()?;
        let flags = EntityFlags(r.read_u16()?);
        Ok(Self {
            kind,
            model,
            position,
            velocity,
            heading,
            health,
            flags,
        })
    }

    /// Mask of fields that differ from `baseline`.
    pub fn diff_mask(&self, baseline: &EntityState) -> u16 {
        let mut mask = 0;
        if self.kind != baseline.kind {
            mask |= FIELD_KIND;
        }
        if self.model != baseline.model {
            mask |= FIELD_MODEL;
        }
        if quantize_position(self.position) != quantize_position(baseline.position) {
            mask |= FIELD_POSITION;
        }
        if quantize_velocity(self.velocity) != quantize_velocity(baseline.velocity) {
            mask |= FIELD_VELOCITY;
        }
        if quantize_heading(self.heading) != quantize_heading(baseline.heading) {
            mask |= FIELD_HEADING;
        }
        if self.health != baseline.health {
            mask |= FIELD_HEALTH;
        }
        if self.flags != baseline.flags {
            mask |= FIELD_FLAGS;
        }
        mask
    }

    /// Writes only the fields selected by `mask` (no mask itself).
    pub fn write_fields(&self, mask: u16, w: &mut Writer) {
        if mask & FIELD_KIND != 0 {
            w.write_u8(self.kind.as_u8());
        }
        if mask & FIELD_MODEL != 0 {
            w.write_varint(self.model);
        }
        if mask & FIELD_POSITION != 0 {
            for v in quantize_position(self.position) {
                w.write_i32(v);
            }
        }
        if mask & FIELD_VELOCITY != 0 {
            for c in quantize_velocity(self.velocity) {
                w.write_i16(c);
            }
        }
        if mask & FIELD_HEADING != 0 {
            w.write_u16(quantize_heading(self.heading));
        }
        if mask & FIELD_HEALTH != 0 {
            w.write_u16(self.health);
        }
        if mask & FIELD_FLAGS != 0 {
            w.write_u16(self.flags.0);
        }
    }

    /// Reads the fields selected by `mask` into a default state.
    pub fn decode_fields(mask: u16, r: &mut Reader<'_>) -> Result<Self, NetError> {
        let mut state = EntityState::default();
        if mask & FIELD_KIND != 0 {
            state.kind = EntityKind::from_u8(r.read_u8()?)?;
        }
        if mask & FIELD_MODEL != 0 {
            state.model = r.read_varint()?;
        }
        if mask & FIELD_POSITION != 0 {
            state.position = dequantize_position([r.read_i32()?, r.read_i32()?, r.read_i32()?]);
        }
        if mask & FIELD_VELOCITY != 0 {
            state.velocity = dequantize_velocity([r.read_i16()?, r.read_i16()?, r.read_i16()?]);
        }
        if mask & FIELD_HEADING != 0 {
            state.heading = dequantize_heading(r.read_u16()?);
        }
        if mask & FIELD_HEALTH != 0 {
            state.health = r.read_u16()?;
        }
        if mask & FIELD_FLAGS != 0 {
            state.flags = EntityFlags(r.read_u16()?);
        }
        Ok(state)
    }

    /// Copies only the fields selected by `mask` from `source`.
    pub fn merge_fields(&mut self, source: &EntityState, mask: u16) {
        if mask & FIELD_KIND != 0 {
            self.kind = source.kind;
        }
        if mask & FIELD_MODEL != 0 {
            self.model = source.model;
        }
        if mask & FIELD_POSITION != 0 {
            self.position = source.position;
        }
        if mask & FIELD_VELOCITY != 0 {
            self.velocity = source.velocity;
        }
        if mask & FIELD_HEADING != 0 {
            self.heading = source.heading;
        }
        if mask & FIELD_HEALTH != 0 {
            self.health = source.health;
        }
        if mask & FIELD_FLAGS != 0 {
            self.flags = source.flags;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> EntityState {
        EntityState {
            kind: EntityKind::Vehicle,
            model: 123_456,
            position: Vec3::new(12.25, -3.5, 900.125),
            velocity: Vec3::new(-4.5, 0.25, 33.0),
            heading: 1.234,
            health: 750,
            flags: EntityFlags::default().with(EntityFlags::SIREN_ON),
        }
    }

    #[test]
    fn full_state_roundtrips() {
        let state = sample();
        let mut w = Writer::new();
        state.encode(&mut w);
        let mut r = Reader::new(w.as_slice());
        let decoded = EntityState::decode(&mut r).unwrap();
        assert!(r.is_empty());
        assert_eq!(decoded.kind, state.kind);
        assert_eq!(decoded.model, state.model);
        assert!((decoded.position - state.position).length() < 0.031);
        assert!((decoded.velocity - state.velocity).length() < 0.02);
        assert!((decoded.heading - state.heading).abs() < 1.0e-3);
        assert_eq!(decoded.health, state.health);
        assert_eq!(decoded.flags, state.flags);
    }

    #[test]
    fn quantization_error_is_bounded() {
        let p = Vec3::new(0.49, -12.99, 1234.567);
        let q = dequantize_position(quantize_position(p));
        assert!((q - p).length() <= 0.031);
    }

    #[test]
    fn delta_roundtrips_only_changed_fields() {
        let old = sample();
        let new = EntityState {
            position: Vec3::new(0.0, 1.0, 2.0),
            health: 10,
            ..old
        };
        let mask = new.diff_mask(&old);
        assert_eq!(mask, FIELD_POSITION | FIELD_HEALTH);

        let mut w = Writer::new();
        new.write_fields(mask, &mut w);
        let mut r = Reader::new(w.as_slice());
        let partial = EntityState::decode_fields(mask, &mut r).unwrap();

        let mut merged = old;
        merged.merge_fields(&partial, mask);
        assert_eq!(merged.health, 10);
        assert!((merged.position - new.position).length() < 0.03);
        assert_eq!(merged.model, old.model);
    }

    #[test]
    fn heading_wraps() {
        let a = quantize_heading(-0.1);
        let b = quantize_heading(std::f32::consts::TAU - 0.1);
        assert!((a as i32 - b as i32).abs() <= 1);
    }
}
