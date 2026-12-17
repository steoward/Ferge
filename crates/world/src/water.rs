//! Water bodies: surface waves, flow, buoyancy and shoreline classification.

use std::f32::consts::TAU;

use ow_math::Vec3;

/// Smallest wave length that still produces a meaningful spatial wave.
const MIN_WAVE_LENGTH: f32 = 1.0e-3;

/// How a point sits relative to a water body's shoreline.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ShoreZone {
    /// Well below the surface: open water.
    Underwater,
    /// Shallow water between the waterline and the shoreline band.
    Shoreline,
    /// Terrain just above the waterline.
    Beach,
    /// Terrain beyond the beach band.
    Inland,
}

/// Validated wave parameters shared by the height and normal queries.
struct WaveParams {
    level: f32,
    amplitude: f32,
    length: f32,
    speed: f32,
    direction: Vec3,
}

/// A body of water with a base level, directional flow and a simple wave field.
///
/// The surface is a single directional sine wave, which keeps queries cheap
/// and analytically differentiable while still giving a time-varying height
/// and normal.
#[derive(Debug, Clone)]
pub struct WaterBody {
    /// Base surface height with no waves.
    pub level: f32,
    /// Horizontal direction water is flowing towards.
    pub flow_direction: Vec3,
    /// Flow speed in world units per second.
    pub flow_speed: f32,
    /// Peak wave displacement above/below `level`.
    pub wave_amplitude: f32,
    /// Distance between wave crests.
    pub wave_length: f32,
    /// How quickly the wave pattern travels, in cycles per second.
    pub wave_speed: f32,
    /// Horizontal direction the waves travel along.
    pub wave_direction: Vec3,
    /// Width of the shallow band used for shoreline classification.
    pub shoreline_width: f32,
}

impl Default for WaterBody {
    fn default() -> Self {
        Self {
            level: 0.0,
            flow_direction: Vec3::RIGHT,
            flow_speed: 0.5,
            wave_amplitude: 0.15,
            wave_length: 8.0,
            wave_speed: 1.0,
            wave_direction: Vec3::RIGHT,
            shoreline_width: 2.0,
        }
    }
}

impl WaterBody {
    /// Calm water at `level`.
    pub fn calm(level: f32) -> Self {
        Self {
            level,
            wave_amplitude: 0.0,
            ..Self::default()
        }
    }

    /// An ocean-like body with the given wave amplitude.
    pub fn ocean(level: f32, wave_amplitude: f32) -> Self {
        Self {
            level,
            wave_amplitude,
            ..Self::default()
        }
    }

    /// A flowing river with a directional current.
    pub fn river(level: f32, flow_direction: Vec3, flow_speed: f32) -> Self {
        Self {
            level,
            flow_direction,
            flow_speed,
            wave_amplitude: 0.05,
            ..Self::default()
        }
    }

    /// Sanitized wave parameters. Non-finite or degenerate inputs fall back to
    /// calm water instead of silently aliasing at a 1e-4 wavelength.
    fn wave_params(&self) -> WaveParams {
        let level = if self.level.is_finite() { self.level } else { 0.0 };
        let direction = Vec3::new(self.wave_direction.x, 0.0, self.wave_direction.z);
        // Measure in f64: the f32 `length()` overflows to infinity for huge but
        // perfectly finite components, which used to demote a valid direction
        // to calm water. NaN/infinite components stay non-finite here.
        let dir_len = (direction.x as f64).hypot(direction.z as f64);
        let dir_ok = dir_len.is_finite() && dir_len >= 1.0e-6;
        let length_ok = self.wave_length.is_finite() && self.wave_length >= MIN_WAVE_LENGTH;
        let mut amplitude = if self.wave_amplitude.is_finite() {
            self.wave_amplitude.abs()
        } else {
            0.0
        };
        if !dir_ok || !length_ok {
            amplitude = 0.0;
        }
        WaveParams {
            level,
            amplitude,
            length: if length_ok {
                self.wave_length
            } else {
                MIN_WAVE_LENGTH
            },
            speed: if self.wave_speed.is_finite() {
                self.wave_speed
            } else {
                0.0
            },
            // Scale-safe normalize: keeps the unit vector even when the f32
            // components are huge (the f64 length above already gated them).
            direction: if dir_ok { direction.normalize() } else { Vec3::ZERO },
        }
    }

    /// Phase in radians, computed in `f64` and wrapped with `fract` so the
    /// wave field stays precise after hours of play. Non-finite position
    /// components are treated as zero so queries always return finite values.
    ///
    /// Each term is wrapped *before* the subtraction: at large times the
    /// temporal term is many orders of magnitude bigger than the spatial one,
    /// so `fract(along/length - time*speed)` would lose the spatial phase to
    /// f64 rounding (1e16 has a ulp of 2). `fract(fract(a) - fract(b))` is the
    /// same angle modulo one turn and keeps both parts.
    fn wave_phase(&self, params: &WaveParams, pos: Vec3, time: f32) -> f32 {
        let time = if time.is_finite() { time } else { 0.0 };
        let x = if pos.x.is_finite() { pos.x } else { 0.0 };
        let z = if pos.z.is_finite() { pos.z } else { 0.0 };
        let along = x as f64 * params.direction.x as f64
            + z as f64 * params.direction.z as f64;
        let spatial = (along / params.length as f64).fract();
        let temporal = (time as f64 * params.speed as f64).fract();
        ((spatial - temporal).fract() * std::f64::consts::TAU) as f32
    }

    /// Height of the water surface at `pos` for the given time.
    pub fn surface_height(&self, pos: Vec3, time: f32) -> f32 {
        let params = self.wave_params();
        // Evaluate in f64 and clamp to the f32 range: `level` and `amplitude`
        // are each finite but their sum can overflow f32 to infinity.
        let height = params.level as f64
            + params.amplitude as f64 * self.wave_phase(&params, pos, time).sin() as f64;
        height.clamp(-(f32::MAX as f64), f32::MAX as f64) as f32
    }

    /// Builds the unit normal from a wave slope, rescaling before
    /// normalization so an overflowing slope cannot collapse it to zero or a
    /// non-finite vector.
    ///
    /// An overflowing slope is saturated, not flattened: `-inf` must stay
    /// negative, otherwise the normal leans uphill by a full half turn.
    fn normal_from_slope(slope: f32, direction: Vec3) -> Vec3 {
        let slope = if slope.is_nan() {
            f32::MAX
        } else {
            slope.clamp(-f32::MAX, f32::MAX)
        };
        let nx = -(slope * direction.x);
        let nz = -(slope * direction.z);
        let scale = nx.abs().max(nz.abs()).max(1.0);
        Vec3::new(nx / scale, 1.0 / scale, nz / scale).normalize()
    }

