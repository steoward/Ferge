use std::ops::Deref;

use ow_math::Vec3;

/// Largest cone half-angle, in degrees: 180° is the whole sphere.
const MAX_CONE_ANGLE: f32 = 180.0;

/// A finite value, or `fallback` for NaN and the infinities.
fn finite_or(value: f32, fallback: f32) -> f32 {
    if value.is_finite() {
        value
    } else {
        fallback
    }
}

/// Clamps to `[0, hi]`, mapping NaN to 0 and `+inf` to `hi`.
///
/// The comparison form is deliberate: `f32::clamp` propagates NaN.
fn bounded(value: f32, hi: f32) -> f32 {
    if value > 0.0 {
        value.min(hi)
    } else {
        0.0
    }
}

/// Non-negative finite value: NaN and the infinities become 0.
fn non_negative(value: f32) -> f32 {
    finite_or(value, 0.0).max(0.0)
}

/// Per-component [`finite_or`] towards `fallback`.
fn finite_vec3(value: Vec3, fallback: Vec3) -> Vec3 {
    Vec3::new(
        finite_or(value.x, fallback.x),
        finite_or(value.y, fallback.y),
        finite_or(value.z, fallback.z),
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum LightType {
    Directional,
    Point,
    Spot,
    Area,
}

/// The parameters of a [`Light`], readable through [`Deref`].
///
/// The fields stay public for reading (`light.intensity` keeps working), but
/// [`Light`] implements only [`Deref`], never [`std::ops::DerefMut`], so a
/// direct assignment such as `light.intensity = ...` does not compile. All
/// mutation goes through the [`Light`] builders, which re-apply the
/// sanitising invariants and cannot be bypassed:
///
/// ```compile_fail
/// use ow_render::{Light, LightType};
/// let mut light = Light::new("sun", LightType::Directional);
/// light.intensity = f32::NAN;
/// ```
#[derive(Debug, Clone)]
pub struct LightParams {
    pub name: String,
    pub light_type: LightType,
    pub position: Vec3,
    pub direction: Vec3,
    pub color: Vec3,
    pub intensity: f32,
    pub range: f32,
    pub inner_cone_angle: f32,
    pub outer_cone_angle: f32,
    pub cast_shadows: bool,
    pub shadow_map_size: u32,
    pub shadow_bias: f32,
    pub enabled: bool,
}

/// A sanitised light source.
///
/// Parameters are exposed read-only through [`Deref`] to [`LightParams`];
/// construct and change them with [`Light::new`] and the `with_*` builders.
#[derive(Debug, Clone)]
pub struct Light {
    params: LightParams,
}

impl Deref for Light {
    type Target = LightParams;

    fn deref(&self) -> &LightParams {
        &self.params
    }
}

impl Light {
    pub fn new(name: impl Into<String>, light_type: LightType) -> Self {
        Self {
            params: LightParams {
                name: name.into(),
                light_type,
                position: Vec3::ZERO,
                direction: Vec3::FORWARD,
                color: Vec3::ONE,
                intensity: 1.0,
                range: 10.0,
                inner_cone_angle: 30.0,
                outer_cone_angle: 45.0,
                cast_shadows: false,
                shadow_map_size: 1024,
                shadow_bias: 0.005,
                enabled: true,
            },
        }
    }

    pub fn with_position(mut self, position: Vec3) -> Self {
        self.params.position = finite_vec3(position, Vec3::ZERO);
        self
    }

    /// Sets the light axis. Non-finite and zero directions fall back to
    /// [`Vec3::FORWARD`] so downstream normalisation never yields NaN.
    ///
    /// A non-finite component rejects the whole vector: filling it from
    /// `FORWARD` component-wise would keep the other components and drop the
    /// bad one, silently turning `(1, NaN, 0)` into the never-authored
    /// `(1, 0, 0)`.
    pub fn with_direction(mut self, direction: Vec3) -> Self {
        // One bad component rejects the whole vector: filling it from the
        // fallback component-wise would invent an axis that was never authored.
        let direction = if direction.x.is_finite()
            && direction.y.is_finite()
            && direction.z.is_finite()
        {
            direction
        } else {
            Vec3::FORWARD
        };
        let normalized = direction.normalize();
        self.params.direction = if normalized.length() > 0.0 {
            normalized
        } else {
            Vec3::FORWARD
        };
        self
    }

    /// Sets the radiance colour. Negative and non-finite channels are dropped:
    /// a light must not remove energy from the scene.
    pub fn with_color(mut self, color: Vec3) -> Self {
        self.params.color = Vec3::new(
            non_negative(color.x),
            non_negative(color.y),
            non_negative(color.z),
        );
        self
    }

    /// Sets the intensity. Negative and non-finite values are clamped to 0.
    pub fn with_intensity(mut self, intensity: f32) -> Self {
        self.params.intensity = non_negative(intensity);
        self
    }

    /// Sets the influence radius. Negative and non-finite values are clamped
    /// to 0, which disables the light's attenuation term.
    pub fn with_range(mut self, range: f32) -> Self {
        self.params.range = non_negative(range);
        self
    }

    /// Sets the spot cone half-angles in degrees.
    ///
    /// Non-finite angles fall back to the defaults (30°/45°), both are clamped
    /// to `[0, 180]`, and the inner angle is kept at or below the outer one.
    pub fn with_cone_angles(mut self, inner: f32, outer: f32) -> Self {
        let outer = bounded(finite_or(outer, 45.0), MAX_CONE_ANGLE);
        let inner = bounded(finite_or(inner, 30.0), MAX_CONE_ANGLE);
        self.params.outer_cone_angle = outer;
        self.params.inner_cone_angle = inner.min(outer);
        self
    }

    pub fn with_shadows(mut self, cast_shadows: bool) -> Self {
        self.params.cast_shadows = cast_shadows;
        self
    }

    /// Sets the shadow map resolution. Zero is promoted to 1 so the shadow
    /// pass never allocates an empty target.
    pub fn with_shadow_map_size(mut self, size: u32) -> Self {
        self.params.shadow_map_size = size.max(1);
        self
    }

    /// Sets the depth bias in shadow-map depth units. Negative and non-finite
    /// values are clamped to 0.
    pub fn with_shadow_bias(mut self, bias: f32) -> Self {
        self.params.shadow_bias = non_negative(bias);
        self
    }

    pub fn with_enabled(mut self, enabled: bool) -> Self {
        self.params.enabled = enabled;
        self
    }
}

pub type DirectionalLight = Light;
pub type PointLight = Light;
pub type SpotLight = Light;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn non_finite_light_parameters_are_sanitized() {
        let light = Light::new("bad", LightType::Point)
            .with_position(Vec3::new(f32::NAN, 1.0, f32::INFINITY))
            .with_direction(Vec3::new(f32::NAN, 0.0, 0.0))
            .with_color(Vec3::new(f32::NAN, -1.0, f32::INFINITY))
            .with_intensity(f32::NAN)
            .with_range(-4.0)
            .with_cone_angles(f32::NAN, f32::INFINITY)
            .with_shadow_map_size(0)
            .with_shadow_bias(f32::NAN);

        assert_eq!(light.position, Vec3::new(0.0, 1.0, 0.0));
        assert_eq!(light.direction, Vec3::FORWARD);
        assert_eq!(light.color, Vec3::ZERO);
        assert_eq!(light.intensity, 0.0);
        assert_eq!(light.range, 0.0);
        assert_eq!(light.inner_cone_angle, 30.0);
        assert_eq!(light.outer_cone_angle, 45.0);
        assert_eq!(light.shadow_map_size, 1);
        assert_eq!(light.shadow_bias, 0.0);
    }

    #[test]
    fn degenerate_axis_and_inverted_cone_are_repaired() {
        let light = Light::new("spot", LightType::Spot)
            .with_direction(Vec3::ZERO)
            .with_cone_angles(170.0, 20.0)
            .with_cone_angles(-5.0, 400.0);

        assert_eq!(light.direction, Vec3::FORWARD);
        assert_eq!(light.inner_cone_angle, 0.0);
        assert_eq!(light.outer_cone_angle, MAX_CONE_ANGLE);
    }

    #[test]
    fn finite_light_parameters_are_preserved() {
        let direction = Vec3::new(0.0, -2.0, 0.0);
        let light = Light::new("sun", LightType::Directional)
            .with_position(Vec3::new(1.0, 2.0, 3.0))
            .with_direction(direction)
            .with_color(Vec3::new(0.25, 1.5, 2.0))
            .with_intensity(2.0)
            .with_range(12.0)
            .with_cone_angles(20.0, 35.0)
            .with_shadow_map_size(512)
            .with_shadow_bias(0.01);

        assert_eq!(light.position, Vec3::new(1.0, 2.0, 3.0));
        assert_eq!(light.direction, Vec3::new(0.0, -1.0, 0.0));
        assert_eq!(light.color, Vec3::new(0.25, 1.5, 2.0));
        assert_eq!(light.intensity, 2.0);
        assert_eq!(light.range, 12.0);
        assert_eq!(light.inner_cone_angle, 20.0);
        assert_eq!(light.outer_cone_angle, 35.0);
        assert_eq!(light.shadow_map_size, 512);
        assert_eq!(light.shadow_bias, 0.01);
    }

    /// A direction with one bad component must fall back as a whole.
    ///
    /// The per-component fallback used to keep the finite components and fill
    /// only the bad one from `FORWARD`, silently turning `(1, NaN, 0)` into
    /// `(1, 0, 0)` instead of a clean fallback.
    #[test]
    fn a_partially_non_finite_direction_falls_back_whole() {
        for (direction, label) in [
            (Vec3::new(1.0, f32::NAN, 0.0), "NaN y"),
            (Vec3::new(f32::INFINITY, 0.0, 0.0), "infinite x"),
            (Vec3::new(0.0, 0.0, f32::NEG_INFINITY), "negative infinite z"),
        ] {
            let light = Light::new("mixed", LightType::Spot).with_direction(direction);
            assert_eq!(
                light.direction,
                Vec3::FORWARD,
                "a {label} direction must fall back whole, not per component"
            );
        }
        // A fully finite direction is still normalised exactly as authored.
        let light = Light::new("ok", LightType::Spot).with_direction(Vec3::new(0.0, -2.0, 0.0));
        assert_eq!(light.direction, Vec3::new(0.0, -1.0, 0.0));
    }

    #[test]
    fn light_parameters_are_read_only_through_the_params_view() {
        let light = Light::new("lamp", LightType::Point).with_intensity(2.0);
        // The params view is readable (and the only public access path)...
        let params: &LightParams = &light;
        assert_eq!(params.intensity, 2.0);
        assert_eq!(params.name, "lamp");
        // ...so a hostile value can only enter through a builder, which
        // re-applies the sanitising invariant.
        let repaired = light.with_intensity(f32::INFINITY);
        assert_eq!(repaired.intensity, 0.0);
    }

    // ------------------------------------------------------------------
    // light-model: deterministic model check of the builder contract
    // ------------------------------------------------------------------

    use std::collections::HashMap;

    /// Deterministic xorshift32 used by the model check.
    struct XorShift32(u32);

    impl XorShift32 {
        fn new(seed: u32) -> Self {
            Self(if seed == 0 { 0x9E37_79B9 } else { seed })
        }

        fn next_u32(&mut self) -> u32 {
            let mut x = self.0;
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            self.0 = x;
            x
        }

        /// Uniform in `[0, 1)`.
        fn unit(&mut self) -> f32 {
            (self.next_u32() >> 8) as f32 * (1.0 / (1u32 << 24) as f32)
        }

        fn range(&mut self, lo: f32, hi: f32) -> f32 {
            lo + (hi - lo) * self.unit()
        }

        fn pick(&mut self, values: &[f32]) -> f32 {
            values[(self.next_u32() as usize) % values.len()]
        }
    }

    /// Values a hostile caller can feed an `f32` builder: both signed zeros,
    /// subnormals, huge and tiny magnitudes, the cone boundaries, both
    /// infinities and NaN.
    const HOSTILE_F32: &[f32] = &[
        0.0,
        -0.0,
        1.0,
        -1.0,
        0.5,
        2.0,
        10.0,
        f32::MIN_POSITIVE,
        -f32::MIN_POSITIVE,
        f32::from_bits(1),
        -f32::from_bits(1),
        f32::EPSILON,
        1.0e-30,
        -1.0e-30,
        1.0e30,
        -1.0e30,
        1.0e38,
        -1.0e38,
        f32::MAX,
        -f32::MAX,
        f32::INFINITY,
        f32::NEG_INFINITY,
        f32::NAN,
        30.0,
        45.0,
        180.0,
        -180.0,
        360.0,
    ];

    /// Tied values: a few distinct magnitudes so random lights collide often
    /// (equal positions, ranges and angles).
    const TIED_F32: &[f32] = &[0.0, 1.0, 2.0, 10.0];

    /// One hostile `f32`: a curated edge value, a tied value, a log-uniform
    /// magnitude spanning subnormals to `f32::MAX`, or an ordinary number.
    fn hostile_f32(rng: &mut XorShift32) -> f32 {
        match rng.next_u32() % 4 {
            0 => rng.pick(HOSTILE_F32),
            1 => rng.pick(TIED_F32),
            2 => {
                let magnitude = 10.0f32.powf(rng.range(-38.0, 38.0));
                if (rng.next_u32() & 1) == 0 {
                    magnitude
                } else {
                    -magnitude
                }
            }
            _ => rng.range(-4.0, 4.0),
        }
    }

    fn hostile_vec3(rng: &mut XorShift32) -> Vec3 {
        Vec3::new(hostile_f32(rng), hostile_f32(rng), hostile_f32(rng))
    }

    /// Independent reference model of the documented builder contract.
    ///
    /// Written from the doc comments and computed in f64 where the production
    /// code does f32 arithmetic, without calling the production helpers, so a
    /// bug in `finite_or`/`bounded`/`normalize` usage cannot hide behind the
    /// same code.
    #[derive(Clone, Debug)]
    struct ModelLight {
        position: Vec3,
        direction: Vec3,
        direction_is_fallback: bool,
        color: Vec3,
        intensity: f32,
        range: f32,
        inner_cone_angle: f32,
        outer_cone_angle: f32,
        cast_shadows: bool,
        shadow_map_size: u32,
        shadow_bias: f32,
        enabled: bool,
    }

    impl ModelLight {
        fn new() -> Self {
            Self {
                position: Vec3::ZERO,
                direction: Vec3::FORWARD,
                direction_is_fallback: false,
                color: Vec3::ONE,
                intensity: 1.0,
                range: 10.0,
                inner_cone_angle: 30.0,
                outer_cone_angle: 45.0,
                cast_shadows: false,
                shadow_map_size: 1024,
                shadow_bias: 0.005,
                enabled: true,
            }
        }

        /// The documented rule for one position component: finite as
        /// authored, otherwise zero.
        fn finite(value: f32) -> f32 {
            if value.is_finite() {
                value
            } else {
                0.0
            }
        }

        /// The documented rule for radiance-like parameters: finite and
        /// non-negative as authored, otherwise zero.
        fn non_negative(value: f32) -> f32 {
            if value.is_finite() && value > 0.0 {
                value
            } else {
                0.0
            }
        }

        /// The documented axis rule: a non-finite or zero direction becomes
        /// `FORWARD`, everything else is the unit vector. Returns
        /// `(direction, is_fallback)`.
        fn direction(value: Vec3) -> (Vec3, bool) {
            let finite = value.x.is_finite() && value.y.is_finite() && value.z.is_finite();
            let (x, y, z) = (value.x as f64, value.y as f64, value.z as f64);
            let length = x.hypot(y).hypot(z);
            if !finite || length == 0.0 {
                (Vec3::FORWARD, true)
            } else {
                (
                    Vec3::new(
                        (x / length) as f32,
                        (y / length) as f32,
                        (z / length) as f32,
                    ),
                    false,
                )
            }
        }

        /// The documented cone repair: non-finite angles use the 30°/45°
        /// defaults, both are clamped to `[0, 180]`, and inner stays at or
        /// below outer. Returns `(inner, outer)`.
        fn cone_angles(inner: f32, outer: f32) -> (f32, f32) {
            let hi = MAX_CONE_ANGLE as f64;
            let outer = if outer.is_finite() {
                (outer as f64).clamp(0.0, hi) as f32
            } else {
                45.0
            };
            let inner = if inner.is_finite() {
                (inner as f64).clamp(0.0, hi) as f32
            } else {
                30.0
            };
            (inner.min(outer), outer)
        }
    }

    #[derive(Clone, Copy, Debug)]
    enum Op {
        Position(Vec3),
        Direction(Vec3),
        Color(Vec3),
        Intensity(f32),
        Range(f32),
        ConeAngles { inner: f32, outer: f32 },
        Shadows(bool),
        ShadowMapSize(u32),
        ShadowBias(f32),
        Enabled(bool),
    }

    fn random_op(rng: &mut XorShift32) -> Op {
        const SHADOW_SIZES: &[u32] = &[0, 1, 2, 1024, 4096, u32::MAX];
        match rng.next_u32() % 10 {
            0 => Op::Position(hostile_vec3(rng)),
            1 => Op::Direction(hostile_vec3(rng)),
            2 => Op::Color(hostile_vec3(rng)),
            3 => Op::Intensity(hostile_f32(rng)),
            4 => Op::Range(hostile_f32(rng)),
            5 => Op::ConeAngles {
                inner: hostile_f32(rng),
                outer: hostile_f32(rng),
            },
            6 => Op::Shadows((rng.next_u32() & 1) == 1),
            7 => Op::ShadowMapSize(SHADOW_SIZES[(rng.next_u32() as usize) % SHADOW_SIZES.len()]),
            8 => Op::ShadowBias(hostile_f32(rng)),
            _ => Op::Enabled((rng.next_u32() & 1) == 1),
        }
    }

    /// Counters for the sweep summary (reported in the package report).
    #[derive(Default)]
    struct Sweep {
        cases: u32,
        empty_sets: u32,
        full_sets: u32,
        lights: u32,
        steps: u32,
        position_writes: u32,
        direction_writes: u32,
        direction_fallbacks: u32,
        color_writes: u32,
        intensity_writes: u32,
        range_writes: u32,
        cone_writes: u32,
        cone_fallbacks: u32,
        shadow_writes: u32,
        shadow_size_writes: u32,
        bias_writes: u32,
        enabled_writes: u32,
        non_finite_inputs: u32,
    }

    impl Sweep {
        fn note(&mut self, value: f32) {
            if !value.is_finite() {
                self.non_finite_inputs += 1;
            }
        }

        fn note_vec(&mut self, value: Vec3) {
            self.note(value.x);
            self.note(value.y);
            self.note(value.z);
        }
    }

    /// Applies one builder to the light and the same operation to the model.
    fn apply(light: Light, model: &mut ModelLight, op: Op, sweep: &mut Sweep) -> Light {
        match op {
            Op::Position(value) => {
                sweep.position_writes += 1;
                sweep.note_vec(value);
                model.position = Vec3::new(
                    ModelLight::finite(value.x),
                    ModelLight::finite(value.y),
                    ModelLight::finite(value.z),
                );
                light.with_position(value)
            }
            Op::Direction(value) => {
                sweep.direction_writes += 1;
                sweep.note_vec(value);
                let (direction, fallback) = ModelLight::direction(value);
                model.direction = direction;
                model.direction_is_fallback = fallback;
                if fallback {
                    sweep.direction_fallbacks += 1;
                }
                light.with_direction(value)
            }
            Op::Color(value) => {
                sweep.color_writes += 1;
                sweep.note_vec(value);
                model.color = Vec3::new(
                    ModelLight::non_negative(value.x),
                    ModelLight::non_negative(value.y),
                    ModelLight::non_negative(value.z),
                );
                light.with_color(value)
            }
            Op::Intensity(value) => {
                sweep.intensity_writes += 1;
                sweep.note(value);
                model.intensity = ModelLight::non_negative(value);
                light.with_intensity(value)
            }
            Op::Range(value) => {
                sweep.range_writes += 1;
                sweep.note(value);
                model.range = ModelLight::non_negative(value);
                light.with_range(value)
            }
            Op::ConeAngles { inner, outer } => {
                sweep.cone_writes += 1;
                sweep.note(inner);
                sweep.note(outer);
                if !inner.is_finite() || !outer.is_finite() {
                    sweep.cone_fallbacks += 1;
                }
                let (model_inner, model_outer) = ModelLight::cone_angles(inner, outer);
                model.inner_cone_angle = model_inner;
                model.outer_cone_angle = model_outer;
                light.with_cone_angles(inner, outer)
            }
            Op::Shadows(value) => {
                sweep.shadow_writes += 1;
                model.cast_shadows = value;
                light.with_shadows(value)
            }
            Op::ShadowMapSize(value) => {
                sweep.shadow_size_writes += 1;
                model.shadow_map_size = value.max(1);
                light.with_shadow_map_size(value)
            }
            Op::ShadowBias(value) => {
                sweep.bias_writes += 1;
                sweep.note(value);
                model.shadow_bias = ModelLight::non_negative(value);
                light.with_shadow_bias(value)
            }
            Op::Enabled(value) => {
                sweep.enabled_writes += 1;
                model.enabled = value;
                light.with_enabled(value)
            }
        }
    }

    fn all_finite(value: Vec3) -> bool {
        value.x.is_finite() && value.y.is_finite() && value.z.is_finite()
    }

    /// Every documented output invariant, independent of the model.
    fn assert_invariants(light: &Light, context: &str) {
        assert!(
            all_finite(light.position),
            "{context}: position {:?}",
            light.position
        );
        assert!(
            all_finite(light.direction),
            "{context}: direction {:?}",
            light.direction
        );
        assert!(
            light.direction.length() > 0.0,
            "{context}: direction must not be zero"
        );
        assert!(
            all_finite(light.color),
            "{context}: color {:?}",
            light.color
        );
        assert!(
            light.color.x >= 0.0 && light.color.y >= 0.0 && light.color.z >= 0.0,
            "{context}: color must not remove energy: {:?}",
            light.color
        );
        assert!(
            light.intensity.is_finite() && light.intensity >= 0.0,
            "{context}: intensity {}",
            light.intensity
        );
        assert!(
            light.range.is_finite() && light.range >= 0.0,
            "{context}: range {}",
            light.range
        );
        assert!(
            light.inner_cone_angle.is_finite(),
            "{context}: inner cone {}",
            light.inner_cone_angle
        );
        assert!(
            light.outer_cone_angle.is_finite(),
            "{context}: outer cone {}",
            light.outer_cone_angle
        );
        assert!(
            (0.0..=MAX_CONE_ANGLE).contains(&light.inner_cone_angle),
            "{context}: inner cone {} outside 0..=180",
            light.inner_cone_angle
        );
        assert!(
            (0.0..=MAX_CONE_ANGLE).contains(&light.outer_cone_angle),
            "{context}: outer cone {} outside 0..=180",
            light.outer_cone_angle
        );
        assert!(
            light.inner_cone_angle <= light.outer_cone_angle,
            "{context}: inner {} > outer {}",
            light.inner_cone_angle,
            light.outer_cone_angle
        );
        assert!(
            light.shadow_map_size >= 1,
            "{context}: shadow map size {}",
            light.shadow_map_size
        );
        assert!(
            light.shadow_bias.is_finite() && light.shadow_bias >= 0.0,
            "{context}: shadow bias {}",
            light.shadow_bias
        );
    }

    fn assert_matches(light: &Light, model: &ModelLight, context: &str) {
        assert_eq!(light.position, model.position, "{context}: position");
        if model.direction_is_fallback {
            assert_eq!(
                light.direction,
                Vec3::FORWARD,
                "{context}: direction fallback"
            );
        } else {
            let (actual, expected) = (light.direction, model.direction);
            for (a, e, axis) in [
                (actual.x, expected.x, "x"),
                (actual.y, expected.y, "y"),
                (actual.z, expected.z, "z"),
            ] {
                assert!(
                    a.is_finite() && (a - e).abs() <= 1.0e-6,
                    "{context}: direction {axis} {a} vs reference {e}"
                );
            }
        }
        assert_eq!(light.color, model.color, "{context}: color");
        assert_eq!(light.intensity, model.intensity, "{context}: intensity");
        assert_eq!(light.range, model.range, "{context}: range");
        assert_eq!(
            light.inner_cone_angle, model.inner_cone_angle,
            "{context}: inner cone"
        );
        assert_eq!(
            light.outer_cone_angle, model.outer_cone_angle,
            "{context}: outer cone"
        );
        assert_eq!(
            light.cast_shadows, model.cast_shadows,
            "{context}: cast_shadows"
        );
        assert_eq!(
            light.shadow_map_size, model.shadow_map_size,
            "{context}: shadow map size"
        );
        assert_eq!(
            light.shadow_bias, model.shadow_bias,
            "{context}: shadow bias"
        );
        assert_eq!(light.enabled, model.enabled, "{context}: enabled");
    }

    /// Every observable scalar as raw bits, so determinism is checked exactly
    /// (signed zeros included).
    fn light_bits(light: &Light) -> Vec<u32> {
        vec![
            light.light_type as u32,
            light.position.x.to_bits(),
            light.position.y.to_bits(),
            light.position.z.to_bits(),
            light.direction.x.to_bits(),
            light.direction.y.to_bits(),
            light.direction.z.to_bits(),
            light.color.x.to_bits(),
            light.color.y.to_bits(),
            light.color.z.to_bits(),
            light.intensity.to_bits(),
            light.range.to_bits(),
            light.inner_cone_angle.to_bits(),
            light.outer_cone_angle.to_bits(),
            light.cast_shadows as u32,
            light.shadow_map_size,
            light.shadow_bias.to_bits(),
            light.enabled as u32,
        ]
    }

    fn assert_bits_equal(actual: &Light, expected: &Light, context: &str) {
        assert_eq!(actual.name, expected.name, "{context}: name");
        assert_eq!(
            light_bits(actual),
            light_bits(expected),
            "{context}: values differ bit-wise"
        );
    }

    fn sorted_map_bits(map: &HashMap<usize, Light>) -> Vec<(usize, Vec<u32>)> {
        let mut entries: Vec<(usize, Vec<u32>)> = map
            .iter()
            .map(|(&index, light)| (index, light_bits(light)))
            .collect();
        entries.sort_unstable_by_key(|(index, _)| *index);
        entries
    }

    /// light-model: deterministic model check of the builders.
    ///
    /// Random light sets (0..=20 lights) get random sequences of every
    /// builder with hostile inputs (non-finite, subnormal, huge, tied). After
    /// every step the light must equal the independent reference model and
    /// satisfy the documented invariants. The same op sequence is replayed
    /// from scratch and must be bit-identical, and the final set read back
    /// through two arbitrarily seeded `HashMap`s must not change (keys sorted
    /// before comparing).
    #[test]
    fn builder_model_check_matches_the_reference_over_random_light_sets() {
        const CASES: u32 = 128;
        const MAX_LIGHTS: usize = 20;
        const STEPS: u32 = 6;

        let mut rng = XorShift32::new(0x11A6_B7E1);
        let mut sweep = Sweep::default();
        for case in 0..CASES {
            sweep.cases += 1;
            let light_count = (rng.next_u32() as usize) % (MAX_LIGHTS + 1);
            if light_count == 0 {
                sweep.empty_sets += 1;
            }
            if light_count == MAX_LIGHTS {
                sweep.full_sets += 1;
            }
            let mut final_lights = Vec::with_capacity(light_count);
            for index in 0..light_count {
                sweep.lights += 1;
                let light_type = match rng.next_u32() % 4 {
                    0 => LightType::Directional,
                    1 => LightType::Point,
                    2 => LightType::Spot,
                    _ => LightType::Area,
                };
                let name = format!("light {case}/{index}");
                let mut light = Light::new(name.clone(), light_type);
                let mut model = ModelLight::new();
                assert_matches(&light, &model, "constructor defaults");
                assert_invariants(&light, "constructor defaults");
                let mut ops = Vec::with_capacity(STEPS as usize);
                for step in 0..STEPS {
                    let op = random_op(&mut rng);
                    ops.push(op);
                    sweep.steps += 1;
                    light = apply(light, &mut model, op, &mut sweep);
                    let context = format!("case {case} light {index} step {step} {op:?}");
                    assert_matches(&light, &model, &context);
                    assert_invariants(&light, &context);
                }
                // Replaying the same ops from a fresh light must be
                // bit-identical: no hidden state, no map iteration.
                let mut replay = Light::new(name, light_type);
                let mut replay_model = ModelLight::new();
                let mut replay_sweep = Sweep::default();
                for op in &ops {
                    replay = apply(replay, &mut replay_model, *op, &mut replay_sweep);
                }
                assert_bits_equal(&light, &replay, "replay");
                final_lights.push(light);
            }
            // Two maps get different RandomState seeds in one process; after
            // sorting by key their contents must be identical.
            let mut first: HashMap<usize, Light> = HashMap::new();
            let mut second: HashMap<usize, Light> = HashMap::new();
            for (index, light) in final_lights.iter().enumerate() {
                first.insert(index, light.clone());
                second.insert(index, light.clone());
            }
            assert_eq!(
                sorted_map_bits(&first),
                sorted_map_bits(&second),
                "case {case}: HashMap seed order"
            );
        }
        println!(
            "light model check: {} cases ({} empty, {} at the 20-light max), {} lights, \
             {} builder steps, {} non-finite inputs; writes: {} position, {} direction \
             ({} fallbacks), {} colour, {} intensity, {} range, {} cone ({} fallbacks), \
             {} shadow, {} shadow size, {} bias, {} enabled",
            sweep.cases,
            sweep.empty_sets,
            sweep.full_sets,
            sweep.lights,
            sweep.steps,
            sweep.non_finite_inputs,
            sweep.position_writes,
            sweep.direction_writes,
            sweep.direction_fallbacks,
            sweep.color_writes,
            sweep.intensity_writes,
            sweep.range_writes,
            sweep.cone_writes,
            sweep.cone_fallbacks,
            sweep.shadow_writes,
            sweep.shadow_size_writes,
            sweep.bias_writes,
            sweep.enabled_writes,
        );
    }

    /// The fields one builder owns must satisfy their invariant whatever the
    /// light held before the call.
    fn assert_owned_is_sanitised(light: &Light, op: Op, context: &str) {
        match op {
            Op::Position(_) => assert!(
                all_finite(light.position),
                "{context}: position {:?}",
                light.position
            ),
            Op::Direction(_) => {
                assert!(
                    all_finite(light.direction),
                    "{context}: direction {:?}",
                    light.direction
                );
                assert!(light.direction.length() > 0.0, "{context}: zero direction");
            }
            Op::Color(_) => assert!(
                all_finite(light.color)
                    && light.color.x >= 0.0
                    && light.color.y >= 0.0
                    && light.color.z >= 0.0,
                "{context}: color {:?}",
                light.color
            ),
            Op::Intensity(_) => assert!(
                light.intensity.is_finite() && light.intensity >= 0.0,
                "{context}: intensity {}",
                light.intensity
            ),
            Op::Range(_) => assert!(
                light.range.is_finite() && light.range >= 0.0,
                "{context}: range {}",
                light.range
            ),
            Op::ConeAngles { .. } => {
                assert!(
                    (0.0..=MAX_CONE_ANGLE).contains(&light.inner_cone_angle),
                    "{context}: inner {}",
                    light.inner_cone_angle
                );
                assert!(
                    (0.0..=MAX_CONE_ANGLE).contains(&light.outer_cone_angle),
                    "{context}: outer {}",
                    light.outer_cone_angle
                );
                assert!(
                    light.inner_cone_angle <= light.outer_cone_angle,
                    "{context}: inner {} > outer {}",
                    light.inner_cone_angle,
                    light.outer_cone_angle
                );
            }
            Op::ShadowMapSize(_) => assert!(
                light.shadow_map_size >= 1,
                "{context}: shadow map size {}",
                light.shadow_map_size
            ),
            Op::ShadowBias(_) => assert!(
                light.shadow_bias.is_finite() && light.shadow_bias >= 0.0,
                "{context}: shadow bias {}",
                light.shadow_bias
            ),
            Op::Shadows(value) => assert_eq!(light.cast_shadows, value, "{context}"),
            Op::Enabled(value) => assert_eq!(light.enabled, value, "{context}"),
        }
    }

    /// `LightParams` fields are public but only reachable through `&` (the
    /// compile-fail doc on `Light` pins that a caller cannot assign). Even so,
    /// no builder may trust the current field values: from a light whose whole
    /// parameter block was corrupted, each builder must re-establish the
    /// invariant of the fields it owns, and the full builder chain must
    /// produce a fully sanitised light.
    #[test]
    fn hostile_field_mutations_are_repaired_by_the_owning_builders() {
        fn hostile() -> Light {
            let mut light = Light::new("hostile", LightType::Spot);
            light.params.position = Vec3::new(f32::NAN, f32::INFINITY, f32::NEG_INFINITY);
            light.params.direction = Vec3::new(f32::NAN, 0.0, 0.0);
            light.params.color = Vec3::new(-1.0, f32::NAN, f32::INFINITY);
            light.params.intensity = f32::NAN;
            light.params.range = -5.0;
            light.params.inner_cone_angle = f32::INFINITY;
            light.params.outer_cone_angle = f32::NAN;
            light.params.shadow_map_size = 0;
            light.params.shadow_bias = f32::NEG_INFINITY;
            light
        }

        let ops = [
            Op::Position(Vec3::new(f32::INFINITY, 2.0, f32::NAN)),
            Op::Direction(Vec3::new(f32::NAN, 1.0, 0.0)),
            Op::Color(Vec3::new(-1.0, f32::NAN, 3.0)),
            Op::Intensity(f32::NAN),
            Op::Range(-2.0),
            Op::ConeAngles {
                inner: f32::NAN,
                outer: f32::INFINITY,
            },
            Op::ShadowMapSize(0),
            Op::ShadowBias(f32::NAN),
            Op::Shadows(true),
            Op::Enabled(false),
        ];
        let mut model = ModelLight::new();
        let mut sweep = Sweep::default();
        let mut light = hostile();
        for op in ops {
            light = apply(light, &mut model, op, &mut sweep);
            assert_owned_is_sanitised(&light, op, &format!("hostile repair {op:?}"));
        }
        assert_matches(&light, &model, "hostile repair chain");
        assert_invariants(&light, "hostile repair chain");
    }
}
