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
    /// A key that was down in the previous frame and is pressed again before
    /// the next update (focus loss + re-press, release + re-press).
    pub(crate) pending_press: [bool; 256],
    /// A key press that started since the last update, even if it was already
    /// released again (a sub-frame tap). Consumed by an update that opts into
    /// tap latching, see [`InputSystem::set_latch_sub_frame_taps`].
    ///
    /// [`InputSystem::set_latch_sub_frame_taps`]: crate::InputSystem::set_latch_sub_frame_taps
    pub(crate) pending_tap: [bool; 256],
    /// A released tap whose press was synthesized into `prev_keys` by the last
    /// latching update. Set for exactly one frame, marking the second half of
    /// the two-frame tap contract (`Pressed` on the tap's update, `Released` on
    /// this one). A modifier gate must not read it as "still held" - the tap
    /// was already counted on its press frame - while the key's own action
    /// reports its release from it.
    pub(crate) tap_release: [bool; 256],
}

impl Keyboard {
    pub fn new(id: u32) -> Self {
        Self {
            device: Device::new(DeviceType::Keyboard, id, "Keyboard"),
            keys: [false; 256],
            prev_keys: [false; 256],
            pending_press: [false; 256],
            pending_tap: [false; 256],
            tap_release: [false; 256],
        }
    }

    pub fn is_pressed(&self, key: u8) -> bool {
        self.keys.get(key as usize).copied().unwrap_or(false)
    }

    pub fn is_just_pressed(&self, key: u8) -> bool {
        let index = key as usize;
        self.keys.get(index).copied().unwrap_or(false)
            && !self.prev_keys.get(index).copied().unwrap_or(false)
    }

    pub fn is_just_released(&self, key: u8) -> bool {
        let index = key as usize;
        !self.keys.get(index).copied().unwrap_or(false)
            && self.prev_keys.get(index).copied().unwrap_or(false)
    }

    /// Whether a re-press was latched since the last update.
    pub fn pending_press(&self, key: u8) -> bool {
        self.pending_press
            .get(key as usize)
            .copied()
            .unwrap_or(false)
    }

    /// Whether a press started since the last update, even one that was
    /// already released again (a tap shorter than a frame).
    pub fn pending_tap(&self, key: u8) -> bool {
        self.pending_tap
            .get(key as usize)
            .copied()
            .unwrap_or(false)
    }

    /// Whether the last update synthesized this key's press into `prev_keys`
    /// because of a released tap. True for exactly the following frame.
    pub(crate) fn tap_release(&self, key: u8) -> bool {
        self.tap_release
            .get(key as usize)
            .copied()
            .unwrap_or(false)
    }

    pub fn update(&mut self) {
        self.update_with_taps(false);
    }

    /// Snapshots the frame. With `latch_taps` a press that was released before
    /// this update is remembered as pressed for one more frame, so the next
    /// update reports its release instead of losing the whole tap. That is the
    /// two-frame tap contract: the tap reports `Pressed` on the first update
    /// and `Released` on the second.
    pub(crate) fn update_with_taps(&mut self, latch_taps: bool) {
        for index in 0..self.keys.len() {
            // Only a tap that is already over needs a synthesized press: a key
            // still held has a real previous state anyway.
            let synthesized = latch_taps && self.pending_tap[index] && !self.keys[index];
            self.prev_keys[index] = self.keys[index] || synthesized;
            self.tap_release[index] = synthesized;
        }
        self.pending_press = [false; 256];
        self.pending_tap = [false; 256];
    }

    pub fn set_key(&mut self, key: u8, pressed: bool) {
        let index = key as usize;
        if pressed && !self.keys[index] {
            self.pending_tap[index] = true;
            if self.prev_keys[index] {
                self.pending_press[index] = true;
            }
        }
        self.keys[index] = pressed;
    }

