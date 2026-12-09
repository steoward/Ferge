use std::collections::HashMap;
use parking_lot::RwLock;
use crate::action::{Action, ActionBinding, ActionMap, ActionState, Key};
use crate::device::{Gamepad, Keyboard, Mouse};
use ow_math::Vec2;

pub struct InputSystem {
    keyboards: RwLock<Vec<Keyboard>>,
    mice: RwLock<Vec<Mouse>>,
    gamepads: RwLock<Vec<Gamepad>>,
    action_map: RwLock<ActionMap>,
    action_states: RwLock<HashMap<Action, ActionState>>,
    text_input: RwLock<String>,
}

impl InputSystem {
    pub fn new() -> Self {
        Self {
            keyboards: RwLock::new(Vec::new()),
            mice: RwLock::new(Vec::new()),
            gamepads: RwLock::new(Vec::new()),
            action_map: RwLock::new(ActionMap::new()),
            action_states: RwLock::new(HashMap::new()),
            text_input: RwLock::new(String::new()),
        }
    }

    pub fn add_keyboard(&self, keyboard: Keyboard) {
        self.keyboards.write().push(keyboard);
    }

    pub fn add_mouse(&self, mouse: Mouse) {
        self.mice.write().push(mouse);
    }

    pub fn add_gamepad(&self, gamepad: Gamepad) {
        self.gamepads.write().push(gamepad);
    }

    pub fn bind_action(&self, binding: ActionBinding) {
        self.action_map.write().bind(binding);
    }

    pub fn unbind_action(&self, key: Key) {
        self.action_map.write().unbind_key(key);
    }

    pub fn is_action_pressed(&self, action: Action) -> bool {
        self.action_states
            .read()
            .get(&action)
            .map(|s| is_active_state(*s))
            .unwrap_or(false)
    }

    pub fn is_action_just_pressed(&self, action: Action) -> bool {
        self.action_states
            .read()
            .get(&action)
            .map(|s| *s == ActionState::Pressed)
            .unwrap_or(false)
    }

    pub fn is_action_just_released(&self, action: Action) -> bool {
        self.action_states
            .read()
            .get(&action)
            .map(|s| *s == ActionState::Released)
            .unwrap_or(false)
    }

    /// Digital axis value for a pair of opposing actions.
    ///
    /// Returns `-1.0` when only `negative` is active, `1.0` when only
    /// `positive` is active and `0.0` when both (or neither) are active. The
    /// individual actions keep their own state; the cancellation only happens
    /// on the combined axis.
    pub fn get_action_axis(&self, negative: Action, positive: Action) -> f32 {
        let states = self.action_states.read();
        let negative_active = states.get(&negative).map(|s| is_active_state(*s)).unwrap_or(false);
        let positive_active = states.get(&positive).map(|s| is_active_state(*s)).unwrap_or(false);
        match (negative_active, positive_active) {
            (true, true) | (false, false) => 0.0,
            (false, true) => 1.0,
            (true, false) => -1.0,
        }
    }

    /// Movement axis: x is left/right, y is backward/forward.
    pub fn get_movement_axis(&self) -> Vec2 {
        Vec2::new(
            self.get_action_axis(Action::MoveLeft, Action::MoveRight),
            self.get_action_axis(Action::MoveBackward, Action::MoveForward),
        )
    }

    /// Camera axis: x is left/right, y is down/up.
    pub fn get_camera_axis(&self) -> Vec2 {
        Vec2::new(
            self.get_action_axis(Action::CameraLeft, Action::CameraRight),
            self.get_action_axis(Action::CameraDown, Action::CameraUp),
        )
    }

    pub fn get_mouse_position(&self) -> Vec2 {
        self.mice
            .read()
            .first()
            .map(|m| m.position)
            .unwrap_or(Vec2::ZERO)
    }

    pub fn get_mouse_delta(&self) -> Vec2 {
        self.mice
            .read()
            .first()
            .map(|m| m.delta)
            .unwrap_or(Vec2::ZERO)
    }

    pub fn get_mouse_wheel(&self) -> f32 {
        self.mice
            .read()
            .first()
            .map(|m| m.wheel)
            .unwrap_or(0.0)
    }

    pub fn is_mouse_button_pressed(&self, button: u8) -> bool {
        self.mice
            .read()
            .first()
            .map(|m| m.is_pressed(button))
            .unwrap_or(false)
    }