    /// Unit normal of the water surface at `pos`.
    pub fn surface_normal(&self, pos: Vec3, time: f32) -> Vec3 {
        let params = self.wave_params();
        if params.amplitude == 0.0 {
            return Vec3::UP;
        }
        let phase = self.wave_phase(&params, pos, time);
        let slope = params.amplitude * phase.cos() * TAU / params.length;
        Self::normal_from_slope(slope, params.direction)
    }

    /// Horizontal velocity of the current. Vertical direction components are
    /// discarded.
    pub fn flow_velocity(&self) -> Vec3 {
        let direction = Vec3::new(self.flow_direction.x, 0.0, self.flow_direction.z);
        let speed = if self.flow_speed.is_finite() {
            self.flow_speed
        } else {
            0.0
        };
        let finite = direction.x.is_finite() && direction.z.is_finite();
        if !finite || direction.length() < 1.0e-6 {
            Vec3::ZERO
        } else {
            direction.normalize() * speed
        }
    }

    /// Water depth above `terrain_height`; positive when submerged.
    ///
    /// The result is finite for ordinary inputs. It saturates to `±infinity`
    /// when the difference leaves the f32 range (an extreme surface against an
    /// extreme terrain height) and is NaN only when `terrain_height` is NaN.
    pub fn water_depth(&self, pos: Vec3, terrain_height: f32, time: f32) -> f32 {
        self.surface_height(pos, time) - terrain_height
    }

    /// Whether terrain at this point is below the water surface.
    pub fn is_submerged(&self, pos: Vec3, terrain_height: f32, time: f32) -> bool {
        self.water_depth(pos, terrain_height, time) > 0.0
    }

    /// Fraction (0..=1) of a sphere of `radius` centred at `center` that is
    /// below the water surface, using the spherical-cap volume fraction. A
    /// fully submerged body returns 1, one floating exactly at the waterline
    /// returns 0.5, one clear of the water returns 0. Non-finite radii fall
    /// back to a point test rather than panicking.
    pub fn buoyancy_factor(&self, center: Vec3, radius: f32, time: f32) -> f32 {
        let surface = self.surface_height(center, time);
        let radius = radius.abs();
        if !radius.is_finite() || radius <= 0.0 {
            return if center.y < surface { 1.0 } else { 0.0 };
        }
        // Form the submersion as `(surface - centre.y) + radius`: subtracting
        // the radius first cancels catastrophically when the centre sits on a
        // huge water level (`1e38 - 1 == 1e38` even in f64).
        let h = ((surface as f64 - center.y as f64) + radius as f64)
            .clamp(0.0, 2.0 * radius as f64);
        // Work in the dimensionless submersion ratio `t = h / (2r)`: the cap
        // fraction is `t^2 (3 - 2t)`. The diameter is formed in f64 because
        // `2 * radius` overflows f32 for huge radii.
        let t = (h / (2.0 * radius as f64)).clamp(0.0, 1.0);
        let t = if t.is_finite() { t } else { 0.0 };
        (t * t * (3.0 - 2.0 * t)) as f32
    }

    /// Classifies a terrain point against the water surface using
    /// `shoreline_width` as the shallow-water band on both sides of the
    /// waterline. Non-finite or negative widths collapse to zero.
    ///
    /// Boundaries are inclusive on the water side: `depth == width` is
    /// `Shoreline`, `depth == 0` and `depth == -width` are `Beach`. With a
    /// zero width the shoreline band is empty, so `depth == 0` is `Beach`
    /// and only strictly positive depth is water.
    ///
    /// A NaN depth (NaN terrain height, or a non-finite position) has no
    /// ordering and is classified as [`ShoreZone::Inland`]: invalid geometry is
    /// treated as dry land so no water effect is ever applied to it.
    pub fn classify_shore(&self, pos: Vec3, terrain_height: f32, time: f32) -> ShoreZone {
        let width = if self.shoreline_width.is_finite() && self.shoreline_width > 0.0 {
            self.shoreline_width
        } else {
            0.0
        };
        let depth = self.water_depth(pos, terrain_height, time);
        if depth.is_nan() {
            return ShoreZone::Inland;
        }
        if depth > width {
            ShoreZone::Underwater
        } else if depth > 0.0 {
            ShoreZone::Shoreline
        } else if depth >= -width {
            ShoreZone::Beach
        } else {
            ShoreZone::Inland
        }
    }

    /// Signed distance to the waterline along Y: positive in water, negative
    /// on land.
    pub fn shore_distance(&self, pos: Vec3, terrain_height: f32, time: f32) -> f32 {
        self.water_depth(pos, terrain_height, time)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn approx(a: f32, b: f32) {
        assert!((a - b).abs() < 1.0e-4, "{a} != {b}");
    }

    #[test]
    fn calm_water_is_flat() {
        let water = WaterBody::calm(12.0);
        for x in [0.0, 3.0, -8.0, 100.0] {
            approx(water.surface_height(Vec3::new(x, 0.0, x * 0.5), 7.0), 12.0);
        }
        approx(water.surface_normal(Vec3::ZERO, 3.0).y, 1.0);
    }

    #[test]
    fn waves_oscillate_around_level() {
        let water = WaterBody::ocean(5.0, 0.5);
        let pos = Vec3::new(3.0, 0.0, -2.0);
        let mut seen_differently = false;
        for i in 0..20 {
            let t = i as f32 * 0.05;
            let h = water.surface_height(pos, t);
            assert!((5.0 - 0.5 - 1.0e-4..=5.0 + 0.5 + 1.0e-4).contains(&h));
            if (h - 5.0).abs() > 1.0e-3 {
                seen_differently = true;
            }
        }
        assert!(seen_differently, "wave should move away from the base level");
    }

    #[test]
    fn surface_normal_tilts_into_wave_slope() {
        let water = WaterBody {
            level: 0.0,
            wave_amplitude: 1.0,
            wave_length: 10.0,
            wave_speed: 0.0,
            wave_direction: Vec3::RIGHT,
            ..WaterBody::default()
        };
        // At the origin the phase is 0, so the wave rises towards +X.
        let n = water.surface_normal(Vec3::ZERO, 0.0);
        assert!(n.x < 0.0, "normal should lean against the rising slope: {n:?}");
        assert!(n.y > 0.5, "normal should still point up: {n:?}");
    }

    #[test]
    fn flow_velocity_uses_direction_and_speed() {
        let water = WaterBody::river(0.0, Vec3::new(0.0, 0.0, 5.0), 3.0);
        let v = water.flow_velocity();
        approx(v.x, 0.0);
        approx(v.y, 0.0);
        approx(v.z, 3.0);
    }

    #[test]
    fn buoyancy_tracks_submersion() {
        let water = WaterBody::calm(0.0);
        approx(water.buoyancy_factor(Vec3::new(0.0, 2.0, 0.0), 1.0, 0.0), 0.0);
        approx(water.buoyancy_factor(Vec3::new(0.0, 0.0, 0.0), 1.0, 0.0), 0.5);
        approx(water.buoyancy_factor(Vec3::new(0.0, -2.0, 0.0), 1.0, 0.0), 1.0);
        approx(water.buoyancy_factor(Vec3::new(0.0, -20.0, 0.0), 1.0, 0.0), 1.0);
    }

    #[test]
    fn shoreline_classification() {
        let water = WaterBody {
            level: 0.0,
            wave_amplitude: 0.0,
            shoreline_width: 2.0,
            ..WaterBody::default()
        };
        let pos = Vec3::ZERO;
        assert_eq!(water.classify_shore(pos, -10.0, 0.0), ShoreZone::Underwater);
        assert_eq!(water.classify_shore(pos, -1.0, 0.0), ShoreZone::Shoreline);
        assert_eq!(water.classify_shore(pos, 1.0, 0.0), ShoreZone::Beach);
        assert_eq!(water.classify_shore(pos, 10.0, 0.0), ShoreZone::Inland);
        assert!(water.is_submerged(pos, -0.5, 0.0));
        assert!(!water.is_submerged(pos, 0.5, 0.0));
    }

    #[test]
    fn buoyancy_is_spherical_cap_volume() {
        let water = WaterBody::calm(0.0);
        // Reference cap fractions for r=1, surface y=0.
        approx(water.buoyancy_factor(Vec3::new(0.0, -0.5, 0.0), 1.0, 0.0), 0.84375);
        approx(water.buoyancy_factor(Vec3::new(0.0, 0.5, 0.0), 1.0, 0.0), 0.15625);

        // Non-finite radii must not panic or return NaN.
        for radius in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            let above = water.buoyancy_factor(Vec3::new(0.0, 2.0, 0.0), radius, 0.0);
            let below = water.buoyancy_factor(Vec3::new(0.0, -2.0, 0.0), radius, 0.0);
            assert!(above.is_finite() && below.is_finite());
            approx(above, 0.0);
            approx(below, 1.0);
        }
    }