    /// Releases every key without touching the previous-frame snapshot.
    ///
    /// The next [`Keyboard::update`] therefore reports the keys that were held
    /// as just released, which is what focus loss should look like.
    pub fn clear(&mut self) {
        self.keys = [false; 256];
        self.pending_press = [false; 256];
        self.pending_tap = [false; 256];
        self.tap_release = [false; 256];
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
    /// Wheel accumulated during the frame that was just consumed by
    /// [`Mouse::update`]. Kept so callers can still read it afterwards.
    pub consumed_wheel: f32,
    /// Button edges latched by the last [`Mouse::update`].
    pub consumed_pressed: [bool; 8],
    pub consumed_released: [bool; 8],
    /// Whether the delta origin has been established, by an absolute position
    /// or by the first relative move. Until then [`Mouse::update`] reports a
    /// zero delta instead of jumping from `(0, 0)`.
    pub position_primed: bool,
    /// A button that was down in the previous frame and is pressed again
    /// before the next update.
    pub(crate) pending_press: [bool; 8],
    /// A button press that started since the last update, even if already
    /// released again (a sub-frame tap).
    pub(crate) pending_tap: [bool; 8],
}

fn is_finite_vec2(value: Vec2) -> bool {
    value.x.is_finite() && value.y.is_finite()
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
            consumed_wheel: 0.0,
            consumed_pressed: [false; 8],
            consumed_released: [false; 8],
            position_primed: false,
            pending_press: [false; 8],
            pending_tap: [false; 8],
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

    /// Edge latched by the last update, still queryable afterwards.
    pub fn consumed_just_pressed(&self, button: u8) -> bool {
        self.consumed_pressed
            .get(button as usize)
            .copied()
            .unwrap_or(false)
    }

    /// Edge latched by the last update, still queryable afterwards.
    pub fn consumed_just_released(&self, button: u8) -> bool {
        self.consumed_released
            .get(button as usize)
            .copied()
            .unwrap_or(false)
    }

    /// Whether a re-press was latched since the last update.
    pub fn pending_press(&self, button: u8) -> bool {
        self.pending_press
            .get(button as usize)
            .copied()
            .unwrap_or(false)
    }

    /// Whether a press started since the last update, even one that was
    /// already released again (a tap shorter than a frame).
    pub fn pending_tap(&self, button: u8) -> bool {
        self.pending_tap
            .get(button as usize)
            .copied()
            .unwrap_or(false)
    }

    /// Wheel for the most recent input, whether or not an update consumed it.
    pub fn wheel_value(&self) -> f32 {
        let pending = if self.wheel.is_finite() { self.wheel } else { 0.0 };
        let consumed = if self.consumed_wheel.is_finite() {
            self.consumed_wheel
        } else {
            0.0
        };
        pending + consumed
    }

    pub fn update(&mut self) {
        self.update_with_taps(false);
    }

    /// Snapshots the frame. With `latch_taps` a press that was released before
    /// this update is remembered as pressed for one more frame, so the next
    /// update reports its release instead of losing the whole tap. That is the
    /// two-frame tap contract: the tap reports `Pressed` on the first update
    /// and `Released` on the second.
    pub(crate) fn update_with_taps(&mut self, latch_taps: bool) {
        // Public fields can be written directly: repair non-finite poison
        // before it can leak into `delta` (and from there into `prev_position`
        // for another frame).
        if !is_finite_vec2(self.position) {
            self.position = if is_finite_vec2(self.prev_position) {
                self.prev_position
            } else {
                Vec2::ZERO
            };
        }
        if !is_finite_vec2(self.prev_position) {
            // No trustworthy origin: adopt the current (already repaired)
            // position instead of delta-ing from (0, 0), which would report
            // the whole cursor position as a phantom look delta.
            self.prev_position = self.position;
        }
        if !self.wheel.is_finite() {
            self.wheel = 0.0;
        }
        if !self.prev_wheel.is_finite() {
            self.prev_wheel = 0.0;
        }

        if self.position_primed {
            self.delta = self.position - self.prev_position;
        } else {
            // No origin yet: consume the initial placement instead of
            // reporting the whole distance from `(0, 0)`. The origin stays
            // unprimed so the first absolute placement still primes it.
            self.delta = Vec2::ZERO;
        }
        if !is_finite_vec2(self.delta) {
            self.delta = Vec2::ZERO;
        }
        self.prev_position = self.position;

        for index in 0..self.buttons.len() {
            self.consumed_pressed[index] = self.buttons[index] && !self.prev_buttons[index];
            self.consumed_released[index] = !self.buttons[index] && self.prev_buttons[index];
            self.prev_buttons[index] =
                self.buttons[index] || (latch_taps && self.pending_tap[index]);
        }
        self.consumed_wheel = self.wheel;
        self.prev_wheel = self.wheel;
        self.wheel = 0.0;
        self.pending_press = [false; 8];
        self.pending_tap = [false; 8];
    }

    /// Sets an absolute cursor position. Non-finite components are rejected.
    ///
    /// The first accepted position primes the delta origin, so it does not
    /// produce a delta measured from `(0, 0)`. A non-finite delta origin left
    /// by a direct field write is repaired the same way.
    pub fn set_position(&mut self, x: f32, y: f32) {
        if !x.is_finite() || !y.is_finite() {
            return;
        }
        let next = Vec2::new(x, y);
        if !self.position_primed || !is_finite_vec2(self.prev_position) {
            self.prev_position = next;
            self.position_primed = true;
            self.delta = Vec2::ZERO;
        }
        self.position = next;
    }

    /// Moves the cursor relative to its current position.
    ///
    /// Non-finite components are ignored. A non-finite current position (only
    /// possible through a direct field write) is recovered from the previous
    /// one so the move is not swallowed.
    pub fn move_by(&mut self, dx: f32, dy: f32) {
        if !is_finite_vec2(self.position) {
            self.position = if is_finite_vec2(self.prev_position) {
                self.prev_position
            } else {
                Vec2::ZERO
            };
        }
        if !self.position_primed {
            self.prev_position = self.position;
            self.position_primed = true;
        }
        let dx = if dx.is_finite() { dx } else { 0.0 };
        let dy = if dy.is_finite() { dy } else { 0.0 };
        self.position = Vec2::new(self.position.x + dx, self.position.y + dy);
    }

    pub fn set_button(&mut self, button: u8, pressed: bool) {
        let index = button as usize;
        if let Some(slot) = self.buttons.get_mut(index) {
            if *slot != pressed {
                if pressed && !*slot {
                    self.pending_tap[index] = true;
                    if self.prev_buttons[index] {
                        self.pending_press[index] = true;
                    }
                }
                *slot = pressed;
                self.consumed_pressed[index] = false;
                self.consumed_released[index] = false;
            }
        }
    }

    pub fn clear_buttons(&mut self) {
        self.buttons = [false; 8];
    }

    /// Releases buttons and pending wheel, and invalidates the delta origin.
    ///
    /// The next absolute placement (or relative move) primes the origin again,
    /// so cursor travel while unfocused is not reported as a delta.
    /// `prev_buttons` is intentionally kept so the next update reports the
    /// releases exactly once.
    pub fn clear(&mut self) {
        self.buttons = [false; 8];
        self.consumed_pressed = [false; 8];
        self.consumed_released = [false; 8];
        self.pending_press = [false; 8];
        self.pending_tap = [false; 8];
        self.wheel = 0.0;
        self.consumed_wheel = 0.0;
        self.delta = Vec2::ZERO;
        self.position = if is_finite_vec2(self.position) {
            self.position
        } else {
            Vec2::ZERO
        };
        self.prev_position = self.position;
        self.position_primed = false;
    }

    pub fn add_wheel(&mut self, delta: f32) {
        if !delta.is_finite() {
            return;
        }
        self.wheel += delta;
        if !self.wheel.is_finite() {
            self.wheel = 0.0;
        }
        // New pending input supersedes the value consumed last frame.
        self.consumed_wheel = 0.0;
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
    pub prev_left_stick: Vec2,
    pub prev_right_stick: Vec2,
    pub prev_left_trigger: f32,
    pub prev_right_trigger: f32,
    /// Button edges latched by the last [`Gamepad::update`].
    pub consumed_pressed: [bool; 16],
    pub consumed_released: [bool; 16],
    /// A button that was down in the previous frame and is pressed again
    /// before the next update.
    pub(crate) pending_press: [bool; 16],
    /// A button press that started since the last update, even if already
    /// released again (a sub-frame tap).
    pub(crate) pending_tap: [bool; 16],
}

/// Applies a radial dead zone and rescales the remaining range so that the
/// output goes from 0 at the edge of the dead zone to 1 at full deflection.
///
/// A non-finite dead zone fails closed (zero output) rather than passing the
/// raw stick through.
fn apply_stick_dead_zone(stick: Vec2, dead_zone: f32) -> Vec2 {
    if !dead_zone.is_finite() || !stick.x.is_finite() || !stick.y.is_finite() {
        return Vec2::ZERO;
    }
    let dead_zone = dead_zone.clamp(0.0, 1.0);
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

pub(crate) fn sanitize_trigger(value: f32) -> f32 {
    if value.is_finite() {
        value.clamp(0.0, 1.0)
    } else {
        0.0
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
            prev_left_stick: Vec2::ZERO,
            prev_right_stick: Vec2::ZERO,
            prev_left_trigger: 0.0,
            prev_right_trigger: 0.0,
            consumed_pressed: [false; 16],
            consumed_released: [false; 16],
            pending_press: [false; 16],
            pending_tap: [false; 16],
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

    /// Edge latched by the last update, still queryable afterwards.
    pub fn consumed_just_pressed(&self, button: u8) -> bool {
        self.consumed_pressed
            .get(button as usize)
            .copied()
            .unwrap_or(false)
    }

    /// Edge latched by the last update, still queryable afterwards.
    pub fn consumed_just_released(&self, button: u8) -> bool {
        self.consumed_released
            .get(button as usize)
            .copied()
            .unwrap_or(false)
    }

    /// Whether a re-press was latched since the last update.
    pub fn pending_press(&self, button: u8) -> bool {
        self.pending_press
            .get(button as usize)
            .copied()
            .unwrap_or(false)
    }

    /// Whether a press started since the last update, even one that was
    /// already released again (a tap shorter than a frame).
    pub fn pending_tap(&self, button: u8) -> bool {
        self.pending_tap
            .get(button as usize)
            .copied()
            .unwrap_or(false)
    }

    pub fn get_left_stick(&self) -> Vec2 {
        apply_stick_dead_zone(self.left_stick, self.left_stick_dead_zone)
    }

    pub fn get_right_stick(&self) -> Vec2 {
        apply_stick_dead_zone(self.right_stick, self.right_stick_dead_zone)
    }

    pub fn left_trigger_value(&self) -> f32 {
        sanitize_trigger(self.left_trigger)
    }

    pub fn right_trigger_value(&self) -> f32 {
        sanitize_trigger(self.right_trigger)
    }

    pub fn is_left_trigger_pressed(&self, threshold: f32) -> bool {
        if !threshold.is_finite() {
            return false;
        }
        let threshold = threshold.clamp(0.0, 1.0);
        let value = self.left_trigger_value();
        value > 0.0 && value >= threshold
    }

    pub fn is_right_trigger_pressed(&self, threshold: f32) -> bool {
        if !threshold.is_finite() {
            return false;
        }
        let threshold = threshold.clamp(0.0, 1.0);
        let value = self.right_trigger_value();
        value > 0.0 && value >= threshold
    }

    pub fn left_stick_click(&self) -> bool {
        self.is_pressed(12)
    }

    pub fn right_stick_click(&self) -> bool {
        self.is_pressed(13)
    }

    pub fn update(&mut self) {
        self.update_with_taps(false);
    }

    /// Snapshots the frame. With `latch_taps` a press that was released before
    /// this update is remembered as pressed for one more frame, so the next
    /// update reports its release instead of losing the whole tap. That is the
    /// two-frame tap contract: the tap reports `Pressed` on the first update
    /// and `Released` on the second.
    pub(crate) fn update_with_taps(&mut self, latch_taps: bool) {
        // Repair direct field writes before latching anything.
        self.left_stick = Vec2::new(clamp_axis(self.left_stick.x), clamp_axis(self.left_stick.y));
        self.right_stick = Vec2::new(clamp_axis(self.right_stick.x), clamp_axis(self.right_stick.y));
        self.left_trigger = sanitize_trigger(self.left_trigger);
        self.right_trigger = sanitize_trigger(self.right_trigger);

        for index in 0..self.buttons.len() {
            self.consumed_pressed[index] = self.buttons[index] && !self.prev_buttons[index];
            self.consumed_released[index] = !self.buttons[index] && self.prev_buttons[index];
            self.prev_buttons[index] =
                self.buttons[index] || (latch_taps && self.pending_tap[index]);
        }
        self.prev_left_stick = self.left_stick;
        self.prev_right_stick = self.right_stick;
        self.prev_left_trigger = self.left_trigger;
        self.prev_right_trigger = self.right_trigger;
        self.pending_press = [false; 16];
        self.pending_tap = [false; 16];
    }

    pub fn set_button(&mut self, button: u8, pressed: bool) {
        let index = button as usize;
        if let Some(slot) = self.buttons.get_mut(index) {
            if *slot != pressed {
                if pressed && !*slot {
                    self.pending_tap[index] = true;
                    if self.prev_buttons[index] {
                        self.pending_press[index] = true;
                    }
                }
                *slot = pressed;
                self.consumed_pressed[index] = false;
                self.consumed_released[index] = false;
            }
        }
    }

    pub fn clear_buttons(&mut self) {
        self.buttons = [false; 16];
    }

    pub fn set_left_stick_click(&mut self, pressed: bool) {
        self.set_button(12, pressed);
    }

    pub fn set_right_stick_click(&mut self, pressed: bool) {
        self.set_button(13, pressed);
    }

    /// Releases buttons and zeroes sticks/triggers.
    ///
    /// `prev_*` is intentionally kept so the next update reports the
    /// releases exactly once.
    pub fn clear(&mut self) {
        self.buttons = [false; 16];
        self.consumed_pressed = [false; 16];
        self.consumed_released = [false; 16];
        self.pending_press = [false; 16];
        self.pending_tap = [false; 16];
        self.left_stick = Vec2::ZERO;
        self.right_stick = Vec2::ZERO;
        self.left_trigger = 0.0;
        self.right_trigger = 0.0;
    }

    pub fn set_left_stick(&mut self, x: f32, y: f32) {
        self.left_stick = Vec2::new(clamp_axis(x), clamp_axis(y));
    }

    pub fn set_right_stick(&mut self, x: f32, y: f32) {
        self.right_stick = Vec2::new(clamp_axis(x), clamp_axis(y));
    }

    pub fn set_left_trigger(&mut self, value: f32) {
        self.left_trigger = sanitize_trigger(value);
    }

    pub fn set_right_trigger(&mut self, value: f32) {
        self.right_trigger = sanitize_trigger(value);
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
        // The first absolute placement primes the origin.
        assert_eq!(mouse.delta, Vec2::ZERO);

        mouse.move_by(5.0, -5.0);
        mouse.update();
        assert_eq!(mouse.delta, Vec2::new(5.0, -5.0));

        mouse.update();
        assert_eq!(mouse.delta, Vec2::ZERO);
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

    #[test]
    fn mouse_first_absolute_placement_primes_the_delta_origin() {
        let mut mouse = Mouse::new(0);
        mouse.set_position(960.0, 540.0);
        assert_eq!(mouse.prev_position, Vec2::new(960.0, 540.0));
        mouse.update();
        assert_eq!(mouse.delta, Vec2::ZERO);

        mouse.set_position(970.0, 550.0);
        mouse.update();
        assert_eq!(mouse.delta, Vec2::new(10.0, 10.0));
    }

    #[test]
    fn mouse_rejects_non_finite_position_and_wheel_input() {
        let mut mouse = Mouse::new(0);
        mouse.set_position(5.0, 6.0);
        mouse.update();

        mouse.set_position(f32::NAN, 0.0);
        assert_eq!(mouse.position, Vec2::new(5.0, 6.0));
        mouse.set_position(0.0, f32::INFINITY);
        assert_eq!(mouse.position, Vec2::new(5.0, 6.0));

        mouse.move_by(f32::NAN, 2.0);
        assert_eq!(mouse.position, Vec2::new(5.0, 8.0));
        mouse.move_by(f32::INFINITY, f32::NEG_INFINITY);
        assert_eq!(mouse.position, Vec2::new(5.0, 8.0));

        mouse.add_wheel(f32::NAN);
        assert_eq!(mouse.wheel, 0.0);
        mouse.add_wheel(f32::INFINITY);
        assert_eq!(mouse.wheel, 0.0);
    }

    #[test]
    fn mouse_repairs_poisoned_public_fields() {
        let mut mouse = Mouse::new(0);
        mouse.set_position(5.0, 5.0);
        mouse.update();

        mouse.position = Vec2::new(f32::NAN, 0.0);
        mouse.update();
        assert!(mouse.delta.x.is_finite() && mouse.delta.y.is_finite());
        assert!(mouse.prev_position.x.is_finite());

        mouse.position = Vec2::new(8.0, 9.0);
        mouse.update();
        assert_eq!(mouse.delta, Vec2::new(3.0, 4.0));
    }

    #[test]
    fn update_before_any_position_keeps_the_origin_unprimed() {
        let mut mouse = Mouse::new(0);
        mouse.update();
        assert!(
            !mouse.position_primed,
            "an update is not an absolute placement"
        );

        mouse.set_position(960.0, 540.0);
        mouse.update();
        assert_eq!(mouse.delta, Vec2::ZERO, "the placement primes the origin");
    }

    #[test]
    fn clear_invalidates_the_origin_so_the_next_placement_primes_it() {
        let mut mouse = Mouse::new(0);
        mouse.set_position(100.0, 100.0);
        mouse.update();

        mouse.clear();
        mouse.set_position(960.0, 540.0);
        mouse.update();
        assert_eq!(
            mouse.delta,
            Vec2::ZERO,
            "cursor travel while unfocused is not a look delta"
        );
    }

    #[test]
    fn set_position_repairs_a_poisoned_origin() {
        let mut mouse = Mouse::new(0);
        mouse.set_position(5.0, 5.0);
        mouse.update();

        mouse.prev_position = Vec2::new(f32::NAN, 0.0);
        mouse.set_position(10.0, 10.0);
        mouse.update();
        assert_eq!(mouse.delta, Vec2::ZERO, "no jump from a poisoned origin");
        assert!(mouse.prev_position.x.is_finite());
    }

    #[test]
    fn update_repairs_a_poisoned_origin_without_a_phantom_delta() {
        let mut mouse = Mouse::new(0);
        mouse.set_position(10.0, 10.0);
        mouse.update();

        mouse.prev_position = Vec2::new(f32::NAN, 0.0);
        mouse.update();
        assert_eq!(
            mouse.delta,
            Vec2::ZERO,
            "a poisoned origin must not become a jump from (0, 0)"
        );
        assert!(mouse.prev_position.x.is_finite());

        mouse.move_by(2.0, 3.0);
        mouse.update();
        assert_eq!(mouse.delta, Vec2::new(2.0, 3.0));
    }

    #[test]
    fn move_by_recovers_from_a_poisoned_position() {
        let mut mouse = Mouse::new(0);
        mouse.set_position(10.0, 10.0);
        mouse.update();

        mouse.position = Vec2::new(f32::NAN, f32::NAN);
        mouse.move_by(2.0, 3.0);
        assert_eq!(mouse.position, Vec2::new(12.0, 13.0));
        mouse.update();
        assert_eq!(mouse.delta, Vec2::new(2.0, 3.0));
    }

    #[test]
    fn mouse_consumed_edges_are_readable_after_update() {
        let mut mouse = Mouse::new(0);
        mouse.set_button(0, true);
        mouse.update();
        assert!(mouse.consumed_just_pressed(0));
        assert!(!mouse.consumed_just_released(0));

        mouse.set_button(0, false);
        mouse.update();
        assert!(mouse.consumed_just_released(0));
    }

    #[test]
    fn mouse_wheel_value_survives_update_and_clears_when_new_input_arrives() {
        let mut mouse = Mouse::new(0);
        mouse.add_wheel(2.0);
        assert_eq!(mouse.wheel_value(), 2.0);
        mouse.update();
        assert_eq!(mouse.wheel_value(), 2.0);

        mouse.update();
        assert_eq!(mouse.wheel_value(), 0.0);

        mouse.update();
        mouse.add_wheel(1.0);
        assert_eq!(mouse.wheel_value(), 1.0);
    }

    #[test]
    fn gamepad_consumed_edges_are_readable_after_update() {
        let mut gamepad = Gamepad::new(0);
        gamepad.set_button(1, true);
        gamepad.update();
        assert!(gamepad.consumed_just_pressed(1));

        gamepad.set_button(1, false);
        gamepad.update();
        assert!(gamepad.consumed_just_released(1));
    }

    #[test]
    fn gamepad_stick_click_slots_are_drivable() {
        let mut gamepad = Gamepad::new(0);
        gamepad.set_left_stick_click(true);
        gamepad.set_right_stick_click(true);
        assert!(gamepad.left_stick_click());
        assert!(gamepad.right_stick_click());
        gamepad.set_left_stick_click(false);
        assert!(!gamepad.left_stick_click());
    }

    #[test]
    fn gamepad_non_finite_dead_zone_fails_closed() {
        let mut gamepad = Gamepad::new(0);
        gamepad.set_left_stick(0.5, 0.0);
        gamepad.left_stick_dead_zone = f32::NAN;
        assert_eq!(gamepad.get_left_stick(), Vec2::ZERO);
        gamepad.left_stick_dead_zone = f32::INFINITY;
        assert_eq!(gamepad.get_left_stick(), Vec2::ZERO);
    }

    #[test]
    fn gamepad_trigger_public_field_is_sanitized() {
        let mut gamepad = Gamepad::new(0);
        gamepad.left_trigger = f32::NAN;
        assert_eq!(gamepad.left_trigger_value(), 0.0);
        assert!(!gamepad.is_left_trigger_pressed(0.0));

        gamepad.left_trigger = f32::INFINITY;
        assert_eq!(gamepad.left_trigger_value(), 0.0);
        assert!(!gamepad.is_left_trigger_pressed(1.0));

        gamepad.left_trigger = 2.0;
        assert_eq!(gamepad.left_trigger_value(), 1.0);
        assert!(gamepad.is_left_trigger_pressed(1.0));
        assert!(!gamepad.is_left_trigger_pressed(f32::NAN));
    }

    #[test]
    fn gamepad_clear_zeroes_analog_state() {
        let mut gamepad = Gamepad::new(0);
        gamepad.set_left_stick(0.5, 0.5);
        gamepad.set_left_trigger(0.8);
        gamepad.set_button(0, true);
        gamepad.clear();
        assert_eq!(gamepad.left_stick, Vec2::ZERO);
        assert_eq!(gamepad.left_trigger, 0.0);
        assert!(!gamepad.is_pressed(0));
    }

    #[test]
    fn repress_while_held_latches_pending_for_mouse_and_gamepad() {
        let mut mouse = Mouse::new(0);
        mouse.set_button(0, true);
        mouse.update();
        mouse.set_button(0, false);
        mouse.set_button(0, true);
        assert!(mouse.pending_press(0));
        mouse.update();
        assert!(!mouse.pending_press(0));

        let mut gamepad = Gamepad::new(0);
        gamepad.set_button(1, true);
        gamepad.update();
        gamepad.set_button(1, false);
        gamepad.set_button(1, true);
        assert!(gamepad.pending_press(1));
        gamepad.update();
        assert!(!gamepad.pending_press(1));
    }

    #[test]
    fn repress_while_held_latches_pending_for_keyboard() {
        let mut keyboard = Keyboard::new(0);
        keyboard.set_key(7, true);
        keyboard.update();
        keyboard.set_key(7, false);
        keyboard.set_key(7, true);
        assert!(keyboard.pending_press(7));
        keyboard.update();
        assert!(!keyboard.pending_press(7));
    }

    #[test]
    fn sub_frame_taps_stay_latched_until_update() {
        let mut keyboard = Keyboard::new(0);
        keyboard.set_key(4, true);
        keyboard.set_key(4, false);
        assert!(keyboard.pending_tap(4), "a released tap stays latched");
        keyboard.update();
        assert!(!keyboard.pending_tap(4), "update consumes the tap");

        let mut mouse = Mouse::new(0);
        mouse.set_button(2, true);
        mouse.set_button(2, false);
        assert!(mouse.pending_tap(2));
        mouse.update();
        assert!(!mouse.pending_tap(2));

        let mut gamepad = Gamepad::new(0);
        gamepad.set_button(3, true);
        gamepad.set_button(3, false);
        assert!(gamepad.pending_tap(3));
        gamepad.update();
        assert!(!gamepad.pending_tap(3));
    }

    #[test]
    fn tap_release_is_one_shot_and_only_for_released_taps() {
        let mut keyboard = Keyboard::new(0);
        keyboard.set_key(4, true);
        keyboard.set_key(4, false);
        keyboard.update_with_taps(true);
        assert!(keyboard.tap_release(4));
        keyboard.update_with_taps(true);
        assert!(!keyboard.tap_release(4), "consumed on the release frame");

        // A key that stays held has a real previous state, no synthetic release.
        let mut held = Keyboard::new(0);
        held.set_key(5, true);
        held.update_with_taps(true);
        assert!(!held.tap_release(5));
        held.set_key(5, false);
        held.update_with_taps(true);
        assert!(!held.tap_release(5), "a genuine release is not a tap");
    }

    #[test]
    fn latching_update_keeps_a_released_tap_pressed_for_one_frame() {
        let mut keyboard = Keyboard::new(0);
        keyboard.set_key(4, true);
        keyboard.set_key(4, false);
        keyboard.update_with_taps(true);
        assert!(!keyboard.keys[4]);
        assert!(
            keyboard.prev_keys[4],
            "the tap's release must be reported on the next update"
        );

        keyboard.update_with_taps(true);
        assert!(!keyboard.prev_keys[4], "the synthetic press is consumed");

        // Without latching a tap leaves no trace in the snapshot.
        let mut mouse = Mouse::new(0);
        mouse.set_button(1, true);
        mouse.set_button(1, false);
        mouse.update();
        assert!(!mouse.prev_buttons[1]);
    }
}