    pub fn is_mouse_button_just_pressed(&self, button: u8) -> bool {
        self.mice
            .read()
            .first()
            .map(|m| m.is_just_pressed(button))
            .unwrap_or(false)
    }

    pub fn get_gamepad_left_stick(&self, gamepad_id: u32) -> Vec2 {
        self.gamepads
            .read()
            .iter()
            .find(|g| g.device.id == gamepad_id)
            .map(|g| g.get_left_stick())
            .unwrap_or(Vec2::ZERO)
    }

    pub fn get_gamepad_right_stick(&self, gamepad_id: u32) -> Vec2 {
        self.gamepads
            .read()
            .iter()
            .find(|g| g.device.id == gamepad_id)
            .map(|g| g.get_right_stick())
            .unwrap_or(Vec2::ZERO)
    }

    pub fn get_gamepad_trigger(&self, gamepad_id: u32, right: bool) -> f32 {
        self.gamepads
            .read()
            .iter()
            .find(|g| g.device.id == gamepad_id)
            .map(|g| if right { g.right_trigger } else { g.left_trigger })
            .unwrap_or(0.0)
    }

    pub fn is_gamepad_button_pressed(&self, gamepad_id: u32, button: u8) -> bool {
        self.gamepads
            .read()
            .iter()
            .find(|g| g.device.id == gamepad_id)
            .map(|g| g.is_pressed(button))
            .unwrap_or(false)
    }

    pub fn is_gamepad_button_just_pressed(&self, gamepad_id: u32, button: u8) -> bool {
        self.gamepads
            .read()
            .iter()
            .find(|g| g.device.id == gamepad_id)
            .map(|g| g.is_just_pressed(button))
            .unwrap_or(false)
    }

    pub fn set_text_input(&self, text: impl Into<String>) {
        *self.text_input.write() = text.into();
    }

    pub fn get_text_input(&self) -> String {
        self.text_input.read().clone()
    }

    pub fn clear_text_input(&self) {
        self.text_input.write().clear();
    }

    /// Releases all keyboard keys and mouse buttons.
    ///
    /// The previous-frame snapshots are kept, so the next [`InputSystem::update`]
    /// reports the released keys exactly once instead of leaving actions stuck.
    pub fn handle_focus_lost(&self) {
        for keyboard in self.keyboards.write().iter_mut() {
            keyboard.clear();
        }
        for mouse in self.mice.write().iter_mut() {
            mouse.clear_buttons();
        }
    }

    pub fn update(&self) {
        {
            let keyboards = self.keyboards.read();
            let mice = self.mice.read();
            let gamepads = self.gamepads.read();
            let action_map = self.action_map.read();

            let mut action_states: HashMap<Action, ActionState> = HashMap::new();
            // `key_codes` is sorted, so the resolution order does not depend on
            // the internal HashMap iteration order.
            for key_code in action_map.key_codes() {
                let Some(bindings) = action_map.get_bindings(key_code) else {
                    continue;
                };
                let Some(state) = key_state(&keyboards, &mice, &gamepads, key_code) else {
                    continue;
                };
                for binding in bindings {
                    merge_action_state(&mut action_states, binding.action, state);
                }
            }

            *self.action_states.write() = action_states;
        }

        // Snapshot the devices only after the edge states for this frame have
        // been resolved, otherwise just-pressed/just-released can never fire.
        for keyboard in self.keyboards.write().iter_mut() {
            keyboard.update();
        }
        for mouse in self.mice.write().iter_mut() {
            mouse.update();
        }
        for gamepad in self.gamepads.write().iter_mut() {
            gamepad.update();
        }
    }
}

impl Default for InputSystem {
    fn default() -> Self {
        Self::new()
    }
}

fn is_active_state(state: ActionState) -> bool {
    matches!(state, ActionState::Pressed | ActionState::Held)
}

fn state_priority(state: ActionState) -> u8 {
    match state {
        ActionState::Released => 1,
        ActionState::Held => 2,
        ActionState::Pressed => 3,
        ActionState::DoubleTap => 4,
    }
}

fn merge_state(current: Option<ActionState>, next: ActionState) -> Option<ActionState> {
    match current {
        Some(existing) if state_priority(existing) >= state_priority(next) => Some(existing),
        _ => Some(next),
    }
}

