//! Quantized entity state and field-level deltas.
//!
//! Quantization policy: every quantizer is total and deterministic. Finite
//! values are scaled, rounded half away from zero and saturated at the wire
//! range, so a finite input always maps to a bounded integer code. Non-finite
//! components (NaN, `+inf`, `-inf`) have no representable position, velocity
//! or heading and map to the zero code - never to a saturated extreme, which
//! would look like a plausible value. Decoded state is therefore always
//! finite; [`EntityState::is_finite`] lets a caller reject corrupt state
//! before it is encoded.

use ow_math::Vec3;

use crate::serialize::{NetError, Reader, Writer};

/// Position is stored in 1/32 m units: worst-case error 1/64 m (1.6 cm) per
/// component. The `Vec3` round trip is exact up to a code magnitude of
/// `2^24`, i.e. `|position| <= 2^19 m`; beyond that the `f32` result itself
/// loses precision even though the code stays exact.
pub const POSITION_SCALE: f32 = 32.0;
/// Velocity is stored in 1/64 m/s units (range `+-32768/64 m/s`).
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

/// Quantizes one scaled component to an integer code.
///
/// Non-finite input maps to `0` (see the module docs). Scaling happens in
/// `f64`: the `f32` input is exact there, the scale is a power of two and the
/// product cannot overflow, so only the final rounding and saturation decide
/// the result. Finite values outside `min..=max` saturate instead of wrapping.
fn quantize_component(value: f32, scale: f32, min: i32, max: i32) -> i32 {
    if !value.is_finite() {
        return 0;
    }
    let scaled = (value as f64) * (scale as f64);
    scaled.round().clamp(min as f64, max as f64) as i32
}

pub fn quantize_position(p: Vec3) -> [i32; 3] {
    [
        quantize_component(p.x, POSITION_SCALE, i32::MIN, i32::MAX),
        quantize_component(p.y, POSITION_SCALE, i32::MIN, i32::MAX),
        quantize_component(p.z, POSITION_SCALE, i32::MIN, i32::MAX),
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
        quantize_component(v.x, VELOCITY_SCALE, i16::MIN as i32, i16::MAX as i32) as i16,
        quantize_component(v.y, VELOCITY_SCALE, i16::MIN as i32, i16::MAX as i32) as i16,
        quantize_component(v.z, VELOCITY_SCALE, i16::MIN as i32, i16::MAX as i32) as i16,
    ]
}

pub fn dequantize_velocity(q: [i16; 3]) -> Vec3 {
    Vec3::new(
        q[0] as f32 / VELOCITY_SCALE,
        q[1] as f32 / VELOCITY_SCALE,
        q[2] as f32 / VELOCITY_SCALE,
    )
}

/// Quantizes a facing angle (radians) into 1/65536 turn units.
///
/// Finite angles wrap into `0..TAU`, so `-x` and `TAU - x` give the same code
/// and `TAU` is the same as `0`; non-finite angles map to `0`.
pub fn quantize_heading(heading: f32) -> u16 {
    const TAU: f32 = std::f32::consts::TAU;
    if !heading.is_finite() {
        return 0;
    }
    let wrapped = heading.rem_euclid(TAU);
    let scaled = (wrapped as f64 / TAU as f64) * 65536.0;
    // Rounding can reach 65536 for angles just below TAU; the code is a turn,
    // so 65536 is the same angle as 0.
    (scaled.round() as i64).rem_euclid(65536) as u16
}

pub fn dequantize_heading(q: u16) -> f32 {
    q as f32 / 65536.0 * std::f32::consts::TAU
}

impl EntityState {
    /// Whether every floating-point field is finite.
    ///
    /// Encoding is total: non-finite fields are written as their zero code
    /// (see the module docs), so a decoded state is always finite. Callers
    /// that must not silently lose a corrupt state should check this before
    /// encoding.
    pub fn is_finite(&self) -> bool {
        let finite = |v: Vec3| v.x.is_finite() && v.y.is_finite() && v.z.is_finite();
        finite(self.position) && finite(self.velocity) && self.heading.is_finite()
    }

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

