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
    fn normal_from_slope(slope: f32, direction: Vec3) -> Vec3 {
        let slope = if slope.is_finite() { slope } else { f32::MAX };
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
}