fn merge_action_state(states: &mut HashMap<Action, ActionState>, action: Action, state: ActionState) {
    match states.get(&action).copied() {
        Some(existing) if state_priority(existing) >= state_priority(state) => {}
        _ => {
            states.insert(action, state);
        }
    }
}

fn edge_state(pressed: bool, previous: bool) -> Option<ActionState> {
    if pressed {
        Some(if previous {
            ActionState::Held
        } else {
            ActionState::Pressed
        })
    } else if previous {
        Some(ActionState::Released)
    } else {
        None
    }
}

fn key_state(
    keyboards: &[Keyboard],
    mice: &[Mouse],
    gamepads: &[Gamepad],
    key_code: u32,
) -> Option<ActionState> {
    let mut state = None;

    let index = key_code as usize;
    for keyboard in keyboards {
        if index < keyboard.keys.len() {
            if let Some(next) = edge_state(keyboard.keys[index], keyboard.prev_keys[index]) {
                state = merge_state(state, next);
            }
        }
    }

    let mouse_first = Key::MouseLeft.key_code();
    let mouse_last = Key::MouseButton5.key_code();
    if (mouse_first..=mouse_last).contains(&key_code) {
        let button = (key_code - mouse_first) as usize;
        for mouse in mice {
            let pressed = mouse.buttons.get(button).copied().unwrap_or(false);
            let previous = mouse.prev_buttons.get(button).copied().unwrap_or(false);
            if let Some(next) = edge_state(pressed, previous) {
                state = merge_state(state, next);
            }
        }
    }

    let gamepad_first = Key::GamepadA.key_code();
    let gamepad_last = Key::GamepadBack.key_code();
    if (gamepad_first..=gamepad_last).contains(&key_code) {
        let button = (key_code - gamepad_first) as usize;
        for gamepad in gamepads {
            let pressed = gamepad.buttons.get(button).copied().unwrap_or(false);
            let previous = gamepad.prev_buttons.get(button).copied().unwrap_or(false);
            if let Some(next) = edge_state(pressed, previous) {
                state = merge_state(state, next);
            }
        }
    }

    state
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::device::{Gamepad, Keyboard, Mouse};

    fn system_with_keyboard() -> InputSystem {
        let system = InputSystem::new();
        system.add_keyboard(Keyboard::new(0));
        system
    }

    fn set_key(system: &InputSystem, key: Key, pressed: bool) {
        let mut keyboards = system.keyboards.write();
        keyboards[0].set_key(key.key_code() as u8, pressed);
    }

    fn press(system: &InputSystem, key: Key) {
        set_key(system, key, true);
    }

    fn release(system: &InputSystem, key: Key) {
        set_key(system, key, false);
    }

    #[test]
    fn action_edge_states_across_frames() {
        let system = system_with_keyboard();
        system.bind_action(ActionBinding::new(Action::Jump, Key::Space));

        press(&system, Key::Space);
        system.update();
        assert!(system.is_action_pressed(Action::Jump));
        assert!(system.is_action_just_pressed(Action::Jump));
        assert!(!system.is_action_just_released(Action::Jump));

        system.update();
        assert!(system.is_action_pressed(Action::Jump));
        assert!(!system.is_action_just_pressed(Action::Jump));

        release(&system, Key::Space);
        system.update();
        assert!(!system.is_action_pressed(Action::Jump));
        assert!(system.is_action_just_released(Action::Jump));

        system.update();
        assert!(!system.is_action_pressed(Action::Jump));
        assert!(!system.is_action_just_released(Action::Jump));
    }

    #[test]
    fn multiple_keys_for_one_action_are_ored() {
        let system = system_with_keyboard();
        system.bind_action(ActionBinding::new(Action::MoveForward, Key::W));
        system.bind_action(ActionBinding::new(Action::MoveForward, Key::ArrowUp));

        press(&system, Key::W);
        system.update();
        assert!(system.is_action_pressed(Action::MoveForward));

        press(&system, Key::ArrowUp);
        system.update();
        assert!(system.is_action_pressed(Action::MoveForward));
        assert!(system.is_action_just_pressed(Action::MoveForward));

        release(&system, Key::W);
        system.update();
        assert!(system.is_action_pressed(Action::MoveForward));
        assert!(!system.is_action_just_pressed(Action::MoveForward));

        release(&system, Key::ArrowUp);
        system.update();
        assert!(!system.is_action_pressed(Action::MoveForward));
        assert!(system.is_action_just_released(Action::MoveForward));
    }

    #[test]
    fn pressed_edge_wins_over_held_regardless_of_key_order() {
        // Lower key code held, higher key code just pressed.
        let system = system_with_keyboard();
        system.bind_action(ActionBinding::new(Action::Jump, Key::W));
        system.bind_action(ActionBinding::new(Action::Jump, Key::ArrowUp));

        press(&system, Key::W);
        system.update();
        press(&system, Key::ArrowUp);
        system.update();
        assert!(system.is_action_just_pressed(Action::Jump));

        // Reset and try the reverse: lower key just pressed, higher key held.
        let reverse = system_with_keyboard();
        reverse.bind_action(ActionBinding::new(Action::Jump, Key::W));
        reverse.bind_action(ActionBinding::new(Action::Jump, Key::ArrowUp));

        press(&reverse, Key::ArrowUp);
        reverse.update();
        press(&reverse, Key::W);
        reverse.update();
        assert!(reverse.is_action_just_pressed(Action::Jump));
    }

    #[test]
    fn opposite_directions_cancel_on_axis_but_keep_individual_states() {
        let system = system_with_keyboard();
        system.bind_action(ActionBinding::new(Action::MoveForward, Key::W));
        system.bind_action(ActionBinding::new(Action::MoveBackward, Key::S));

        press(&system, Key::W);
        press(&system, Key::S);
        system.update();

        assert_eq!(
            system.get_action_axis(Action::MoveBackward, Action::MoveForward),
            0.0
        );
        assert_eq!(system.get_movement_axis(), Vec2::ZERO);
        assert!(system.is_action_pressed(Action::MoveForward));
        assert!(system.is_action_pressed(Action::MoveBackward));

        release(&system, Key::S);
        system.update();
        assert_eq!(
            system.get_action_axis(Action::MoveBackward, Action::MoveForward),
            1.0
        );

        press(&system, Key::S);
        release(&system, Key::W);
        system.update();
        assert_eq!(
            system.get_action_axis(Action::MoveBackward, Action::MoveForward),
            -1.0
        );
    }

    #[test]
    fn binding_removed_while_held_drops_the_action() {
        let system = system_with_keyboard();
        system.bind_action(ActionBinding::new(Action::Jump, Key::Space));

        press(&system, Key::Space);
        system.update();
        assert!(system.is_action_pressed(Action::Jump));

        system.unbind_action(Key::Space);
        system.update();
        assert!(!system.is_action_pressed(Action::Jump));
        assert!(!system.is_action_just_released(Action::Jump));
    }

    #[test]
    fn focus_loss_releases_held_keys_once() {
        let system = InputSystem::new();
        system.add_keyboard(Keyboard::new(0));
        system.add_mouse(Mouse::new(0));
        system.bind_action(ActionBinding::new(Action::Jump, Key::Space));
        system.bind_action(ActionBinding::new(Action::Attack, Key::MouseLeft));

        press(&system, Key::Space);
        system.mice.write()[0].set_button(0, true);
        system.update();
        assert!(system.is_action_pressed(Action::Jump));
        assert!(system.is_action_pressed(Action::Attack));

        system.handle_focus_lost();
        assert!(!system.keyboards.read()[0].any_pressed());
        assert!(!system.mice.read()[0].is_pressed(0));

        system.update();
        assert!(!system.is_action_pressed(Action::Jump));
        assert!(system.is_action_just_released(Action::Jump));
        assert!(!system.is_action_pressed(Action::Attack));
        assert!(system.is_action_just_released(Action::Attack));

        system.update();
        assert!(!system.is_action_just_released(Action::Jump));
        assert!(!system.is_action_just_released(Action::Attack));
    }

    #[test]
    fn press_and_release_within_one_frame_has_no_net_state() {
        let system = system_with_keyboard();
        system.bind_action(ActionBinding::new(Action::Jump, Key::Space));

        press(&system, Key::Space);
        release(&system, Key::Space);
        system.update();

        assert!(!system.is_action_pressed(Action::Jump));
        assert!(!system.is_action_just_pressed(Action::Jump));
        assert!(!system.is_action_just_released(Action::Jump));
    }

    #[test]
    fn mouse_buttons_drive_actions() {
        let system = InputSystem::new();
        system.add_mouse(Mouse::new(0));
        system.bind_action(ActionBinding::new(Action::Attack, Key::MouseLeft));

        system.mice.write()[0].set_button(0, true);
        system.update();
        assert!(system.is_action_pressed(Action::Attack));
        assert!(system.is_action_just_pressed(Action::Attack));

        system.update();
        assert!(system.is_action_pressed(Action::Attack));
        assert!(!system.is_action_just_pressed(Action::Attack));

        system.mice.write()[0].set_button(0, false);
        system.update();
        assert!(system.is_action_just_released(Action::Attack));
    }

    #[test]
    fn gamepad_buttons_drive_actions() {
        let system = InputSystem::new();
        system.add_gamepad(Gamepad::new(0));
        system.bind_action(ActionBinding::new(Action::Jump, Key::GamepadA));

        system.gamepads.write()[0].set_button(0, true);
        system.update();
        assert!(system.is_action_pressed(Action::Jump));
        assert!(system.is_action_just_pressed(Action::Jump));

        system.update();
        assert!(!system.is_action_just_pressed(Action::Jump));

        system.gamepads.write()[0].set_button(0, false);
        system.update();
        assert!(system.is_action_just_released(Action::Jump));
    }

    #[test]
    fn missing_or_disconnected_devices_return_defaults() {
        let system = InputSystem::new();
        assert_eq!(system.get_mouse_position(), Vec2::ZERO);
        assert_eq!(system.get_mouse_delta(), Vec2::ZERO);
        assert_eq!(system.get_mouse_wheel(), 0.0);
        assert!(!system.is_mouse_button_pressed(0));
        assert_eq!(system.get_gamepad_left_stick(7), Vec2::ZERO);
        assert_eq!(system.get_gamepad_right_stick(7), Vec2::ZERO);
        assert_eq!(system.get_gamepad_trigger(7, true), 0.0);
        assert_eq!(system.get_gamepad_trigger(7, false), 0.0);
        assert!(!system.is_gamepad_button_pressed(7, 0));

        system.add_gamepad(Gamepad::new(1));
        assert_eq!(system.get_gamepad_left_stick(2), Vec2::ZERO);
        assert_eq!(system.get_gamepad_left_stick(1), Vec2::ZERO);
    }

    #[test]
    fn mouse_delta_and_wheel_are_exposed_by_the_system() {
        let system = InputSystem::new();
        system.add_mouse(Mouse::new(0));

        system.mice.write()[0].set_position(4.0, 6.0);
        system.mice.write()[0].add_wheel(2.0);
        assert_eq!(system.get_mouse_wheel(), 2.0);

        system.update();
        assert_eq!(system.get_mouse_delta(), Vec2::new(4.0, 6.0));
        assert_eq!(system.get_mouse_position(), Vec2::new(4.0, 6.0));
        // Wheel is consumed by the frame update.
        assert_eq!(system.get_mouse_wheel(), 0.0);
    }

    #[test]
    fn text_input_round_trips() {
        let system = InputSystem::new();
        system.set_text_input("hello");
        assert_eq!(system.get_text_input(), "hello");
        system.clear_text_input();
        assert_eq!(system.get_text_input(), "");
    }

    #[test]
    fn camera_axis_uses_up_as_positive_y() {
        let system = system_with_keyboard();
        system.bind_action(ActionBinding::new(Action::CameraUp, Key::ArrowUp));
        system.bind_action(ActionBinding::new(Action::CameraDown, Key::ArrowDown));
        system.bind_action(ActionBinding::new(Action::CameraLeft, Key::ArrowLeft));
        system.bind_action(ActionBinding::new(Action::CameraRight, Key::ArrowRight));

        press(&system, Key::ArrowLeft);
        press(&system, Key::ArrowUp);
        system.update();
        assert_eq!(system.get_camera_axis(), Vec2::new(-1.0, 1.0));

        press(&system, Key::ArrowRight);
        press(&system, Key::ArrowDown);
        system.update();
        assert_eq!(system.get_camera_axis(), Vec2::ZERO);
    }

    #[test]
    fn action_axis_is_zero_without_bindings() {
        let system = InputSystem::new();
        assert_eq!(
            system.get_action_axis(Action::MoveBackward, Action::MoveForward),
            0.0
        );
        assert_eq!(system.get_movement_axis(), Vec2::ZERO);
        assert_eq!(system.get_camera_axis(), Vec2::ZERO);
    }
}