    #[test]
    fn shoreline_boundaries_and_invalid_widths() {
        let pos = Vec3::ZERO;
        for width in [0.0f32, 2.0, -1.0, f32::NAN, f32::INFINITY] {
            let water = WaterBody {
                level: 0.0,
                wave_amplitude: 0.0,
                shoreline_width: width,
                ..WaterBody::default()
            };
            let effective = if width.is_finite() && width > 0.0 { width } else { 0.0 };
            if effective > 0.0 {
                assert_eq!(water.classify_shore(pos, -effective, 0.0), ShoreZone::Shoreline);
            } else {
                assert_eq!(water.classify_shore(pos, -1.0, 0.0), ShoreZone::Underwater);
            }
            assert_eq!(water.classify_shore(pos, 0.0, 0.0), ShoreZone::Beach);
            if effective > 0.0 {
                assert_eq!(water.classify_shore(pos, effective, 0.0), ShoreZone::Beach);
            } else {
                assert_eq!(water.classify_shore(pos, 1.0, 0.0), ShoreZone::Inland);
            }
        }
    }

    #[test]
    fn degenerate_wave_parameters_are_calm() {
        for length in [0.0f32, -5.0, 1.0e-9, f32::NAN, f32::INFINITY] {
            let water = WaterBody {
                wave_length: length,
                wave_amplitude: 1.0,
                ..WaterBody::default()
            };
            let pos = Vec3::new(1.0, 0.0, 2.0);
            approx(water.surface_height(pos, 3.0), 0.0);
            let n = water.surface_normal(pos, 3.0);
            assert!(n.x.is_finite() && n.y.is_finite() && n.z.is_finite());
            approx(n.y, 1.0);
        }
    }

