use ow_math::Vec3;

use crate::mixer::{sanitize_direction, sanitize_vec3};

#[derive(Debug, Clone)]
pub struct AudioListener {
    pub position: Vec3,
    pub forward: Vec3,
    pub up: Vec3,
    pub velocity: Vec3,
    pub volume: f32,
}

impl AudioListener {
    pub fn new() -> Self {
        Self {
            position: Vec3::ZERO,
            forward: Vec3::FORWARD,
            up: Vec3::UP,
            velocity: Vec3::ZERO,
            volume: 1.0,
        }
    }

    /// Non-finite positions keep the previous value.
    pub fn with_position(mut self, position: Vec3) -> Self {
        self.position = sanitize_vec3(position, self.position);
        self
    }

    /// Non-finite (or degenerate) directions keep the previous orientation.
    pub fn with_orientation(mut self, forward: Vec3, up: Vec3) -> Self {
        self.forward = sanitize_direction(forward, self.forward);
        self.up = sanitize_direction(up, self.up);
        self
    }

    /// Non-finite velocities become zero.
    pub fn with_velocity(mut self, velocity: Vec3) -> Self {
        self.velocity = sanitize_vec3(velocity, Vec3::ZERO);
        self
    }

    /// Clamps to `0..=1`; non-finite values silence the listener.
    pub fn with_volume(mut self, volume: f32) -> Self {
        self.volume = if volume.is_finite() {
            volume.clamp(0.0, 1.0)
        } else {
            0.0
        };
        self
    }

    pub fn get_right(&self) -> Vec3 {
        // Normalise each axis first: the raw cross product of two huge finite
        // vectors overflows to infinity and would collapse to the fallback.
        let forward = sanitize_direction(self.forward, Vec3::ZERO);
        let up = sanitize_direction(self.up, Vec3::ZERO);
        // Degenerate orientations fall back to zero (centre pan) instead of an
        // arbitrary world axis, which would pan hard right regardless of the
        // listener's actual facing.
        sanitize_direction(forward.cross(up), Vec3::ZERO)
    }
}

impl Default for AudioListener {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn get_right_is_unit_for_a_huge_forward() {
        // AV2-13: a huge finite direction must not collapse to zero.
        let listener = AudioListener::new().with_orientation(Vec3::new(1.0e30, 0.0, 0.0), Vec3::UP);
        let right = listener.get_right();
        assert!(
            (right.length() - 1.0).abs() < 1.0e-5,
            "not unit length: {right:?}"
        );
    }

    #[test]
    fn get_right_is_unit_for_two_huge_axes() {
        // The cross product of two huge finite axes overflows to infinity
        // before normalisation, so both axes must be normalised first.
        let listener = AudioListener::new()
            .with_orientation(Vec3::new(1.0e30, 0.0, 0.0), Vec3::new(0.0, 1.0e30, 0.0));
        let right = listener.get_right();
        assert!(
            (right.length() - 1.0).abs() < 1.0e-5,
            "not unit length: {right:?}"
        );
        assert!(
            (right.dot(&listener.forward)).abs() < 1.0e-5
                && (right.dot(&listener.up)).abs() < 1.0e-5,
            "right is not perpendicular to the axes: {right:?}"
        );
    }

    #[test]
    fn degenerate_orientation_pans_to_the_centre() {
        // AV2-13: a parallel forward/up pair used to fall back to world +X,
        // which panned every source hard right regardless of facing.
        let listener = AudioListener::new().with_orientation(Vec3::UP, Vec3::UP);
        assert_eq!(listener.get_right(), Vec3::ZERO);
        assert_eq!(
            crate::mixer::spatial_pan(Vec3::new(5.0, 0.0, 0.0), listener.get_right()),
            0.0
        );
    }
}
