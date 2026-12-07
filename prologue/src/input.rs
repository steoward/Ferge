//! Player input mapping.
//!
//! Keyboard + mouse are read from the engine window. Automated runs use
//! [`crate::smoke::Navigator`] instead, which derives its input from the live
//! mission state rather than from a fixed frame script.

use ow_platform::NativeWindow;

#[derive(Clone, Copy, Debug, Default)]
pub struct PlayerInput {
    /// -1..1 strafe (A/D)
    pub right: f32,
    /// -1..1 forward (W/S)
    pub forward: f32,
    /// Camera yaw delta this frame, radians.
    pub look_yaw: f32,
    /// Camera pitch delta this frame, radians.
    pub look_pitch: f32,
    pub sprint: bool,
    pub jump: bool,
    pub aim: bool,
    pub shoot: bool,
    pub reload: bool,
    pub interact: bool,
    pub enter_exit: bool,
    /// Mouse sensitivity multiplier (wheel / settings).
    pub sensitivity: f32,
    /// Absolute mouse movement, used by smoke screenshots.
    pub mouse_dx: f32,
    pub mouse_dy: f32,
}

impl PlayerInput {
    pub fn move_length(&self) -> f32 {
        (self.forward * self.forward + self.right * self.right).sqrt().min(1.0)
    }

    pub fn is_moving(&self) -> bool {
        self.move_length() > 0.08
    }
}

pub struct InputState {
    prev_interact: bool,
    prev_enter: bool,
    prev_reload: bool,
    prev_jump: bool,
    prev_shoot: bool,
    mouse_sensitivity: f32,
    invert_y: bool,
}

impl Default for InputState {
    fn default() -> Self {
        Self {
            prev_interact: false,
            prev_enter: false,
            prev_reload: false,
            prev_jump: false,
            prev_shoot: false,
            mouse_sensitivity: 0.0022,
            invert_y: false,
        }
    }
}

impl InputState {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn set_sensitivity(&mut self, s: f32) {
        self.mouse_sensitivity = s.max(0.0002);
    }

    pub fn set_invert_y(&mut self, invert: bool) {
        self.invert_y = invert;
    }

    /// Samples the window. Edge-triggered actions stay true for one frame.
    pub fn sample(&mut self, window: &NativeWindow) -> PlayerInput {
        let mut right = 0.0;
        if window.is_d_down() || window.is_right_down() {
            right += 1.0;
        }
        if window.is_a_down() || window.is_left_down() {
            right -= 1.0;
        }

        let mut forward = 0.0;
        if window.is_w_down() || window.is_up_down() {
            forward += 1.0;
        }
        if window.is_s_down() || window.is_down_down() {
            forward -= 1.0;
        }

        let (mdx, mdy) = window.mouse_delta();
        let sens = self.mouse_sensitivity;
        let yaw = -mdx * sens;
        let pitch = if self.invert_y { mdy * sens } else { -mdy * sens };

        let interact_raw = window.is_e_down();
        let enter_raw = window.is_f_down();
        let reload_raw = window.is_key_down(0x52); // 'R'
        let jump_raw = window.is_space_down();
        let shoot_raw = window.is_left_mouse_down();

        let interact = interact_raw && !self.prev_interact;
        let enter = enter_raw && !self.prev_enter;
        let reload = reload_raw && !self.prev_reload;
        let jump = jump_raw && !self.prev_jump;
        let shoot = shoot_raw; // held, weapons handle cadence

        self.prev_interact = interact_raw;
        self.prev_enter = enter_raw;
        self.prev_reload = reload_raw;
        self.prev_jump = jump_raw;
        self.prev_shoot = shoot_raw;

        PlayerInput {
            right,
            forward,
            look_yaw: yaw,
            look_pitch: pitch,
            sprint: window.is_shift_down(),
            jump,
            aim: window.is_right_mouse_down(),
            shoot,
            reload,
            interact,
            enter_exit: enter,
            sensitivity: sens,
            mouse_dx: mdx,
            mouse_dy: mdy,
        }
    }

    pub fn prev_shoot(&self) -> bool {
        self.prev_shoot
    }
}
