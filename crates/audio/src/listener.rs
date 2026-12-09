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
        sanitize_direction(self.forward.cross(self.up), Vec3::RIGHT)
    }
}

impl Default for AudioListener {
    fn default() -> Self {
        Self::new()
    }
}
