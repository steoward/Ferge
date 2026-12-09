use ow_math::Vec2;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DeviceType {
    Keyboard,
    Mouse,
    Gamepad,
    Touch,
    VRController,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Device {
    pub device_type: DeviceType,
    pub id: u32,
    pub name: String,
}

impl Device {
    pub fn new(device_type: DeviceType, id: u32, name: impl Into<String>) -> Self {
        Self {
            device_type,
            id,
            name: name.into(),
        }
    }
}

#[derive(Debug, Clone)]
pub struct Keyboard {
    pub device: Device,
    pub keys: [bool; 256],
    pub prev_keys: [bool; 256],
}

impl Keyboard {
    pub fn new(id: u32) -> Self {
        Self {
            device: Device::new(DeviceType::Keyboard, id, "Keyboard"),
            keys: [false; 256],
            prev_keys: [false; 256],
        }
    }

    pub fn is_pressed(&self, key: u8) -> bool {
        self.keys[key as usize]
    }

    pub fn is_just_pressed(&self, key: u8) -> bool {
        self.keys[key as usize] && !self.prev_keys[key as usize]
    }

    pub fn is_just_released(&self, key: u8) -> bool {
        !self.keys[key as usize] && self.prev_keys[key as usize]
    }

    pub fn update(&mut self) {
        self.prev_keys = self.keys;
    }

    pub fn set_key(&mut self, key: u8, pressed: bool) {
        self.keys[key as usize] = pressed;
    }

    /// Releases every key without touching the previous-frame snapshot.
    ///
    /// The next [`Keyboard::update`] therefore reports the keys that were held
    /// as just released, which is what focus loss should look like.
    pub fn clear(&mut self) {
        self.keys = [false; 256];
    }

    pub fn any_pressed(&self) -> bool {
        self.keys.iter().any(|&pressed| pressed)
    }
}

#[derive(Debug, Clone)]
pub struct Mouse {
    pub device: Device,
    pub position: Vec2,
    pub prev_position: Vec2,
    pub delta: Vec2,
    pub buttons: [bool; 8],
    pub prev_buttons: [bool; 8],
    pub wheel: f32,
    pub prev_wheel: f32,
}

impl Mouse {
    pub fn new(id: u32) -> Self {
        Self {
            device: Device::new(DeviceType::Mouse, id, "Mouse"),
            position: Vec2::ZERO,
            prev_position: Vec2::ZERO,
            delta: Vec2::ZERO,
            buttons: [false; 8],
            prev_buttons: [false; 8],
            wheel: 0.0,
            prev_wheel: 0.0,
        }
    }

    pub fn is_pressed(&self, button: u8) -> bool {
        self.buttons.get(button as usize).copied().unwrap_or(false)
    }

    pub fn is_just_pressed(&self, button: u8) -> bool {
        let index = button as usize;
        self.buttons.get(index).copied().unwrap_or(false)
            && !self.prev_buttons.get(index).copied().unwrap_or(false)
    }

    pub fn is_just_released(&self, button: u8) -> bool {
        let index = button as usize;
        !self.buttons.get(index).copied().unwrap_or(false)
            && self.prev_buttons.get(index).copied().unwrap_or(false)
    }

    pub fn update(&mut self) {
        // Delta must be computed from the previous frame before the snapshot
        // is advanced, otherwise it is always zero.
        self.delta = self.position - self.prev_position;
        self.prev_position = self.position;
        self.prev_buttons = self.buttons;
        self.prev_wheel = self.wheel;
        self.wheel = 0.0;
    }

    /// Sets an absolute cursor position.
    pub fn set_position(&mut self, x: f32, y: f32) {
        self.position = Vec2::new(x, y);
    }

    /// Moves the cursor relative to its current position.
    pub fn move_by(&mut self, dx: f32, dy: f32) {
        self.position = Vec2::new(self.position.x + dx, self.position.y + dy);
    }

    pub fn set_button(&mut self, button: u8, pressed: bool) {
        if let Some(slot) = self.buttons.get_mut(button as usize) {
            *slot = pressed;
        }
    }

    pub fn clear_buttons(&mut self) {
        self.buttons = [false; 8];
    }

    pub fn add_wheel(&mut self, delta: f32) {
        self.wheel += delta;
    }
}

#[derive(Debug, Clone)]
pub struct Gamepad {
    pub device: Device,
    pub buttons: [bool; 16],
    pub prev_buttons: [bool; 16],
    pub left_stick: Vec2,
    pub right_stick: Vec2,
    pub left_trigger: f32,
    pub right_trigger: f32,
    pub left_stick_dead_zone: f32,
    pub right_stick_dead_zone: f32,
}

/// Applies a radial dead zone and rescales the remaining range so that the
/// output goes from 0 at the edge of the dead zone to 1 at full deflection.
fn apply_stick_dead_zone(stick: Vec2, dead_zone: f32) -> Vec2 {
    let dead_zone = if dead_zone.is_finite() {
        dead_zone.clamp(0.0, 1.0)
    } else {
        0.0
    };
    let length = stick.length();
    if !length.is_finite() || length <= dead_zone {
        return Vec2::ZERO;
    }
    if dead_zone >= 1.0 {
        return Vec2::ZERO;
    }
    let magnitude = ((length.min(1.0) - dead_zone) / (1.0 - dead_zone)).clamp(0.0, 1.0);
    stick.normalize() * magnitude
}

fn clamp_axis(value: f32) -> f32 {
    if value.is_nan() {
        0.0
    } else {
        value.clamp(-1.0, 1.0)
    }
}

impl Gamepad {
    pub fn new(id: u32) -> Self {
        Self {
            device: Device::new(DeviceType::Gamepad, id, format!("Gamepad {}", id)),
            buttons: [false; 16],
            prev_buttons: [false; 16],
            left_stick: Vec2::ZERO,
            right_stick: Vec2::ZERO,
            left_trigger: 0.0,
            right_trigger: 0.0,
            left_stick_dead_zone: 0.15,
            right_stick_dead_zone: 0.15,
        }
    }

    pub fn is_pressed(&self, button: u8) -> bool {
        self.buttons.get(button as usize).copied().unwrap_or(false)
    }

    pub fn is_just_pressed(&self, button: u8) -> bool {
        let index = button as usize;
        self.buttons.get(index).copied().unwrap_or(false)
            && !self.prev_buttons.get(index).copied().unwrap_or(false)
    }

    pub fn is_just_released(&self, button: u8) -> bool {
        let index = button as usize;
        !self.buttons.get(index).copied().unwrap_or(false)
            && self.prev_buttons.get(index).copied().unwrap_or(false)
    }

    pub fn get_left_stick(&self) -> Vec2 {
        apply_stick_dead_zone(self.left_stick, self.left_stick_dead_zone)
    }

    pub fn get_right_stick(&self) -> Vec2 {
        apply_stick_dead_zone(self.right_stick, self.right_stick_dead_zone)
    }

    pub fn is_left_trigger_pressed(&self, threshold: f32) -> bool {
        let threshold = threshold.clamp(0.0, 1.0);
        self.left_trigger > 0.0 && self.left_trigger >= threshold
    }

    pub fn is_right_trigger_pressed(&self, threshold: f32) -> bool {
        let threshold = threshold.clamp(0.0, 1.0);
        self.right_trigger > 0.0 && self.right_trigger >= threshold
    }

    pub fn update(&mut self) {
        self.prev_buttons = self.buttons;
    }

    pub fn set_button(&mut self, button: u8, pressed: bool) {
        if let Some(slot) = self.buttons.get_mut(button as usize) {
            *slot = pressed;
        }
    }

    pub fn clear_buttons(&mut self) {
        self.buttons = [false; 16];
    }

    pub fn set_left_stick(&mut self, x: f32, y: f32) {
        self.left_stick = Vec2::new(clamp_axis(x), clamp_axis(y));
    }

    pub fn set_right_stick(&mut self, x: f32, y: f32) {
        self.right_stick = Vec2::new(clamp_axis(x), clamp_axis(y));
    }

    pub fn set_left_trigger(&mut self, value: f32) {
        self.left_trigger = if value.is_nan() {
            0.0
        } else {
            value.clamp(0.0, 1.0)
        };
    }

    pub fn set_right_trigger(&mut self, value: f32) {
        self.right_trigger = if value.is_nan() {
            0.0
        } else {
            value.clamp(0.0, 1.0)
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn assert_vec2_near(actual: Vec2, expected: Vec2, epsilon: f32) {
        assert!(
            (actual.x - expected.x).abs() <= epsilon && (actual.y - expected.y).abs() <= epsilon,
            "expected {expected:?}, got {actual:?}"
        );
    }

    #[test]
    fn keyboard_tracks_edges_across_updates() {
        let mut keyboard = Keyboard::new(0);
        keyboard.set_key(10, true);
        assert!(keyboard.is_pressed(10));
        assert!(keyboard.is_just_pressed(10));
        assert!(!keyboard.is_just_released(10));

        keyboard.update();
        assert!(keyboard.is_pressed(10));
        assert!(!keyboard.is_just_pressed(10));

        keyboard.set_key(10, false);
        assert!(keyboard.is_just_released(10));
        keyboard.update();
        assert!(!keyboard.is_just_released(10));
    }

    #[test]
    fn keyboard_clear_releases_all_keys_but_keeps_previous_snapshot() {
        let mut keyboard = Keyboard::new(0);
        keyboard.set_key(1, true);
        keyboard.set_key(200, true);
        keyboard.update();

        keyboard.clear();
        assert!(!keyboard.any_pressed());
        assert!(keyboard.is_just_released(1));
        assert!(keyboard.is_just_released(200));

        keyboard.update();
        assert!(!keyboard.is_just_released(1));
    }

    #[test]
    fn mouse_delta_is_previous_to_current_and_resets() {
        let mut mouse = Mouse::new(0);
        mouse.set_position(10.0, 20.0);
        mouse.update();
        assert_eq!(mouse.delta, Vec2::new(10.0, 20.0));

        mouse.update();
        assert_eq!(mouse.delta, Vec2::ZERO);

        mouse.move_by(5.0, -5.0);
        mouse.update();
        assert_eq!(mouse.delta, Vec2::new(5.0, -5.0));
    }

    #[test]
    fn mouse_delta_accumulates_multiple_moves_between_updates() {
        let mut mouse = Mouse::new(0);
        mouse.move_by(1.0, 2.0);
        mouse.move_by(3.0, 4.0);
        mouse.update();
        assert_eq!(mouse.delta, Vec2::new(4.0, 6.0));
    }

    #[test]
    fn mouse_set_position_is_absolute() {
        let mut mouse = Mouse::new(0);
        mouse.set_position(100.0, 200.0);
        mouse.set_position(1.0, 2.0);
        assert_eq!(mouse.position, Vec2::new(1.0, 2.0));
    }

    #[test]
    fn mouse_wheel_accumulates_then_resets() {
        let mut mouse = Mouse::new(0);
        mouse.add_wheel(1.0);
        mouse.add_wheel(0.5);
        assert_eq!(mouse.wheel, 1.5);

        mouse.update();
        assert_eq!(mouse.wheel, 0.0);
        assert_eq!(mouse.prev_wheel, 1.5);
    }

    #[test]
    fn mouse_out_of_range_button_is_ignored_instead_of_panicking() {
        let mut mouse = Mouse::new(0);
        mouse.set_button(8, true);
        mouse.set_button(u8::MAX, true);
        assert!(!mouse.is_pressed(8));
        assert!(!mouse.is_just_pressed(8));
        assert!(!mouse.is_just_released(8));
    }

    #[test]
    fn mouse_button_edges_across_updates() {
        let mut mouse = Mouse::new(0);
        mouse.set_button(0, true);
        assert!(mouse.is_just_pressed(0));
        mouse.update();
        assert!(!mouse.is_just_pressed(0));
        mouse.set_button(0, false);
        assert!(mouse.is_just_released(0));
    }

    #[test]
    fn gamepad_dead_zone_is_radial_and_symmetric() {
        let mut gamepad = Gamepad::new(0);
        gamepad.left_stick_dead_zone = 0.2;

        gamepad.set_left_stick(0.1, 0.0);
        assert_eq!(gamepad.get_left_stick(), Vec2::ZERO);
        gamepad.set_left_stick(-0.1, 0.0);
        assert_eq!(gamepad.get_left_stick(), Vec2::ZERO);

        gamepad.set_left_stick(0.5, 0.0);
        let right = gamepad.get_left_stick();
        gamepad.set_left_stick(-0.5, 0.0);
        let left = gamepad.get_left_stick();
        assert_vec2_near(left, Vec2::new(-right.x, right.y), 1e-6);
        assert!((right.length() - left.length()).abs() <= 1e-6);
    }

    #[test]
    fn gamepad_dead_zone_rescales_to_unit_range() {
        let mut gamepad = Gamepad::new(0);
        gamepad.left_stick_dead_zone = 0.2;

        gamepad.set_left_stick(0.2, 0.0);
        assert_eq!(gamepad.get_left_stick(), Vec2::ZERO);

        gamepad.set_left_stick(0.6, 0.0);
        assert_vec2_near(gamepad.get_left_stick(), Vec2::new(0.5, 0.0), 1e-6);

        gamepad.set_left_stick(1.0, 0.0);
        assert_vec2_near(gamepad.get_left_stick(), Vec2::new(1.0, 0.0), 1e-6);
    }

    #[test]
    fn gamepad_stick_axes_are_clamped() {
        let mut gamepad = Gamepad::new(0);
        gamepad.set_left_stick(2.0, -3.0);
        assert_eq!(gamepad.left_stick, Vec2::new(1.0, -1.0));
        gamepad.set_right_stick(f32::INFINITY, f32::NEG_INFINITY);
        assert_eq!(gamepad.right_stick, Vec2::new(1.0, -1.0));
        gamepad.set_left_stick(f32::NAN, 0.5);
        assert_eq!(gamepad.left_stick, Vec2::new(0.0, 0.5));
    }

    #[test]
    fn gamepad_trigger_is_clamped_and_thresholded() {
        let mut gamepad = Gamepad::new(0);
        gamepad.set_left_trigger(1.5);
        assert_eq!(gamepad.left_trigger, 1.0);
        gamepad.set_right_trigger(-0.5);
        assert_eq!(gamepad.right_trigger, 0.0);

        gamepad.set_left_trigger(0.5);
        assert!(gamepad.is_left_trigger_pressed(0.5));
        assert!(!gamepad.is_left_trigger_pressed(0.51));
        assert!(!gamepad.is_right_trigger_pressed(0.0));
    }

    #[test]
    fn gamepad_out_of_range_button_is_ignored_instead_of_panicking() {
        let mut gamepad = Gamepad::new(0);
        gamepad.set_button(16, true);
        gamepad.set_button(u8::MAX, true);
        assert!(!gamepad.is_pressed(16));
        assert!(!gamepad.is_just_pressed(16));
        assert!(!gamepad.is_just_released(16));
    }

    #[test]
    fn gamepad_button_edges_across_updates() {
        let mut gamepad = Gamepad::new(0);
        gamepad.set_button(3, true);
        assert!(gamepad.is_just_pressed(3));
        gamepad.update();
        assert!(!gamepad.is_just_pressed(3));
        gamepad.set_button(3, false);
        assert!(gamepad.is_just_released(3));
    }

    #[test]
    fn gamepad_clear_buttons_releases_all_buttons() {
        let mut gamepad = Gamepad::new(0);
        gamepad.set_button(0, true);
        gamepad.set_button(15, true);
        gamepad.clear_buttons();
        assert!(!gamepad.is_pressed(0));
        assert!(!gamepad.is_pressed(15));
    }
}
