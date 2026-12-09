//! Water bodies: surface waves, flow, buoyancy and shoreline classification.

use std::f32::consts::TAU;

use ow_math::Vec3;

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

    /// Phase of the wave field at `pos` and `time`.
    fn wave_phase(&self, pos: Vec3, time: f32) -> f32 {
        let dir = self.wave_direction.normalize();
        let along = pos.x * dir.x + pos.z * dir.z;
        along / self.wave_length.max(1.0e-4) * TAU - time * self.wave_speed * TAU
    }

    /// Height of the water surface at `pos` for the given time.
    pub fn surface_height(&self, pos: Vec3, time: f32) -> f32 {
        self.level + self.wave_amplitude * self.wave_phase(pos, time).sin()
    }

    /// Unit normal of the water surface at `pos`.
    pub fn surface_normal(&self, pos: Vec3, time: f32) -> Vec3 {
        let dir = self.wave_direction.normalize();
        let phase = self.wave_phase(pos, time);
        let slope = self.wave_amplitude * phase.cos() * TAU / self.wave_length.max(1.0e-4);
        Vec3::new(-slope * dir.x, 1.0, -slope * dir.z).normalize()
    }

    /// Horizontal velocity of the current.
    pub fn flow_velocity(&self) -> Vec3 {
        self.flow_direction.normalize() * self.flow_speed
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
    /// below the water surface. A fully submerged body returns 1, one floating
    /// exactly at the waterline returns 0.5, one clear of the water returns 0.
    pub fn buoyancy_factor(&self, center: Vec3, radius: f32, time: f32) -> f32 {
        let radius = radius.abs();
        let surface = self.surface_height(center, time);
        if radius <= 1.0e-6 {
            return if center.y < surface { 1.0 } else { 0.0 };
        }
        let bottom = center.y - radius;
        let submerged = (surface - bottom).clamp(0.0, 2.0 * radius);
        submerged / (2.0 * radius)
    }

    /// Classifies a terrain point against the water surface using
    /// `shoreline_width` as the shallow-water band on both sides of the
    /// waterline.
    pub fn classify_shore(&self, pos: Vec3, terrain_height: f32, time: f32) -> ShoreZone {
        let depth = self.water_depth(pos, terrain_height, time);
        if depth > self.shoreline_width {
            ShoreZone::Underwater
        } else if depth > 0.0 {
            ShoreZone::Shoreline
        } else if depth > -self.shoreline_width {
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
}