    #[test]
    fn non_finite_fields_encode_as_the_zero_code() {
        for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            assert_eq!(
                quantize_position(Vec3::splat(bad)),
                [0, 0, 0],
                "position {bad}"
            );
            assert_eq!(
                quantize_velocity(Vec3::splat(bad)),
                [0, 0, 0],
                "velocity {bad}"
            );
            assert_eq!(quantize_heading(bad), 0, "heading {bad}");
        }
    }

    #[test]
    fn non_finite_state_encodes_to_a_finite_state() {
        let state = EntityState {
            position: Vec3::new(f32::NAN, f32::INFINITY, f32::NEG_INFINITY),
            velocity: Vec3::new(f32::NEG_INFINITY, f32::NAN, f32::INFINITY),
            heading: f32::NAN,
            ..sample()
        };
        assert!(!state.is_finite());

        let mut w = Writer::new();
        state.encode(&mut w);
        let mut r = Reader::new(w.as_slice());
        let decoded = EntityState::decode(&mut r).unwrap();
        assert!(r.is_empty());
        assert!(decoded.is_finite());
        assert_eq!(decoded.position, Vec3::ZERO);
        assert_eq!(decoded.velocity, Vec3::ZERO);
        assert_eq!(decoded.heading, 0.0);

        // Fields that cannot be non-finite are untouched.
        assert_eq!(decoded.kind, state.kind);
        assert_eq!(decoded.model, state.model);
        assert_eq!(decoded.health, state.health);
        assert_eq!(decoded.flags, state.flags);
    }

    #[test]
    fn out_of_range_finite_values_saturate_deterministically() {
        assert_eq!(
            quantize_position(Vec3::new(f32::MAX, -f32::MAX, 1.0)),
            [i32::MAX, i32::MIN, 32]
        );
        assert_eq!(
            quantize_velocity(Vec3::new(f32::MAX, -f32::MAX, 0.0)),
            [i16::MAX, i16::MIN, 0]
        );
        // The extremes decode back to the documented representable limits.
        assert_eq!(
            dequantize_position([i32::MAX; 3]).x,
            i32::MAX as f32 / POSITION_SCALE
        );
        assert_eq!(
            dequantize_position([i32::MIN; 3]).x,
            i32::MIN as f32 / POSITION_SCALE
        );
        assert_eq!(
            dequantize_velocity([i16::MAX; 3]).x,
            i16::MAX as f32 / VELOCITY_SCALE
        );
        assert_eq!(
            dequantize_velocity([i16::MIN; 3]).x,
            i16::MIN as f32 / VELOCITY_SCALE
        );
    }

    #[test]
    fn position_roundtrip_error_is_bounded_across_the_exact_range() {
        // Per component the error is at most half a step (1/64 m). `Vec3` is
        // f32, so this is only exactly meaningful while the i32 code fits
        // f32's 24-bit integer range: |position| <= 2^19 m.
        let exact_limit = 524_288.0;
        for p in [
            Vec3::new(0.49, -12.99, 1234.567),
            Vec3::new(exact_limit, -exact_limit, exact_limit),
            Vec3::new(32_768.001, -65_536.0, 131_072.0),
            Vec3::new(-0.031, 0.031, 0.0),
        ] {
            let q = dequantize_position(quantize_position(p));
            let err = (q - p).length();
            assert!(
                err <= (3.0f32).sqrt() / 64.0 + 1.0e-6,
                "{p:?} -> {q:?} (err {err})"
            );
        }
    }

    #[test]
    fn velocity_roundtrip_error_is_bounded_across_the_representable_range() {
        let limit = i16::MAX as f32 / VELOCITY_SCALE;
        for v in [
            Vec3::new(-4.5, 0.25, 33.0),
            Vec3::new(limit, -limit, 0.0),
            Vec3::new(0.0078, -0.0078, 511.0),
        ] {
            let q = dequantize_velocity(quantize_velocity(v));
            let err = (q - v).length();
            assert!(
                err <= (3.0f32).sqrt() / 128.0 + 1.0e-6,
                "{v:?} -> {q:?} (err {err})"
            );
        }
    }

    #[test]
    fn heading_roundtrip_error_is_bounded_modulo_a_turn() {
        let tau = std::f32::consts::TAU;
        let half_step = tau / 131_072.0;
        for heading in [0.0, -0.1, 1.234, tau - 0.000_01, tau * 0.5, -7.0, 123.456] {
            let q = dequantize_heading(quantize_heading(heading));
            let wrapped = heading.rem_euclid(tau);
            let d = (q - wrapped).abs();
            let err = d.min(tau - d);
            assert!(err <= half_step + 1.0e-5, "{heading} -> {q} (err {err})");
        }
    }

    #[test]
    fn heading_is_periodic() {
        let tau = std::f32::consts::TAU;
        assert_eq!(quantize_heading(0.0), quantize_heading(tau));
        assert_eq!(quantize_heading(-0.1), quantize_heading(tau - 0.1));
    }

    #[test]
    fn negative_zero_quantizes_to_positive_zero() {
        assert_eq!(quantize_position(Vec3::splat(-0.0)), [0, 0, 0]);
        assert_eq!(quantize_velocity(Vec3::splat(-0.0)), [0, 0, 0]);
        assert_eq!(quantize_heading(-0.0), 0);

        let p = dequantize_position(quantize_position(Vec3::splat(-0.0)));
        assert!(p.x.is_sign_positive() && p.y.is_sign_positive() && p.z.is_sign_positive());
    }

    #[test]
    fn delta_mask_compares_the_encoded_representation() {
        let baseline = EntityState::default();
        assert!(baseline.is_finite());

        // Non-finite fields encode as the zero code, so the wire state is
        // unchanged; `is_finite` is what detects the corruption.
        let corrupt = EntityState {
            position: Vec3::splat(f32::NAN),
            velocity: Vec3::splat(f32::INFINITY),
            heading: f32::NEG_INFINITY,
            ..baseline
        };
        assert!(!corrupt.is_finite());
        assert_eq!(corrupt.diff_mask(&baseline), 0);

        // Finite out-of-range values are still a real change.
        let far = EntityState {
            position: Vec3::splat(1.0e30),
            ..baseline
        };
        assert_eq!(far.diff_mask(&baseline), FIELD_POSITION);
    }
}
