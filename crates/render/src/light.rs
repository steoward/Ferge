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

#[derive(Debug, Clone)]
pub struct Light {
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

impl Light {
    pub fn new(name: impl Into<String>, light_type: LightType) -> Self {
        Self {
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
        }
    }

    pub fn with_position(mut self, position: Vec3) -> Self {
        self.position = finite_vec3(position, Vec3::ZERO);
        self
    }

    /// Sets the light axis. Non-finite and zero directions fall back to
    /// [`Vec3::FORWARD`] so downstream normalisation never yields NaN.
    pub fn with_direction(mut self, direction: Vec3) -> Self {
        let normalized = finite_vec3(direction, Vec3::FORWARD).normalize();
        self.direction = if normalized.length() > 0.0 {
            normalized
        } else {
            Vec3::FORWARD
        };
        self
    }

    /// Sets the radiance colour. Negative and non-finite channels are dropped:
    /// a light must not remove energy from the scene.
    pub fn with_color(mut self, color: Vec3) -> Self {
        self.color = Vec3::new(
            non_negative(color.x),
            non_negative(color.y),
            non_negative(color.z),
        );
        self
    }

    /// Sets the intensity. Negative and non-finite values are clamped to 0.
    pub fn with_intensity(mut self, intensity: f32) -> Self {
        self.intensity = non_negative(intensity);
        self
    }

    /// Sets the influence radius. Negative and non-finite values are clamped
    /// to 0, which disables the light's attenuation term.
    pub fn with_range(mut self, range: f32) -> Self {
        self.range = non_negative(range);
        self
    }

    /// Sets the spot cone half-angles in degrees.
    ///
    /// Non-finite angles fall back to the defaults (30°/45°), both are clamped
    /// to `[0, 180]`, and the inner angle is kept at or below the outer one.
    pub fn with_cone_angles(mut self, inner: f32, outer: f32) -> Self {
        let outer = bounded(finite_or(outer, 45.0), MAX_CONE_ANGLE);
        let inner = bounded(finite_or(inner, 30.0), MAX_CONE_ANGLE);
        self.outer_cone_angle = outer;
        self.inner_cone_angle = inner.min(outer);
        self
    }

    pub fn with_shadows(mut self, cast_shadows: bool) -> Self {
        self.cast_shadows = cast_shadows;
        self
    }

    /// Sets the shadow map resolution. Zero is promoted to 1 so the shadow
    /// pass never allocates an empty target.
    pub fn with_shadow_map_size(mut self, size: u32) -> Self {
        self.shadow_map_size = size.max(1);
        self
    }

    /// Sets the depth bias in shadow-map depth units. Negative and non-finite
    /// values are clamped to 0.
    pub fn with_shadow_bias(mut self, bias: f32) -> Self {
        self.shadow_bias = non_negative(bias);
        self
    }

    pub fn with_enabled(mut self, enabled: bool) -> Self {
        self.enabled = enabled;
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
}