    #[test]
    fn non_finite_amplitude_is_sanitized() {
        for amplitude in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            let water = WaterBody {
                wave_amplitude: amplitude,
                ..WaterBody::default()
            };
            let pos = Vec3::new(0.3, 0.0, -0.7);
            assert!(water.surface_height(pos, 1.0).is_finite());
            let n = water.surface_normal(pos, 1.0);
            assert!(n.x.is_finite() && n.y.is_finite() && n.z.is_finite());
            approx(n.length(), 1.0);
        }
    }

    #[test]
    fn wave_and_flow_directions_are_horizontal() {
        let up_wave = WaterBody {
            wave_direction: Vec3::UP,
            wave_amplitude: 1.0,
            ..WaterBody::default()
        };
        // No horizontal propagation: treat as calm instead of pumping the
        // whole surface up and down.
        approx(up_wave.surface_height(Vec3::new(1.0, 0.0, 2.0), 1.0), 0.0);

        let up_flow = WaterBody::river(0.0, Vec3::UP, 3.0);
        approx(up_flow.flow_velocity().length(), 0.0);

        let diagonal = WaterBody::river(0.0, Vec3::new(1.0, 1.0, 0.0), 3.0);
        let v = diagonal.flow_velocity();
        approx(v.y, 0.0);
        approx(v.length(), 3.0);
    }

    #[test]
    fn phase_stays_precise_at_large_time() {
        let water = WaterBody {
            wave_amplitude: 0.5,
            wave_length: 8.0,
            wave_speed: 1.0,
            wave_direction: Vec3::RIGHT,
            ..WaterBody::default()
        };
        let t = 1.0e7;
        let h0 = water.surface_height(Vec3::ZERO, t);
        let h1 = water.surface_height(Vec3::new(0.4, 0.0, 0.0), t);
        assert!(h0.is_finite() && h1.is_finite());
        let delta = (h1 - h0).abs();
        assert!(delta > 1.0e-3, "wave collapsed to a constant: {delta}");
        assert!(delta < 0.25, "phase noise: {delta}");
    }

    #[test]
    fn non_finite_directions_and_positions_are_sanitized() {
        let invalid_positions = [
            Vec3::new(1.0, 0.0, 2.0),
            Vec3::new(f32::NAN, 0.0, 1.0),
            Vec3::new(f32::INFINITY, 0.0, f32::NEG_INFINITY),
            Vec3::new(0.0, f32::NAN, f32::NAN),
        ];
        for wave_direction in [
            Vec3::new(f32::NAN, 0.0, 0.0),
            Vec3::new(f32::INFINITY, 0.0, 0.0),
            Vec3::new(0.0, 0.0, f32::NEG_INFINITY),
        ] {
            let water = WaterBody {
                wave_direction,
                wave_amplitude: 1.0,
                ..WaterBody::default()
            };
            for pos in invalid_positions {
                let h = water.surface_height(pos, 1.0);
                assert!(h.is_finite(), "height {h} for direction {wave_direction:?}");
                let n = water.surface_normal(pos, 1.0);
                assert!(
                    n.x.is_finite() && n.y.is_finite() && n.z.is_finite(),
                    "normal {n:?} for direction {wave_direction:?} at {pos:?}"
                );
                approx(n.length(), 1.0);
            }
        }

        for pos in invalid_positions {
            let water = WaterBody {
                wave_amplitude: 1.0,
                ..WaterBody::default()
            };
            let h = water.surface_height(pos, 1.0);
            assert!(h.is_finite(), "height {h} at {pos:?}");
            let n = water.surface_normal(pos, 1.0);
            assert!(
                n.x.is_finite() && n.y.is_finite() && n.z.is_finite(),
                "normal {n:?} at {pos:?}"
            );
            approx(n.length(), 1.0);
        }

        for flow_direction in [
            Vec3::new(f32::NAN, 0.0, 0.0),
            Vec3::new(0.0, 0.0, f32::INFINITY),
        ] {
            let v = WaterBody::river(0.0, flow_direction, 3.0).flow_velocity();
            assert!(v.x.is_finite() && v.y.is_finite() && v.z.is_finite(), "{v:?}");
            approx(v.length(), 0.0);
        }
    }

    #[test]
    fn huge_wave_slope_keeps_a_finite_unit_normal() {
        for (amplitude, length) in [
            (1.0e30f32, 1.0e-3f32),
            (1.0e38, 8.0),
            (f32::MAX, 1.0e-3),
        ] {
            let water = WaterBody {
                wave_amplitude: amplitude,
                wave_length: length,
                wave_speed: 0.0,
                wave_direction: Vec3::RIGHT,
                ..WaterBody::default()
            };
            let n = water.surface_normal(Vec3::ZERO, 0.0);
            assert!(
                n.x.is_finite() && n.y.is_finite() && n.z.is_finite(),
                "amp {amplitude} len {length}: {n:?}"
            );
            approx(n.length(), 1.0);
            assert!(n.x < 0.0, "normal must lean against the rising slope: {n:?}");
        }
    }

    #[test]
    fn buoyancy_is_scale_safe_for_extreme_radii() {
        let water = WaterBody::calm(0.0);
        for radius in [1.0e-30f32, 1.0e-20, 1.0e-15, 1.0e13, 1.0e20, 1.0e30] {
            approx(
                water.buoyancy_factor(Vec3::new(0.0, 0.0, 0.0), radius, 0.0),
                0.5,
            );
            approx(
                water.buoyancy_factor(Vec3::new(0.0, 0.5 * radius, 0.0), radius, 0.0),
                0.15625,
            );
            approx(
                water.buoyancy_factor(Vec3::new(0.0, -2.0 * radius, 0.0), radius, 0.0),
                1.0,
            );
        }
    }

    #[test]
    fn nan_terrain_height_classifies_as_inland() {
        let water = WaterBody {
            level: 0.0,
            wave_amplitude: 0.0,
            shoreline_width: 2.0,
            ..WaterBody::default()
        };
        let pos = Vec3::ZERO;
        assert_eq!(water.classify_shore(pos, f32::NAN, 0.0), ShoreZone::Inland);
        // Documented contract: invalid geometry is never treated as water.
        assert_ne!(water.classify_shore(pos, f32::NAN, 0.0), ShoreZone::Underwater);
        // Infinities still order by sign.
        assert_eq!(
            water.classify_shore(pos, f32::NEG_INFINITY, 0.0),
            ShoreZone::Underwater
        );
        assert_eq!(
            water.classify_shore(pos, f32::INFINITY, 0.0),
            ShoreZone::Inland
        );
    }

    #[test]
    fn huge_finite_wave_direction_still_produces_a_wave() {
        // `length()` overflows to infinity for these finite components; the
        // direction must still normalize instead of falling back to calm water.
        let water = WaterBody {
            wave_amplitude: 1.0,
            wave_length: 4.0,
            wave_speed: 0.0,
            wave_direction: Vec3::new(3.0e38, 0.0, 3.0e38),
            ..WaterBody::default()
        };
        let pos = Vec3::new(1.0, 0.0, 0.0);
        let h = water.surface_height(pos, 0.0);
        assert!(h.is_finite());
        assert!(
            (h - 0.0).abs() > 1.0e-3,
            "direction demoted to calm water: {h}"
        );
        let n = water.surface_normal(pos, 0.0);
        assert!(
            n.x.is_finite() && n.y.is_finite() && n.z.is_finite(),
            "{n:?}"
        );
        approx(n.length(), 1.0);
    }

    #[test]
    fn extreme_level_and_amplitude_stay_finite() {
        let water = WaterBody {
            level: 3.0e38,
            wave_amplitude: 3.0e38,
            wave_length: 8.0,
            wave_speed: 0.0,
            wave_direction: Vec3::RIGHT,
            ..WaterBody::default()
        };
        // Phase pi/2 at x = 2 (sin = 1): the f32 sum used to overflow.
        let pos = Vec3::new(2.0, 0.0, 0.0);
        let h = water.surface_height(pos, 0.0);
        assert!(h.is_finite(), "height overflowed: {h}");
        assert!(h >= water.level);
        let n = water.surface_normal(pos, 0.0);
        assert!(
            n.x.is_finite() && n.y.is_finite() && n.z.is_finite(),
            "{n:?}"
        );
        approx(n.length(), 1.0);
    }

    #[test]
    fn huge_time_does_not_erase_the_spatial_phase() {
        let water = WaterBody {
            wave_amplitude: 0.5,
            wave_length: 8.0,
            wave_speed: 1.0,
            wave_direction: Vec3::RIGHT,
            ..WaterBody::default()
        };
        // 1e16 is an exact f32 integer, so the temporal term is a whole
        // number of cycles and x = 2 is still a quarter wavelength. Wrapping
        // the difference instead of each term rounded the quarter away.
        let h = water.surface_height(Vec3::new(2.0, 0.0, 0.0), 1.0e16);
        approx(h, 0.5);
        let n = water.surface_normal(Vec3::new(2.0, 0.0, 0.0), 1.0e16);
        assert!(n.x.is_finite() && n.y.is_finite() && n.z.is_finite());
    }

    #[test]
    fn buoyancy_survives_huge_levels_and_radii() {
        // The level and the centre are huge but the sphere is small: the
        // 1 m submersion must not be cancelled in f32.
        let water = WaterBody::calm(1.0e38);
        approx(
            water.buoyancy_factor(Vec3::new(0.0, 1.0e38, 0.0), 1.0, 0.0),
            0.5,
        );
        // `2 * radius` overflows f32; the dimensionless ratio must stay exact.
        approx(water.buoyancy_factor(Vec3::ZERO, 3.0e38, 0.0), 20.0 / 27.0);
    }

    /// Deterministic hostile sweep over the public water API.
    ///
    /// The generator is a seeded xorshift64* (no dependency, identical on every
    /// platform), so a failing case is reproducible from its seed alone. The
    /// sweep asserts the documented envelope of every query: no panic, finite
    /// results (or the documented NaN/±inf sentinel), the surface stays inside
    /// `level ± amplitude`, points below the trough are always wet, shore
    /// zones agree with the depth, and buoyancy is bounded, monotone in depth
    /// and sign-correct.
    mod fuzz {
        use crate::water::{ShoreZone, WaterBody, MIN_WAVE_LENGTH};
        use ow_math::Vec3;

        /// Seed of the main sweep. Changing it changes every case.
        const SEED: u64 = 0x5EED_0022;
        /// Cases in the main hostile sweep.
        const CASES: usize = 4000;

        /// xorshift64*: tiny, deterministic and dependency-free.
        struct Rng(u64);

        impl Rng {
            fn new(seed: u64) -> Self {
                // xorshift never leaves zero.
                Self(if seed == 0 { 0x9E37_79B9_7F4A_7C15 } else { seed })
            }

            fn next_u64(&mut self) -> u64 {
                let mut x = self.0;
                x ^= x >> 12;
                x ^= x << 25;
                x ^= x >> 27;
                self.0 = x;
                x.wrapping_mul(0x2545_F491_4F6C_DD1D)
            }

            fn next_u32(&mut self) -> u32 {
                (self.next_u64() >> 32) as u32
            }

            /// Uniform in `[0, 1)`.
            fn unit(&mut self) -> f32 {
                ((self.next_u64() >> 40) as f32) * (1.0 / (1u64 << 24) as f32)
            }

            fn range(&mut self, lo: f32, hi: f32) -> f32 {
                lo + (hi - lo) * self.unit()
            }

            /// Any f32 bit pattern: subnormals, NaN, infinities and huge values.
            fn bits(&mut self) -> f32 {
                f32::from_bits(self.next_u32())
            }

            /// Log-uniform magnitude over the whole f32 range, random sign.
            fn magnitude(&mut self) -> f32 {
                let mag = 10.0f32.powf(self.range(-44.0, 37.0)) * self.range(1.0, 10.0);
                if self.next_u64() & 1 == 0 {
                    mag
                } else {
                    -mag
                }
            }

            fn pick<T: Copy>(&mut self, options: &[T]) -> T {
                options[(self.next_u64() % options.len() as u64) as usize]
            }

            /// Log-uniform in `1e-30..=1e30`, random sign.
            fn world_coordinate(&mut self) -> f32 {
                let mag = 10.0f32.powf(self.range(-30.0, 30.0));
                if self.next_u64() & 1 == 0 {
                    mag
                } else {
                    -mag
                }
            }
        }

        /// Hostile scalar hitting ordinary values and every IEEE class.
        fn hostile_scalar(rng: &mut Rng) -> f32 {
            match rng.next_u64() % 8 {
                0 => rng.bits(),
                1 => rng.magnitude(),
                2 => rng.pick(&[0.0, -0.0, 1.0, -1.0, f32::MIN_POSITIVE, -f32::MIN_POSITIVE]),
                3 => rng.pick(&[
                    f32::MAX,
                    f32::MIN,
                    f32::NAN,
                    f32::INFINITY,
                    f32::NEG_INFINITY,
                ]),
                4 => rng.range(-2.0, 2.0),
                5 => rng.range(1.0e-6, 1.0e6),
                6 => rng.range(1.0e-45, 1.0e-30),
                _ => rng.range(1.0e30, 3.4e38),
            }
        }

        /// Hostile horizontal-ish direction, including zero, vertical and
        /// non-finite components.
        fn hostile_direction(rng: &mut Rng) -> Vec3 {
            match rng.next_u64() % 6 {
                0 => Vec3::new(hostile_scalar(rng), hostile_scalar(rng), hostile_scalar(rng)),
                1 => Vec3::UP,
                2 => Vec3::ZERO,
                3 => Vec3::RIGHT,
                4 => Vec3::new(1.0, 0.0, -1.0),
                _ => Vec3::new(hostile_scalar(rng), 0.0, hostile_scalar(rng)),
            }
        }

        /// Query point across `1e-30..1e30` per axis, sometimes non-finite.
        fn hostile_position(rng: &mut Rng) -> Vec3 {
            Vec3::new(
                hostile_coordinate(rng),
                hostile_coordinate(rng),
                hostile_coordinate(rng),
            )
        }

        fn hostile_coordinate(rng: &mut Rng) -> f32 {
            match rng.next_u64() % 8 {
                0 => f32::NAN,
                1 => rng.pick(&[f32::INFINITY, f32::NEG_INFINITY]),
                2 => 0.0,
                _ => rng.world_coordinate(),
            }
        }

        /// Time from `0` to `1e20`, sometimes non-finite.
        fn hostile_time(rng: &mut Rng) -> f32 {
            match rng.next_u64() % 8 {
                0 => f32::NAN,
                1 => rng.pick(&[f32::INFINITY, f32::NEG_INFINITY]),
                2 => 0.0,
                3 => rng.range(0.0, 100.0),
                _ => 10.0f32.powf(rng.range(0.0, 20.0)),
            }
        }

        /// Hostile body: constructors and a fully hostile struct literal.
        fn hostile_body(rng: &mut Rng) -> WaterBody {
            match rng.next_u64() % 4 {
                0 => WaterBody::calm(hostile_scalar(rng)),
                1 => WaterBody::ocean(hostile_scalar(rng), hostile_scalar(rng)),
                2 => WaterBody::river(
                    hostile_scalar(rng),
                    hostile_direction(rng),
                    hostile_scalar(rng),
                ),
                _ => WaterBody {
                    level: hostile_scalar(rng),
                    flow_direction: hostile_direction(rng),
                    flow_speed: hostile_scalar(rng),
                    wave_amplitude: hostile_scalar(rng),
                    wave_length: hostile_scalar(rng),
                    wave_speed: hostile_scalar(rng),
                    wave_direction: hostile_direction(rng),
                    shoreline_width: hostile_scalar(rng),
                },
            }
        }

        /// Ordinary body for the continuity and periodicity properties, where a
        /// meaningful wavelength and slope are required.
        fn moderate_body(rng: &mut Rng) -> WaterBody {
            WaterBody {
                level: rng.range(-100.0, 100.0),
                flow_direction: Vec3::new(rng.range(-1.0, 1.0), 0.0, rng.range(-1.0, 1.0)),
                flow_speed: rng.range(0.0, 10.0),
                wave_amplitude: rng.range(0.0, 2.0),
                wave_length: rng.range(0.5, 50.0),
                wave_speed: rng.range(0.0, 5.0),
                wave_direction: Vec3::new(
                    rng.range(-1.0, 1.0),
                    rng.range(-1.0, 1.0),
                    rng.range(-1.0, 1.0),
                ),
                shoreline_width: rng.range(0.0, 5.0),
            }
        }

        /// Test-side replica of the documented level sanitisation: a non-finite
        /// level acts as zero.
        fn effective_level(level: f32) -> f64 {
            if level.is_finite() {
                level as f64
            } else {
                0.0
            }
        }

        /// Test-side replica of the documented wave sanitisation: the amplitude
        /// only applies when the horizontal direction and the wavelength are
        /// usable.
        fn effective_amplitude(body: &WaterBody) -> f64 {
            let dir_len =
                (body.wave_direction.x as f64).hypot(body.wave_direction.z as f64);
            let dir_ok = dir_len.is_finite() && dir_len >= 1.0e-6;
            let length_ok = body.wave_length.is_finite() && body.wave_length >= MIN_WAVE_LENGTH;
            let amplitude = if body.wave_amplitude.is_finite() {
                (body.wave_amplitude as f64).abs()
            } else {
                0.0
            };
            if dir_ok && length_ok {
                amplitude
            } else {
                0.0
            }
        }

        /// Relative slack covering the final f32 rounding of a value at `scale`.
        fn slack(scale: f64) -> f64 {
            scale * 1.0e-6 + 1.0e-30
        }

        /// Wetness order of the shore zones: raising the terrain never lowers it.
        fn shore_rank(zone: ShoreZone) -> u8 {
            match zone {
                ShoreZone::Underwater => 0,
                ShoreZone::Shoreline => 1,
                ShoreZone::Beach => 2,
                ShoreZone::Inland => 3,
            }
        }

        /// Counts proving the sweep actually reached the hostile corners.
        #[derive(Debug, Default)]
        struct Coverage {
            cases: usize,
            wavy: usize,
            non_finite_level: usize,
            non_finite_position: usize,
            huge_position: usize,
            non_finite_time: usize,
            huge_time: usize,
            non_finite_terrain: usize,
            non_finite_radius: usize,
        }

        /// Surface, normal and flow queries for one body/point/time.
        fn check_surface(body: &WaterBody, pos: Vec3, time: f32) {
            let surface = body.surface_height(pos, time);
            assert!(
                surface.is_finite(),
                "surface_height {surface} for {body:?} at {pos:?} t={time}"
            );

            let normal = body.surface_normal(pos, time);
            assert!(
                normal.x.is_finite() && normal.y.is_finite() && normal.z.is_finite(),
                "surface_normal {normal:?} for {body:?} at {pos:?} t={time}"
            );
            assert!(
                (normal.length() - 1.0).abs() <= 1.0e-4,
                "surface_normal not unit: {normal:?} for {body:?} at {pos:?} t={time}"
            );
            assert!(
                normal.y > 0.0,
                "surface_normal points down: {normal:?} for {body:?} at {pos:?} t={time}"
            );

            // The surface is a height field over XZ: the query's Y is ignored.
            assert_eq!(
                surface,
                body.surface_height(Vec3::new(pos.x, 1.0e7, pos.z), time),
                "surface_height depends on the query Y for {body:?} at {pos:?} t={time}"
            );
            assert_eq!(
                normal,
                body.surface_normal(Vec3::new(pos.x, -1.0e7, pos.z), time),
                "surface_normal depends on the query Y for {body:?} at {pos:?} t={time}"
            );

            let flow = body.flow_velocity();
            assert!(
                flow.x.is_finite() && flow.y.is_finite() && flow.z.is_finite(),
                "flow_velocity {flow:?} for {body:?}"
            );
            assert_eq!(flow.y, 0.0, "flow_velocity has a vertical part: {flow:?}");
            // A usable horizontal direction keeps the requested speed.
            let horizontal =
                (body.flow_direction.x as f64).hypot(body.flow_direction.z as f64);
            if horizontal.is_finite() && horizontal >= 1.0e-3 && body.flow_speed.is_finite() {
                let speed = (body.flow_speed as f64).abs();
                let got = (flow.x as f64)
                    .hypot(flow.y as f64)
                    .hypot(flow.z as f64);
                assert!(
                    (got - speed).abs() <= speed * 1.0e-5 + 1.0e-6,
                    "flow magnitude {got} != {speed} for {body:?}"
                );
            }

            let level = effective_level(body.level);
            let amplitude = effective_amplitude(body);
            let height = surface as f64;
            let tol = slack(level.abs() + amplitude);
            assert!(
                height >= level - amplitude - tol,
                "surface {surface} below trough {} for {body:?} at {pos:?} t={time}",
                level - amplitude
            );
            assert!(
                height <= level + amplitude + tol,
                "surface {surface} above crest {} for {body:?} at {pos:?} t={time}",
                level + amplitude
            );

            // A calm body is exactly its level, and its normal is exactly up.
            if amplitude == 0.0 && body.level.is_finite() {
                assert_eq!(
                    surface, body.level,
                    "calm surface drifted from level for {body:?} at {pos:?} t={time}"
                );
                assert_eq!(
                    normal,
                    Vec3::UP,
                    "calm normal is not up for {body:?} at {pos:?} t={time}"
                );
            }
        }

        /// Depth, shore classification and the inside/outside containment.
        fn check_depth(body: &WaterBody, pos: Vec3, terrain: f32, time: f32) {
            let depth = body.water_depth(pos, terrain, time);
            let shore = body.shore_distance(pos, terrain, time);
            assert_eq!(
                depth.to_bits(),
                shore.to_bits(),
                "shore_distance and water_depth disagree for {body:?} at {pos:?} terrain {terrain} t={time}"
            );
            assert_eq!(
                depth.is_nan(),
                terrain.is_nan(),
                "depth {depth} for terrain {terrain} ({body:?} at {pos:?} t={time})"
            );

            let submerged = body.is_submerged(pos, terrain, time);
            assert_eq!(
                submerged,
                depth > 0.0,
                "is_submerged disagrees with depth {depth} for {body:?} at {pos:?} terrain {terrain}"
            );

            let zone = body.classify_shore(pos, terrain, time);
            if depth.is_nan() {
                assert_eq!(
                    zone,
                    ShoreZone::Inland,
                    "NaN depth must classify as Inland for {body:?} at {pos:?}"
                );
            } else {
                match zone {
                    ShoreZone::Underwater | ShoreZone::Shoreline => assert!(
                        depth > 0.0,
                        "wet zone {zone:?} with dry depth {depth} for {body:?} at {pos:?} terrain {terrain}"
                    ),
                    ShoreZone::Beach | ShoreZone::Inland => assert!(
                        depth <= 0.0,
                        "dry zone {zone:?} with wet depth {depth} for {body:?} at {pos:?} terrain {terrain}"
                    ),
                }
            }
            assert_eq!(
                submerged,
                matches!(zone, ShoreZone::Underwater | ShoreZone::Shoreline),
                "zone {zone:?} disagrees with is_submerged for depth {depth}"
            );
            // A width that sanitises to zero leaves no shoreline band.
            if !(body.shoreline_width.is_finite() && body.shoreline_width > 0.0) {
                assert_ne!(
                    zone,
                    ShoreZone::Shoreline,
                    "Shoreline with an unusable width {} for {body:?}",
                    body.shoreline_width
                );
            }

            // Raising the terrain can only move the classification inland and
            // can only turn water into land.
            let delta = terrain.abs() * 0.5 + 1.0;
            let raised = terrain + delta;
            if raised > terrain && !raised.is_nan() {
                let zone_raised = body.classify_shore(pos, raised, time);
                let depth_raised = body.water_depth(pos, raised, time);
                if !depth.is_nan() && !depth_raised.is_nan() {
                    assert!(
                        shore_rank(zone_raised) >= shore_rank(zone),
                        "raising the terrain from {terrain} to {raised} moved {zone:?} back to {zone_raised:?} for {body:?}"
                    );
                }
                if !submerged {
                    assert!(
                        !body.is_submerged(pos, raised, time),
                        "dry terrain {terrain} became wet when raised to {raised} for {body:?}"
                    );
                }
            }

            // Points below the trough are never reported drier than the level,
            // points above the crest are never reported wet.
            let level = effective_level(body.level);
            let amplitude = effective_amplitude(body);
            let tol = slack(level.abs() + amplitude);
            let trough = level - amplitude - tol;
            let y = trough as f32;
            if trough > f32::MIN as f64
                && trough < f32::MAX as f64
                && (y as f64) < level - amplitude - tol
            {
                assert!(
                    body.is_submerged(pos, y, time),
                    "point {y} below trough {} reported dry for {body:?} at {pos:?} t={time}",
                    level - amplitude
                );
            }
            let crest = level + amplitude + tol;
            let y = crest as f32;
            if crest > f32::MIN as f64
                && crest < f32::MAX as f64
                && (y as f64) > level + amplitude + tol
            {
                assert!(
                    !body.is_submerged(pos, y, time),
                    "point {y} above crest {} reported wet for {body:?} at {pos:?} t={time}",
                    level + amplitude
                );
            }
        }

        /// Buoyancy bounds, sign and monotonicity in depth.
        fn check_buoyancy(body: &WaterBody, xz: Vec3, y: f32, radius: f32, time: f32) {
            let center = Vec3::new(xz.x, y, xz.z);
            let factor = body.buoyancy_factor(center, radius, time);
            assert!(
                factor.is_finite() && (0.0..=1.0).contains(&factor),
                "buoyancy {factor} outside [0, 1] for {body:?} centre {center:?} radius {radius} t={time}"
            );

            let surface = body.surface_height(center, time) as f64;
            let y = y as f64;
            let r = (radius.abs()) as f64;
            // The clearance is exact in f64 (difference of two f32 values),
            // unlike `y + r`, which rounds a tiny radius away next to a huge
            // centre.
            let clearance = surface - y;
            if radius.is_finite() && radius != 0.0 {
                if clearance >= r {
                    assert_eq!(
                        factor, 1.0,
                        "fully submerged sphere is not 1 for {body:?} centre {center:?} radius {radius}"
                    );
                }
                if clearance <= -r {
                    assert_eq!(
                        factor, 0.0,
                        "fully emerged sphere is not 0 for {body:?} centre {center:?} radius {radius}"
                    );
                }
            }

            // Sign-correct: below the surface pushes up (at least half
            // submerged), above it pushes down. Rounding can make a barely
            // submerged sphere exactly 0.5, never less.
            if y < surface {
                assert!(
                    factor >= 0.5,
                    "sphere below the surface reports {factor} < 0.5 for {body:?} centre {center:?} radius {radius}"
                );
            }
            if y > surface {
                assert!(
                    factor <= 0.5,
                    "sphere above the surface reports {factor} > 0.5 for {body:?} centre {center:?} radius {radius}"
                );
            }

            // Monotone in depth: lowering the centre can never reduce buoyancy.
            if y.is_finite() {
                for step in [1.0f64, 1.0e-30, 1.0e30] {
                    let below = y - step;
                    if below < y && below >= f32::MIN as f64 {
                        let lowered = body.buoyancy_factor(
                            Vec3::new(center.x, below as f32, center.z),
                            radius,
                            time,
                        );
                        assert!(
                            lowered >= factor,
                            "buoyancy fell from {factor} to {lowered} when lowering the centre for {body:?} radius {radius}"
                        );
                    }
                }
            }
        }

        #[test]
        fn hostile_water_sweep_stays_finite_and_consistent() {
            let mut rng = Rng::new(SEED);
            let mut coverage = Coverage::default();
            for _ in 0..CASES {
                let body = hostile_body(&mut rng);
                let pos = hostile_position(&mut rng);
                let time = hostile_time(&mut rng);

                check_surface(&body, pos, time);

                let terrain = hostile_scalar(&mut rng);
                check_depth(&body, pos, terrain, time);

                let radius = hostile_scalar(&mut rng);
                let y = hostile_scalar(&mut rng);
                check_buoyancy(&body, pos, y, radius, time);

                coverage.cases += 1;
                coverage.wavy += usize::from(effective_amplitude(&body) > 0.0);
                coverage.non_finite_level += usize::from(!body.level.is_finite());
                coverage.non_finite_position += usize::from(
                    !pos.x.is_finite() || !pos.y.is_finite() || !pos.z.is_finite(),
                );
                coverage.huge_position += usize::from(
                    pos.x.abs() >= 1.0e15 || pos.y.abs() >= 1.0e15 || pos.z.abs() >= 1.0e15,
                );
                coverage.non_finite_time += usize::from(!time.is_finite());
                coverage.huge_time += usize::from(time >= 1.0e15);
                coverage.non_finite_terrain += usize::from(!terrain.is_finite());
                coverage.non_finite_radius += usize::from(!radius.is_finite());
            }

            eprintln!("water fuzz coverage: {coverage:?}");
            let Coverage {
                cases,
                wavy,
                non_finite_level,
                non_finite_position,
                huge_position,
                non_finite_time,
                huge_time,
                non_finite_terrain,
                non_finite_radius,
            } = coverage;
            assert_eq!(cases, CASES);
            // The sweep must keep hitting every hostile corner; a generator
            // change that silently calms it down fails here.
            for (name, count, minimum) in [
                ("wavy", wavy, 800),
                ("non_finite_level", non_finite_level, 150),
                ("non_finite_position", non_finite_position, 150),
                ("huge_position", huge_position, 150),
                ("non_finite_time", non_finite_time, 150),
                ("huge_time", huge_time, 150),
                ("non_finite_terrain", non_finite_terrain, 150),
                ("non_finite_radius", non_finite_radius, 150),
            ] {
                assert!(count >= minimum, "{name}: only {count} of {minimum} cases");
            }
        }

        /// Same seed, same cases: the sweep replays bit for bit.
        #[test]
        fn hostile_water_sweep_is_deterministic() {
            fn run(seed: u64) -> Vec<u32> {
                let mut rng = Rng::new(seed);
                let mut out = Vec::new();
                for _ in 0..256 {
                    let body = hostile_body(&mut rng);
                    let pos = hostile_position(&mut rng);
                    let time = hostile_time(&mut rng);
                    let terrain = hostile_scalar(&mut rng);
                    let radius = hostile_scalar(&mut rng);
                    let center = Vec3::new(pos.x, hostile_scalar(&mut rng), pos.z);
                    out.push(body.surface_height(pos, time).to_bits());
                    let normal = body.surface_normal(pos, time);
                    out.extend([normal.x.to_bits(), normal.y.to_bits(), normal.z.to_bits()]);
                    let flow = body.flow_velocity();
                    out.extend([flow.x.to_bits(), flow.y.to_bits(), flow.z.to_bits()]);
                    out.push(body.water_depth(pos, terrain, time).to_bits());
                    out.push(body.classify_shore(pos, terrain, time) as u32);
                    out.push(body.buoyancy_factor(center, radius, time).to_bits());
                }
                out
            }

            assert_eq!(run(SEED), run(SEED), "same seed must replay identically");
            assert_ne!(
                run(SEED),
                run(SEED ^ 0xA5),
                "different seeds should explore different cases"
            );
        }

        /// Shore distance is Lipschitz across a cell: the wave slope bounds the
        /// jump, so a classification boundary cannot be a discontinuity.
        #[test]
        fn shore_distance_across_a_cell_jumps_no_more_than_the_wave_slope() {
            const CELL: f32 = 0.5;
            let mut rng = Rng::new(0x5EED_2222);
            for _ in 0..200 {
                let body = moderate_body(&mut rng);
                let time = rng.range(0.0, 1000.0);
                let start = Vec3::new(rng.range(-1.0e4, 1.0e4), 0.0, rng.range(-1.0e4, 1.0e4));
                let terrain_slope = rng.range(-1.0, 1.0);
                let terrain0 = rng.range(-5.0, 5.0);
                // |Δalong| <= CELL, so |Δphase| <= CELL/length*TAU and
                // |Δsin| <= |Δphase|; the terrain adds |slope|*CELL.
                let bound = body.wave_amplitude.abs()
                    * std::f32::consts::TAU
                    * CELL
                    / body.wave_length.max(MIN_WAVE_LENGTH)
                    + terrain_slope.abs() * CELL
                    + 1.0e-3;
                let mut prev = body.shore_distance(start, terrain0, time);
                assert!(prev.is_finite());
                for i in 1..=20 {
                    let p = Vec3::new(start.x + i as f32 * CELL, start.y, start.z);
                    let terrain = terrain0 + terrain_slope * (p.x - start.x);
                    let distance = body.shore_distance(p, terrain, time);
                    assert!(
                        distance.is_finite(),
                        "shore distance {distance} for {body:?} at {p:?} t={time}"
                    );
                    assert!(
                        (distance - prev).abs() <= bound,
                        "shore distance jumped {} > {bound} between samples for {body:?} t={time}",
                        (distance - prev).abs()
                    );
                    prev = distance;
                }
            }
        }

        /// Wave phase: spatial and temporal periodicity, and the normal is the
        /// height gradient. Flow is horizontal with the requested magnitude.
        #[test]
        fn wave_and_flow_phases_are_periodic_and_consistent() {
            let mut rng = Rng::new(0x5EED_3333);
            for _ in 0..300 {
                let body = moderate_body(&mut rng);
                let pos = Vec3::new(rng.range(-1.0e3, 1.0e3), 0.0, rng.range(-1.0e3, 1.0e3));
                let time = rng.range(0.0, 100.0);
                let amplitude = effective_amplitude(&body) as f32;
                let horizontal = Vec3::new(body.wave_direction.x, 0.0, body.wave_direction.z);
                let dir = horizontal.normalize();
                let height = body.surface_height(pos, time);

                if amplitude > 0.0 && dir.length() > 0.5 {
                    // One wavelength along the direction changes nothing.
                    let shifted = body.surface_height(pos + dir * body.wave_length, time);
                    assert!(
                        (height - shifted).abs() <= amplitude * 1.0e-3 + 1.0e-5,
                        "not periodic in space: {height} vs {shifted} for {body:?}"
                    );
                }
                if amplitude > 0.0 && body.wave_speed.abs() > 1.0e-3 {
                    // One wave period in time changes nothing.
                    let period = 1.0 / body.wave_speed;
                    let later = body.surface_height(pos, time + period);
                    assert!(
                        (height - later).abs() <= amplitude * 1.0e-2 + 1.0e-5,
                        "not periodic in time: {height} vs {later} for {body:?} t={time}"
                    );
                }

                // dh/dx = -n.x/n.y: a rising slope leans the normal backwards.
                let eps = 1.0e-3;
                let normal = body.surface_normal(pos, time);
                for (offset, n_along) in [
                    (Vec3::new(eps, 0.0, 0.0), normal.x),
                    (Vec3::new(0.0, 0.0, eps), normal.z),
                ] {
                    let ahead = body.surface_height(pos + offset, time);
                    let rise = ahead - height;
                    let noise = amplitude * 1.0e-4 + 1.0e-6;
                    if rise > noise {
                        assert!(
                            n_along < 0.0,
                            "rising slope {rise} but normal leans along it: {normal:?} for {body:?}"
                        );
                    } else if rise < -noise {
                        assert!(
                            n_along > 0.0,
                            "falling slope {rise} but normal leans against it: {normal:?} for {body:?}"
                        );
                    }
                }

                let flow = body.flow_velocity();
                let speed = body.flow_speed.abs();
                if horizontal.length() >= 1.0e-3 && body.flow_speed.is_finite() {
                    assert!(
                        (flow.length() - speed).abs() <= speed * 1.0e-5 + 1.0e-6,
                        "flow magnitude {} != {speed} for {body:?}",
                        flow.length()
                    );
                }
            }
        }

        /// Failing-first pin: an overflowing wave slope must keep its sign.
        ///
        /// Half a wavelength along +X the wave descends, so the surface normal
        /// must lean towards +X. A huge amplitude on a millimetre wavelength
        /// overflows the f32 slope to `-inf`; the old sanitisation flattened
        /// that to `+f32::MAX` and flipped the normal to -X (uphill).
        #[test]
        fn overflowing_wave_slope_keeps_its_lean_direction() {
            let water = WaterBody {
                level: 0.0,
                wave_amplitude: f32::MAX,
                wave_length: MIN_WAVE_LENGTH,
                wave_speed: 0.0,
                wave_direction: Vec3::RIGHT,
                ..WaterBody::default()
            };
            let pos = Vec3::new(0.5 * MIN_WAVE_LENGTH, 0.0, 0.0);
            let normal = water.surface_normal(pos, 0.0);
            assert!(
                normal.x.is_finite() && normal.y.is_finite() && normal.z.is_finite(),
                "{normal:?}"
            );
            assert!(
                normal.x > 0.0,
                "normal must lean downhill (+X), got {normal:?}"
            );
            assert!((normal.length() - 1.0).abs() <= 1.0e-4, "{normal:?}");
        }
    }
}
